//! Exercise the same in-process Handle and kernel tool session the Agent panel uses.
mod writer;

use pm_agents::{
    Access, Event, Provider, RunResult,
    aero::{self, Model, Options, Reply},
    launch::Request,
    transport::{Action, Handle},
};
use pm_mcp::{Automation, McpSession, session::aero_tools::Tools};
use serde_json::{Value, json};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
    mpsc,
};
use std::time::{Duration, Instant};

struct Fixture {
    profile: tempfile::TempDir,
    host: Arc<Mutex<Automation>>,
    project: String,
    revision: u64,
}

impl Fixture {
    fn new() -> Self {
        let profile = tempfile::Builder::new()
            .prefix("pm-aero-")
            .tempdir()
            .unwrap();
        let root = profile.path();
        let mut host = Automation::new(root.into(), root.join("exports")).unwrap();
        let project = host
            .create_project(&json!({"name":"Synthetic cut","duration":4}))
            .unwrap()["projectId"]
            .as_str()
            .unwrap()
            .to_owned();
        let host = Arc::new(Mutex::new(host));
        {
            let mut seed = McpSession::new(host.clone());
            seed.dispatch("start_session", &json!({"prompt":"Seed synthetic layers"}))
                .unwrap();
            seed.dispatch(
                "apply_commands",
                &json!({"commands":[
                    {"type":"add_layer","id":"keeper","name":"Keep","layerType":"solid",
                        "from":0,"duration":4},
                    {"type":"add_layer","id":"flub","name":"Remove","layerType":"solid",
                        "from":1,"duration":1}
                ]}),
            )
            .unwrap();
            seed.finish(true).unwrap();
        }
        let revision = host.lock().unwrap().revision(&project).unwrap();
        Self {
            profile,
            host,
            project,
            revision,
        }
    }

    fn start(
        &self,
        model: Model,
        build: impl FnOnce(Tools) -> Box<dyn aero::Session> + Send + 'static,
    ) -> (Handle, mpsc::Receiver<Value>) {
        self.start_at(
            "cut",
            self.profile.path().join("aero/sessions/cut"),
            model,
            build,
        )
    }

    fn start_at(
        &self,
        run: &str,
        scope: std::path::PathBuf,
        model: Model,
        build: impl FnOnce(Tools) -> Box<dyn aero::Session> + Send + 'static,
    ) -> (Handle, mpsc::Receiver<Value>) {
        self.start_prompt(run, scope, "Cut the flubbed take.", model, build)
    }

    fn start_prompt(
        &self,
        run: &str,
        scope: std::path::PathBuf,
        prompt: &str,
        model: Model,
        build: impl FnOnce(Tools) -> Box<dyn aero::Session> + Send + 'static,
    ) -> (Handle, mpsc::Receiver<Value>) {
        self.start_choice(run, scope, prompt, (None, None), model, build)
    }

    /// A turn on the picker's `(model, effort)`, as the panel sends it.
    fn start_choice(
        &self,
        run: &str,
        scope: std::path::PathBuf,
        prompt: &str,
        (model_id, effort): (Option<&str>, Option<&str>),
        model: Model,
        build: impl FnOnce(Tools) -> Box<dyn aero::Session> + Send + 'static,
    ) -> (Handle, mpsc::Receiver<Value>) {
        let host = self.host.clone();
        let project = self.project.clone();
        let revision = self.revision;
        let (report, notes) = mpsc::channel();
        let handle = aero::start(
            Request {
                run: run.into(),
                prompt: prompt.into(),
                provider: Provider::Aero,
                model: model_id.map(str::to_owned),
                effort: effort.map(str::to_owned),
                access: Access::Project,
                approval: Default::default(),
                computer_consent: false,
                workspace: scope.clone(),
                images: vec![],
                role: None,
                files: vec![],
                project: Some(project.clone()),
            },
            run.into(),
            scope,
            Options {
                model,
                report: Some(Arc::new(move |v| {
                    let _ = report.send(v);
                })),
                wall: Duration::from_secs(60),
                ..Options::development()
            },
            move |scope| {
                Tools::open(host, &project, Some(revision), scope, Access::Project, None)
                    .map(build)
                    .map_err(|e| e.to_string())
            },
        );
        (handle, notes)
    }

    fn tools_at(&self, scope: &std::path::Path, access: Access) -> Tools {
        std::fs::create_dir_all(scope).unwrap();
        Tools::open(self.host.clone(), &self.project, None, scope, access, None).unwrap()
    }

    /// Extension staging over a fake installed folder whose compiler refuses
    /// any source containing "broken".
    fn with_extensions(self) -> Self {
        let root = self.profile.path().join("installed");
        std::fs::create_dir_all(root.join("live")).unwrap();
        self.host.lock().unwrap().extensions = Some(Arc::new(Extensions(root)));
        self
    }

    fn tools(&self, access: Access) -> Tools {
        let scope = self.profile.path().join("direct");
        std::fs::create_dir(&scope).unwrap();
        Tools::open(
            self.host.clone(),
            &self.project,
            Some(self.revision),
            &scope,
            access,
            None,
        )
        .unwrap()
    }
}

fn complete(handle: &Handle) -> RunResult {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        match handle.try_event() {
            Ok(Event::Completed { result, .. }) => return result,
            Ok(Event::Trace { value, .. }) if value["kind"] == "tool-end" => eprintln!("{value}"),
            Ok(_) | Err(mpsc::TryRecvError::Empty) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(3))
            }
            other => panic!("Aero did not finish: {other:?}"),
        }
    }
}

/// A model's tool call. Aero reads and edits with scripts, so a step that
/// applies commands or reads the summary is the script that does it.
fn call(name: &str, op: &str, revision: Option<u64>, args: Value) -> Reply {
    let script = match (name, op) {
        ("edit", "commands") => {
            let mut options = serde_json::Map::new();
            if let Some(label) = args["label"].as_str() {
                options.insert("label".into(), json!(label));
            }
            if let Some(composition) = args["compositionId"].as_str() {
                options.insert("composition".into(), json!(composition));
            }
            Some(format!(
                "await pm.edit({} as unknown as Command[], {} as {{ label?: string; composition?: CompositionId }});",
                args["commands"],
                Value::Object(options)
            ))
        }
        ("project", "summary") => Some("return await pm.project.state();".to_owned()),
        _ => None,
    };
    match script {
        Some(script) => Reply::Tool {
            name: "script".into(),
            args: json!({"op":"run", "revision":revision, "args":{"script": script}}),
        },
        None => Reply::Tool {
            name: name.into(),
            args: json!({"op":op, "revision":revision,"args":args}),
        },
    }
}

fn scripted(f: impl Fn(usize, &[u8]) -> Reply + Send + Sync + 'static) -> Model {
    let next = AtomicUsize::new(0);
    Model::fake(move |input| f(next.fetch_add(1, Ordering::Relaxed), input))
}

#[test]
fn fake_model_cuts_through_the_real_kernel_and_reports_usage() {
    let fixture = Fixture::new();
    let rev = fixture.revision;
    let (turn, notes) = fixture.start(
        scripted(move |step, _| match step {
            0 => call(
                "edit",
                "commands",
                Some(rev),
                json!({"commands":[
                    {"type":"delete_layers","targets":["flub"]}
                ]}),
            ),
            _ => Reply::Text("Cut the flubbed take.".into()),
        }),
        |tools| Box::new(tools),
    );
    assert_eq!(
        complete(&turn),
        RunResult::success("Cut the flubbed take.".into(), Access::Project)
    );
    let project = fixture
        .host
        .lock()
        .unwrap()
        .read_document(&fixture.project)
        .unwrap();
    assert_eq!(project["layers"].as_array().unwrap().len(), 1);
    assert_eq!(project["layers"][0]["id"], "keeper");
    let notes: Vec<_> = notes.try_iter().collect();
    assert!(notes.iter().any(|note| note["type"] == "tool-started"));
    assert!(notes.iter().any(|note| note["type"] == "usage"));
}

/// A model that narrates before each tool call (as real models do) ends with
/// its last answer, not every step's text run together: the Agent panel
/// showed "Reading the layer first.Renaming it…" after the reply (2026-11-25).
#[test]
fn a_turn_that_narrates_before_its_tool_calls_ends_with_its_last_answer_alone() {
    let fixture = Fixture::new();
    let rev = fixture.revision;
    let (turn, _notes) = fixture.start(
        scripted(move |step, _| match step {
            0 => Reply::Said(
                "Reading the project first.".into(),
                Box::new(call("project", "summary", None, json!({}))),
            ),
            1 => Reply::Said(
                "Cutting the flubbed take.".into(),
                Box::new(call(
                    "edit",
                    "commands",
                    Some(rev),
                    json!({"commands":[{"type":"delete_layers","targets":["flub"]}]}),
                )),
            ),
            _ => Reply::Text("Cut the flubbed take.".into()),
        }),
        |tools| Box::new(tools),
    );
    assert_eq!(
        complete(&turn),
        RunResult::success("Cut the flubbed take.".into(), Access::Project)
    );
}

/// A provider stream that drops mid-reply, or goes silent, ends the turn
/// with words a person understands: the panel said "IncompleteStream" (the
/// core's error code), and a stalled stream kept the turn working for an
/// hour (2026-11-25, emulate's disconnect and stall faults).
#[test]
fn a_dropped_or_silent_model_stream_ends_the_turn_with_a_plain_error() {
    use pm_agents::edge::{Chunk, Idle, Net, NetRequest};
    use std::sync::atomic::AtomicBool;
    /// How the stream breaks after its first chunk: the connection errors,
    /// the body just ends (emulate's disconnect), or nothing more arrives.
    #[derive(Debug, Clone, Copy)]
    enum Broken {
        Reset,
        Ends,
        Silent,
    }
    impl Net for Broken {
        fn stream(
            &self,
            _: &NetRequest<'_>,
            stop: &AtomicBool,
            on: &mut dyn FnMut(Chunk<'_>) -> Result<(), String>,
        ) -> Result<(), String> {
            on(Chunk::Status(200))?;
            on(Chunk::Data(
                br#"data: {"id":"c","object":"chat.completion.chunk","created":0,"model":"m","choices":[{"index":0,"delta":{"role":"assistant","content":"Thinking"},"finish_reason":null}]}

"#,
            ))?;
            match self {
                Broken::Reset => return Err("connection reset by peer".into()),
                Broken::Ends => return Ok(()),
                Broken::Silent => {}
            }
            while !stop.load(Ordering::Acquire) {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err("Stopped.".into())
        }
    }
    let dropped = "Aero lost the stream and couldn’t reconnect. Try again to continue.";
    for (broken, expected) in [
        (Broken::Reset, dropped),
        (Broken::Ends, dropped),
        (
            Broken::Silent,
            "Aero timed out waiting for the model. Check the connection and try again.",
        ),
    ] {
        let fixture = Fixture::new();
        let configured = json!({"custom":{"protocol":"openai-chat-completions",
            "base_url":"http://127.0.0.1:9/v1","auth":{"type":"none"},"tool_choice_mode":"send",
            "model_metadata":{"m":{"supports_tool_use":true}}}});
        let live = aero::Live {
            provider: "custom".into(),
            team: None,
            configured: configured.to_string(),
            model: "m".into(),
            net: Arc::new(Idle {
                inner: Arc::new(broken),
                after: Duration::from_millis(300),
            }),
            current: Arc::new(|| true),
            credentials: Arc::new(|_| Ok(("http://127.0.0.1:9".into(), vec![]))),
        };
        let (turn, _notes) = fixture.start(Model::live(live), |tools| Box::new(tools));
        assert_eq!(complete(&turn), RunResult::failure(expected, false));
    }
}

/// A provider error inside a streamed (HTTP 200) reply, at once or after
/// some text, reaches the person only in Aero's words: never the backend's
/// message, a session token it echoes, or its JSON, in the panel's result,
/// the trace, the run's reports or the session's files (PM-746, Sol P1-1).
#[test]
fn a_streamed_provider_error_never_reaches_the_panel_trace_or_session_files() {
    use pm_agents::edge::{Chunk, Net, NetRequest};
    use pm_agents::inference::{PowermoveAccount, Session};
    use std::sync::atomic::AtomicBool;
    const TOKEN: &str = "pm-session-fake-leak-7f3a9c";
    #[derive(Debug)]
    struct Signed;
    impl PowermoveAccount for Signed {
        fn session(&self) -> Option<Session> {
            Some(Session {
                origin: "https://cloud.trypowermove.com".into(),
                token: TOKEN.into(),
            })
        }
    }
    #[derive(Debug, Clone, Copy)]
    struct Erroring {
        mid: bool,
    }
    impl Net for Erroring {
        fn stream(
            &self,
            request: &NetRequest<'_>,
            _: &AtomicBool,
            on: &mut dyn FnMut(Chunk<'_>) -> Result<(), String>,
        ) -> Result<(), String> {
            assert_eq!(
                request.url,
                "https://cloud.trypowermove.com/v2/aero/chat/completions"
            );
            on(Chunk::Status(200))?;
            let mut sse = String::new();
            if self.mid {
                sse.push_str(&format!(
                    "data: {}\n\n",
                    json!({"id":"c1","object":"chat.completion.chunk","choices":[{"index":0,
                        "delta":{"role":"assistant","content":"Starting"},"finish_reason":null}]})
                ));
            }
            let echoed = format!(
                "bad header authorization: Bearer {TOKEN}; request {}",
                json!({"internal_trace":{"prompt":"secret prompt"}})
            );
            let kind = if self.mid {
                "permission_error"
            } else {
                "invalid_request_error"
            };
            sse.push_str(&format!(
                "data: {}\n\n",
                json!({"error":{"type":kind,"message":echoed}})
            ));
            // In two pieces, so an event arrives split.
            let (a, b) = sse.as_bytes().split_at(sse.len() / 2);
            on(Chunk::Data(a))?;
            on(Chunk::Data(b))
        }
    }
    for (mid, words) in [
        (
            false,
            "The model rejected this request. Remove attachments or start a new thread.",
        ),
        (
            true,
            "Powermove couldn’t access this model. Choose another model or contact support.",
        ),
    ] {
        let fixture = Fixture::new();
        let env = pm_agents::launch::Environment {
            profile: fixture.profile.path().join("app"),
            powermove: Some(Arc::new(Signed)),
            net: Some(Arc::new(Erroring { mid })),
            ..Default::default()
        };
        let model = "pm/anthropic/claude-opus-5-5";
        let live = pm_agents::inference::live(&env, model, "high", None).unwrap();
        let scope = fixture.profile.path().join("aero/sessions/leak");
        let (turn, notes) = fixture.start_choice(
            "leak",
            scope.clone(),
            "Say hello.",
            (Some(model), Some("high")),
            Model::live(live),
            |tools| Box::new(tools),
        );
        let mut seen = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(20);
        let result = loop {
            match turn.try_event() {
                Ok(Event::Completed { result, .. }) => break result,
                Ok(Event::Trace { value, .. }) => seen.push(value.to_string()),
                Ok(_) | Err(mpsc::TryRecvError::Empty) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(3))
                }
                other => panic!("the turn did not finish: {other:?}"),
            }
        };
        // Aero's words, then its own id for the request and nothing else.
        let RunResult::Failure { ok: false, error, cancelled: false } = &result else {
            panic!("mid={mid}: {result:?}");
        };
        let id = error
            .strip_prefix(words)
            .and_then(|rest| rest.strip_prefix(" Request ID: aero-"))
            .unwrap_or_else(|| panic!("mid={mid}: {error}"));
        assert!(
            id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()),
            "mid={mid}: {error}"
        );
        seen.extend(notes.try_iter().map(|note| note.to_string()));
        fn files(dir: &std::path::Path, out: &mut Vec<String>) {
            for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    files(&path, out);
                } else if let Ok(bytes) = std::fs::read(&path) {
                    out.push(String::from_utf8_lossy(&bytes).into_owned());
                }
            }
        }
        files(&scope, &mut seen);
        assert!(!seen.is_empty());
        for text in &seen {
            for leak in [TOKEN, "internal_trace", "secret prompt"] {
                assert!(!text.contains(leak), "mid={mid}: {leak} reached {text}");
            }
        }
    }
}

#[test]
fn stale_revisions_and_read_access_leave_the_project_untouched() {
    let fixture = Fixture::new();
    let wrong = json!([{"type":"set_layer","target":"keeper","patch":{"name":"Wrong"}}]);
    let data = edit_script(Some(fixture.revision + 1), wrong.clone());
    let mut tools = fixture.tools(Access::Project);
    let stale = tools
        .call("script", &data, &mut |_| false)
        .unwrap_err()
        .to_string();
    assert!(stale.contains("changed"), "{stale}");
    tools.finish().unwrap();
    let path = fixture.profile.path().join("direct");
    std::fs::remove_dir_all(path).unwrap();
    let mut read = fixture.tools(Access::Editor);
    let data = edit_script(Some(fixture.revision), wrong);
    let refused = read
        .call("script", &data, &mut |_| true)
        .unwrap_err()
        .to_string();
    assert!(refused.contains("Access"), "{refused}");
    assert_eq!(
        fixture
            .host
            .lock()
            .unwrap()
            .revision(&fixture.project)
            .unwrap(),
        fixture.revision
    );
}

#[test]
fn a_regressed_plan_check_continues_the_fake_model_turn() {
    let fixture = Fixture::new();
    let revision = fixture.revision;
    let state = fixture
        .host
        .lock()
        .unwrap()
        .read_document(&fixture.project)
        .unwrap();
    let index = state["layers"]
        .as_array()
        .unwrap()
        .iter()
        .position(|layer| layer["id"] == "keeper")
        .unwrap();
    let pointer = format!("/layers/{index}/name");
    let (turn, notes) = fixture.start(scripted(move |step, input| match step {
        0 => call("plan","add",None,json!({
            "id":"first","behavior":"Keep the original name","check":{"type":"state","pointer":pointer,"equals":"Keep"}
        })),
        1 => call("plan","verify",None,json!({"id":"first"})),
        2 => call("edit","commands",Some(revision),json!({"commands":[
            {"type":"set_layer","target":"keeper","patch":{"name":"Temporary label"}}
        ]})),
        3 => Reply::Text("I think the edit is done.".into()),
        4 => {
            assert!(String::from_utf8_lossy(input).contains("Plan item first no longer passes"));
            call("edit","commands",Some(revision+1),json!({"commands":[
                {"type":"set_layer","target":"keeper","patch":{"name":"Keep"}}
            ]}))
        }
        _ => Reply::Text("Restored the original name.".into()),
    }), |tools| Box::new(tools));
    assert_eq!(
        complete(&turn),
        RunResult::success("Restored the original name.".into(), Access::Project)
    );
    assert_eq!(
        notes
            .try_iter()
            .filter(|v| v["type"] == "gate-continuation")
            .count(),
        1
    );
}

struct Held {
    tools: Tools,
    started: mpsc::Sender<()>,
    release: mpsc::Receiver<()>,
}
impl aero::Session for Held {
    fn context(&mut self) -> Result<Value, String> {
        aero::Session::context(&mut self.tools)
    }
    fn call(
        &mut self,
        _: &str,
        _: &str,
        _: &mut dyn FnMut(&str) -> bool,
    ) -> Result<aero::ToolResult, String> {
        let _ = self.started.send(());
        let _ = self.release.recv();
        Ok(aero::ToolResult::text("retired"))
    }
    fn failures(&mut self) -> Vec<aero::Failure> {
        Vec::new()
    }
    fn finish(&mut self) -> Result<(), String> {
        aero::Session::finish(&mut self.tools)
    }
}

#[test]
fn stop_retires_a_turn_while_an_in_flight_tool_holds_its_lease() {
    let fixture = Fixture::new();
    let (started, ready) = mpsc::channel();
    let (release, held) = mpsc::channel();
    let (turn, _) = fixture.start(
        Model::fake(|_| call("project", "summary", None, json!({}))),
        move |tools| {
            Box::new(Held {
                tools,
                started,
                release: held,
            })
        },
    );
    ready.recv_timeout(Duration::from_secs(10)).unwrap();
    turn.send(Action::Cancel("cut".into())).unwrap();
    // Stop settles the admitted call before it counts as complete.
    release.send(()).unwrap();
    assert_eq!(complete(&turn), RunResult::failure("Stopped.", true));
}

/// A loopback replay server: each POST gets the next scripted SSE body. A
/// `None` body holds the request open until the test releases it.
struct ReplayServer {
    url: String,
    release: mpsc::Sender<()>,
}

fn sse(events: &[Value]) -> String {
    let mut out = String::new();
    for event in events {
        out.push_str(&format!("data: {event}\n\n"));
    }
    out + "data: [DONE]\n\n"
}

fn finish(reason: &str) -> Value {
    json!({"type":"finish","finishReason":{"unified":reason,"raw":reason},
        "usage":{"inputTokens":{"total":7},"outputTokens":{"total":3}}})
}

fn tool_body(id: &str, name: &str, input: Value) -> Option<String> {
    let input = input.to_string();
    Some(sse(&[
        json!({"type":"tool-input-start","id":id,"toolName":name}),
        json!({"type":"tool-input-delta","id":id,"delta":input}),
        json!({"type":"tool-call","toolCallId":id,"toolName":name,"input":input}),
        finish("tool-calls"),
    ]))
}

fn text_body(text: &str) -> Option<String> {
    Some(sse(&[
        json!({"type":"text-delta","id":"0","delta":text}),
        finish("stop"),
    ]))
}

impl ReplayServer {
    fn start(bodies: Vec<Option<String>>) -> Self {
        use std::io::{BufRead, BufReader, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!(
            "http://127.0.0.1:{}/v1/stream",
            listener.local_addr().unwrap().port()
        );
        let (release, released) = mpsc::channel::<()>();
        std::thread::spawn(move || {
            for body in bodies {
                let Ok((mut stream, _)) = listener.accept() else {
                    return;
                };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut length = 0usize;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap();
                    }
                }
                let mut request = vec![0; length];
                reader.read_exact(&mut request).unwrap();
                let Some(body) = body else {
                    let _ = released.recv_timeout(Duration::from_secs(20));
                    return;
                };
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{body}"
                );
            }
        });
        Self { url, release }
    }
}

/// The eval runner's side of `aero_rpc::serve`: newline JSON both ways.
struct Wire {
    input: std::io::PipeWriter,
    output: mpsc::Receiver<Value>,
    served: std::thread::JoinHandle<pm_mcp::Result<()>>,
}

struct Lines(Vec<u8>, mpsc::Sender<Value>);
impl std::io::Write for Lines {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.extend_from_slice(bytes);
        while let Some(end) = self.0.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.0.drain(..=end).collect();
            let _ = self.1.send(serde_json::from_slice(&line).unwrap());
        }
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Wire {
    fn open(fixture: &Fixture) -> Self {
        let (reader, input) = std::io::pipe().unwrap();
        let (sender, output) = mpsc::channel();
        let host = fixture.host.clone();
        let profile = fixture.profile.path().to_owned();
        let served = std::thread::spawn(move || {
            pm_mcp::aero_rpc::serve(
                std::io::BufReader::new(reader),
                Lines(Vec::new(), sender),
                host,
                profile,
            )
        });
        let mut wire = Self {
            input,
            output,
            served,
        };
        wire.send(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}));
        let init = wire.next();
        let flags = &init["result"]["capabilities"]["experimental"]["powermoveEval"];
        assert_eq!(flags["evaluator"], false, "{init}");
        wire.send(json!({"jsonrpc":"2.0","id":2,"method":"tools/call",
            "params":{"name":"open_project","arguments":{"projectId":fixture.project}}}));
        assert_eq!(wire.next()["result"]["isError"], false);
        wire
    }

    fn send(&mut self, message: Value) {
        use std::io::Write;
        writeln!(self.input, "{message}").unwrap();
    }

    fn next(&self) -> Value {
        self.output
            .recv_timeout(Duration::from_secs(20))
            .expect("eval host answered")
    }

    fn run(&mut self, fixture: &Fixture, id: &str, url: &str) {
        self.send(
            json!({"jsonrpc":"2.0","id":id,"method":"aero/run","params":{
            "runId":id,"projectId":fixture.project,"revision":fixture.revision,
            "prompt":"Cut the flubbed take.","model":"fake/model","effort":"high","wallSecs":30,
            "maxSteps":8,"maxGateContinuations":2,"provider":{"mode":"replay","baseUrl":url}}}),
        );
    }

    /// Notifications until the run's answer, which is returned last.
    fn collect(&self, id: &str) -> (Vec<Value>, Value) {
        let mut events = Vec::new();
        loop {
            let message = self.next();
            if message["id"] == id {
                return (events, message);
            }
            assert_eq!(message["method"], "aero/event", "{message}");
            assert_eq!(message["params"]["runId"], id);
            events.push(message["params"].clone());
        }
    }

    fn close(self) {
        drop(self.input);
        self.served.join().unwrap().unwrap();
    }
}

#[test]
fn aero_run_streams_sequenced_events_and_answers_the_eval_runner() {
    let fixture = Fixture::new();
    let replay = ReplayServer::start(vec![
        tool_body(
            "call-1",
            "script",
            json!({"op":"run","revision":fixture.revision,
                "args":{"script":"await pm.layers.remove(pm.ids.layer('flub'));"}}),
        ),
        text_body("Cut the flubbed take."),
    ]);
    let mut wire = Wire::open(&fixture);
    wire.run(&fixture, "eval-cut", &replay.url);
    let (events, answer) = wire.collect("eval-cut");
    assert_eq!(
        answer["result"],
        json!({"runId":"eval-cut","finalText":"Cut the flubbed take.","completed":true,"reason":"completed"})
    );
    for (seq, event) in events.iter().enumerate() {
        assert_eq!(event["seq"], seq as u64, "{events:?}");
    }
    let kinds: Vec<_> = events
        .iter()
        .map(|event| event["event"]["type"].clone())
        .collect();
    let started = events
        .iter()
        .find(|e| e["event"]["type"] == "tool-started")
        .unwrap();
    assert_eq!(started["event"]["name"], "script");
    let call = &started["event"]["callId"];
    assert!(
        events.iter().any(|e| e["event"]["type"] == "tool-finished"
            && e["event"]["callId"] == *call
            && e["event"]["ok"] == true),
        "{kinds:?}"
    );
    let usage = events
        .iter()
        .find(|e| e["event"]["type"] == "usage")
        .unwrap();
    for key in ["input", "cached", "output"] {
        assert!(usage["event"][key].is_u64(), "{usage}");
    }
    let project = fixture
        .host
        .lock()
        .unwrap()
        .read_document(&fixture.project)
        .unwrap();
    assert_eq!(project["layers"].as_array().unwrap().len(), 1);
    // A second run on the same connection starts from the new revision only.
    wire.run(&fixture, "eval-stale", &replay.url);
    assert!(
        wire.next()["error"]["message"]
            .as_str()
            .unwrap()
            .contains("revision")
    );
    wire.close();
}

#[test]
fn aero_cancel_answers_the_pending_run_while_the_model_is_streaming() {
    let fixture = Fixture::new();
    let replay = ReplayServer::start(vec![None]);
    let mut wire = Wire::open(&fixture);
    wire.run(&fixture, "eval-hold", &replay.url);
    // Another request while the run is in flight is refused, not queued.
    wire.send(json!({"jsonrpc":"2.0","id":9,"method":"tools/list"}));
    assert_eq!(wire.next()["error"]["code"], -32000);
    // A cancel for another run is ignored.
    wire.send(json!({"jsonrpc":"2.0","method":"aero/cancel","params":{"runId":"other","reason":"deadline"}}));
    wire.send(json!({"jsonrpc":"2.0","method":"aero/cancel","params":{"runId":"eval-hold","reason":"deadline"}}));
    let started = Instant::now();
    let (_, answer) = wire.collect("eval-hold");
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(answer["result"]["reason"], "cancelled");
    assert_eq!(answer["result"]["completed"], false);
    assert_eq!(
        fixture
            .host
            .lock()
            .unwrap()
            .revision(&fixture.project)
            .unwrap(),
        fixture.revision
    );
    let _ = replay.release.send(());
    wire.close();
}

fn keeper_name(fixture: &Fixture) -> Value {
    let project = fixture
        .host
        .lock()
        .unwrap()
        .read_document(&fixture.project)
        .unwrap();
    project["layers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|layer| layer["id"] == "keeper")
        .unwrap()["name"]
        .clone()
}

fn undo_once(fixture: &Fixture) {
    fixture
        .host
        .lock()
        .unwrap()
        .undo(&fixture.project, pm_kernel::Origin::Interface, 0)
        .unwrap();
}

#[test]
fn a_failed_edit_rolls_back_without_leaving_an_undo_entry() {
    let fixture = Fixture::new();
    let mut tools = fixture.tools(Access::Project);
    let renamed = tools
        .call(
            "script",
            &rename(Some(fixture.revision), "keeper", "Renamed"),
            &mut |_| false,
        )
        .unwrap();
    assert_eq!(renamed["ok"], true, "{renamed}");
    let revision = fixture
        .host
        .lock()
        .unwrap()
        .revision(&fixture.project)
        .unwrap();
    // A batch whose second command fails applies nothing.
    let failing = script(
        Some(revision),
        r#"await pm.edit([
  { type: "set_layer", target: "keeper", patch: { name: "Half applied" } },
  { type: "set_layer", target: "no-such-layer", patch: { name: "Missing" } },
] as unknown as Command[]);"#,
    );
    let error = tools
        .call("script", &failing, &mut |_| false)
        .unwrap_err()
        .to_string();
    assert!(!error.is_empty());
    assert_eq!(keeper_name(&fixture), "Renamed");
    assert_eq!(
        fixture
            .host
            .lock()
            .unwrap()
            .revision(&fixture.project)
            .unwrap(),
        revision,
        "a rolled-back edit keeps the revision"
    );
    tools.finish().unwrap();
    // One Undo, as a person presses it, reverts the successful edit: the
    // failed one left no empty entry in front of it.
    undo_once(&fixture);
    assert_eq!(keeper_name(&fixture), "Keep");
}

const KILL_CHILD: &str = "PM_AERO_KILL_CHILD";

/// Counts the calls that reach the project tools.
struct Counted {
    tools: Tools,
    calls: Arc<AtomicUsize>,
    hold: bool,
}
impl aero::Session for Counted {
    fn context(&mut self) -> Result<Value, String> {
        aero::Session::context(&mut self.tools)
    }
    fn call(
        &mut self,
        tool: &str,
        input: &str,
        approve: &mut dyn FnMut(&str) -> bool,
    ) -> Result<aero::ToolResult, String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.hold {
            // The child's host is killed while this call runs.
            loop {
                std::thread::park();
            }
        }
        aero::Session::call(&mut self.tools, tool, input, approve)
    }
    fn failures(&mut self) -> Vec<aero::Failure> {
        Vec::new()
    }
    fn finish(&mut self) -> Result<(), String> {
        aero::Session::finish(&mut self.tools)
    }
}

#[test]
fn a_turn_resumes_after_its_host_is_killed_mid_edit_without_rerunning_it() {
    if let Ok(dir) = std::env::var(KILL_CHILD) {
        let dir = std::path::PathBuf::from(dir);
        let fixture = Fixture::new();
        let revision = fixture.revision;
        let calls = Arc::new(AtomicUsize::new(0));
        let held = calls.clone();
        let (_turn, _) = fixture.start_at(
            "before-crash",
            dir.join("session"),
            Model::fake(move |_| {
                call(
                    "edit",
                    "commands",
                    Some(revision),
                    json!({"commands":[{"type":"delete_layers","targets":["flub"]}]}),
                )
            }),
            move |tools| {
                Box::new(Counted {
                    tools,
                    calls: held,
                    hold: true,
                })
            },
        );
        let deadline = Instant::now() + Duration::from_secs(20);
        while calls.load(Ordering::SeqCst) == 0 {
            assert!(Instant::now() < deadline, "the edit never started");
            std::thread::sleep(Duration::from_millis(5));
        }
        // Let the journal store the running call before saying READY.
        std::thread::sleep(Duration::from_millis(500));
        std::fs::write(dir.join("READY"), b"").unwrap();
        loop {
            std::thread::park();
        }
    }
    let dir = tempfile::Builder::new()
        .prefix("pm-aero-kill-")
        .tempdir()
        .unwrap();
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "a_turn_resumes_after_its_host_is_killed_mid_edit_without_rerunning_it",
            "--test-threads=1",
        ])
        .env(KILL_CHILD, dir.path())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    while !dir.path().join("READY").exists() {
        assert!(
            Instant::now() < deadline && child.try_wait().unwrap().is_none(),
            "the child host never reached its edit"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    // SAFETY: the pid is the child this test started.
    unsafe { libc::kill(child.id() as i32, libc::SIGKILL) };
    let _ = child.wait();

    let fixture = Fixture::new();
    let bodies = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let seen = bodies.clone();
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = calls.clone();
    let (turn, _) = fixture.start_at(
        "after-crash",
        dir.path().join("session"),
        Model::fake(move |input| {
            let mut bodies = seen.lock().unwrap();
            bodies.push(String::from_utf8_lossy(input).into_owned());
            Reply::Text(match bodies.len() {
                1 => "The cut may have run before the restart; checking first.".into(),
                _ => "Done.".into(),
            })
        }),
        move |tools| {
            Box::new(Counted {
                tools,
                calls: counted,
                hold: false,
            })
        },
    );
    let mut progress = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(30);
    let result = loop {
        match turn.try_event() {
            Ok(Event::Completed { result, .. }) => break result,
            Ok(Event::Progress { text, .. }) => progress.push(text),
            Ok(_) | Err(mpsc::TryRecvError::Empty) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(3))
            }
            other => panic!("Aero did not finish: {other:?}"),
        }
    };
    assert_eq!(result, RunResult::success("Done.".into(), Access::Project));
    assert!(
        progress.iter().any(|text| text.contains("Resuming")),
        "{progress:?}"
    );
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "the half-run edit was re-run"
    );
    let bodies = bodies.lock().unwrap();
    assert_eq!(bodies.len(), 2, "{bodies:#?}");
    // The resumed turn carries the interrupted edit call; the new prompt
    // runs after it.
    assert!(bodies[0].contains("delete_layers"), "{}", bodies[0]);
    assert!(bodies[1].contains("Cut the flubbed take."));
}


struct Extensions(std::path::PathBuf);
impl pm_mcp::extensions::ExtensionHost for Extensions {
    fn roots(&self) -> Vec<std::path::PathBuf> {
        vec![self.0.join("live")]
    }
    fn history(&self) -> std::path::PathBuf {
        self.0.join("history")
    }
    fn builtins(&self) -> Option<std::path::PathBuf> {
        None
    }
    fn manifest(&self, raw: &Value) -> Result<Value, String> {
        Ok(raw.clone())
    }
    fn check(&self, draft: &pm_ext_history::origin::Origin, _: &Value) -> Result<(), String> {
        let dir = draft.files();
        match std::fs::read_to_string(dir.join("index.ts")) {
            Ok(source) if source.contains("broken") => Err("index.ts:1:1: broken source".into()),
            _ => Ok(()),
        }
    }
    fn reload(&self, _: &[String]) {}
    fn health(&self) -> pm_mcp::Result<Vec<Value>> {
        Ok(Vec::new())
    }
    fn versions(&self) -> pm_ext_history::History {
        pm_ext_history::History::new(&self.0)
    }
    fn hold(&self) -> pm_mcp::Result<pm_ext_history::Lock> {
        writer::hold(&self.0)
    }
    fn replace(
        &self,
        held: &pm_ext_history::Lock,
        change: pm_mcp::extensions::Change<'_>,
    ) -> pm_mcp::Result<()> {
        writer::replace(&self.0, held, change)
    }
    fn api_pack(&self) -> Vec<(String, String)> {
        Vec::new()
    }
}

fn args(op: &str, revision: Option<u64>, args: Value) -> String {
    json!({"op":op,"revision":revision,"args":args}).to_string()
}

/// A `script run` input: `body` planned on `revision`.
fn script(revision: Option<u64>, body: &str) -> String {
    args("run", revision, json!({ "script": body }))
}

/// A script that applies `commands` as they are, with no read first, so it
/// edits at `revision`.
fn edit_script(revision: Option<u64>, commands: Value) -> String {
    script(
        revision,
        &format!("await pm.edit({commands} as unknown as Command[]);"),
    )
}

/// A script that renames layer `target`.
fn rename(revision: Option<u64>, target: &str, name: &str) -> String {
    script(
        revision,
        &format!("await pm.layers.set(pm.ids.layer({target:?}), {{ name: {name:?} }});"),
    )
}

fn write_extension(tools: &mut Tools, id: &str, source: &str) {
    for (path, text) in [
        (
            format!("{id}/manifest.json"),
            json!({"id":id,"name":id,"version":"1.0.0"}).to_string(),
        ),
        (format!("{id}/index.ts"), source.to_owned()),
    ] {
        tools
            .call(
                "files",
                &args("write", None, json!({"path":path,"text":text})),
                &mut |_| true,
            )
            .unwrap();
    }
}

fn read_staged(tools: &mut Tools, path: &str) -> pm_mcp::Result<Value> {
    tools.call(
        "files",
        &args("read", None, json!({"path":path})),
        &mut |_| true,
    )
}

/// Every event until the run completes: (result, progress lines).
fn complete_with_progress(handle: &Handle) -> (RunResult, Vec<String>) {
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut progress = Vec::new();
    loop {
        match handle.try_event() {
            Ok(Event::Completed { result, .. }) => return (result, progress),
            Ok(Event::Progress { text, .. }) => progress.push(text),
            Ok(_) | Err(mpsc::TryRecvError::Empty) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(3))
            }
            other => panic!("Aero did not finish: {other:?}"),
        }
    }
}

/// Holds each project tool call until the test releases it.
struct Gated {
    tools: Tools,
    started: mpsc::Sender<()>,
    release: mpsc::Receiver<()>,
}
impl aero::Session for Gated {
    fn context(&mut self) -> Result<Value, String> {
        aero::Session::context(&mut self.tools)
    }
    fn call(
        &mut self,
        tool: &str,
        input: &str,
        approve: &mut dyn FnMut(&str) -> bool,
    ) -> Result<aero::ToolResult, String> {
        let _ = self.started.send(());
        let _ = self.release.recv();
        aero::Session::call(&mut self.tools, tool, input, approve)
    }
    fn failures(&mut self) -> Vec<aero::Failure> {
        aero::Session::failures(&mut self.tools)
    }
    fn finish(&mut self) -> Result<(), String> {
        aero::Session::finish(&mut self.tools)
    }
    fn halt(&mut self, flag: Arc<std::sync::atomic::AtomicBool>) {
        aero::Session::halt(&mut self.tools, flag);
    }
}

/// P1-1: an edit dispatched to the tool worker when Stop lands never starts,
/// and Stop does not count as complete until the dispatched call settled.
#[test]
fn stop_during_a_dispatched_edit_settles_first_and_never_edits() {
    let fixture = Fixture::new();
    let revision = fixture.revision;
    let (started, ready) = mpsc::channel();
    let (release, held) = mpsc::channel();
    let (turn, _) = fixture.start(
        Model::fake(move |_| {
            call(
                "edit",
                "commands",
                Some(revision),
                json!({"commands":[
                    {"type":"set_layer","target":"keeper","patch":{"name":"Stopped edit"}},
                    {"type":"delete_layers","targets":["flub"]}
                ]}),
            )
        }),
        move |tools| {
            Box::new(Gated {
                tools,
                started,
                release: held,
            })
        },
    );
    ready.recv_timeout(Duration::from_secs(10)).unwrap();
    turn.send(Action::Cancel("cut".into())).unwrap();
    // Still settling: the dispatched call has not answered.
    let quiet = Instant::now() + Duration::from_millis(400);
    while Instant::now() < quiet {
        if let Ok(Event::Completed { .. }) = turn.try_event() {
            panic!("Stop completed before the dispatched edit settled");
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    release.send(()).unwrap();
    assert_eq!(complete(&turn), RunResult::failure("Stopped.", true));
    assert_eq!(keeper_name(&fixture), "Keep", "an edit ran after Stop");
    let layers = fixture
        .host
        .lock()
        .unwrap()
        .read_document(&fixture.project)
        .unwrap()["layers"]
        .as_array()
        .unwrap()
        .len();
    assert_eq!(layers, 2);
}

/// P1-1: Send right after Stop runs the new prompt; the stopped turn is
/// never resumed.
#[test]
fn stop_then_immediate_send_runs_the_new_prompt_and_never_resumes() {
    let fixture = Fixture::new();
    let scope = fixture.profile.path().join("aero/sessions/thread");
    let (asked, waiting) = mpsc::channel();
    let asked = Mutex::new(asked);
    let (first, _) = fixture.start_at(
        "first",
        scope.clone(),
        Model::fake(move |_| {
            let _ = asked.lock().unwrap().send(());
            Reply::Hold
        }),
        |tools| Box::new(tools),
    );
    waiting.recv_timeout(Duration::from_secs(10)).unwrap();
    first.send(Action::Cancel("first".into())).unwrap();
    assert_eq!(complete(&first), RunResult::failure("Stopped.", true));
    let bodies = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen = bodies.clone();
    let (second, _) = fixture.start_at(
        "second",
        scope,
        Model::fake(move |input| {
            seen.lock()
                .unwrap()
                .push(String::from_utf8_lossy(input).into());
            Reply::Text("Fresh start.".into())
        }),
        |tools| Box::new(tools),
    );
    let (result, progress) = complete_with_progress(&second);
    assert_eq!(
        result,
        RunResult::success("Fresh start.".into(), Access::Project)
    );
    assert!(
        !progress.iter().any(|line| line.contains("Resuming")),
        "the stopped turn was resumed: {progress:?}"
    );
    assert_eq!(bodies.lock().unwrap().len(), 1);
}

/// P1-1: Stop while a tool runs, then reopen the thread: the reopened run
/// never resumes the stopped turn and never re-runs its tool.
#[test]
fn stop_then_reopen_never_resumes_the_stopped_turn() {
    let fixture = Fixture::new();
    let scope = fixture.profile.path().join("aero/sessions/thread");
    let (started, ready) = mpsc::channel();
    let (release, held) = mpsc::channel();
    let (first, _) = fixture.start_at(
        "first",
        scope.clone(),
        Model::fake(|_| call("project", "summary", None, json!({}))),
        move |tools| {
            Box::new(Gated {
                tools,
                started,
                release: held,
            })
        },
    );
    ready.recv_timeout(Duration::from_secs(10)).unwrap();
    first.send(Action::Cancel("first".into())).unwrap();
    release.send(()).unwrap();
    assert_eq!(complete(&first), RunResult::failure("Stopped.", true));
    drop(first);
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = calls.clone();
    let (reopened, _) = fixture.start_at(
        "reopened",
        scope,
        Model::fake(|_| Reply::Text("Reopened.".into())),
        move |tools| {
            Box::new(Counted {
                tools,
                calls: counted,
                hold: false,
            })
        },
    );
    let (result, progress) = complete_with_progress(&reopened);
    assert_eq!(
        result,
        RunResult::success("Reopened.".into(), Access::Project)
    );
    assert!(
        !progress.iter().any(|line| line.contains("Resuming")),
        "{progress:?}"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

/// P1-2: a draft that failed to compile survives Stop and the next Send.
#[test]
fn a_draft_survives_stop_after_a_compile_error_and_the_next_send() {
    let fixture = Fixture::new().with_extensions();
    let scope = fixture.profile.path().join("aero/sessions/thread");
    let step = AtomicUsize::new(0);
    let (holding, held) = mpsc::channel();
    let holding = Mutex::new(holding);
    let (first, _) = fixture.start_at(
        "first",
        scope.clone(),
        Model::fake(move |_| match step.fetch_add(1, Ordering::SeqCst) {
            0 => call(
                "files",
                "write",
                None,
                json!({"path":"tint/manifest.json","text":"{\"id\":\"tint\",\"name\":\"tint\",\"version\":\"1.0.0\"}"}),
            ),
            1 => call(
                "files",
                "write",
                None,
                json!({"path":"tint/index.ts","text":"export const draft = 'broken until fixed';"}),
            ),
            2 => call("files", "check", None, json!({"id":"tint"})),
            _ => {
                let _ = holding.lock().unwrap().send(());
                Reply::Hold
            }
        }),
        |tools| Box::new(tools),
    );
    held.recv_timeout(Duration::from_secs(10)).unwrap();
    first.send(Action::Cancel("first".into())).unwrap();
    assert_eq!(complete(&first), RunResult::failure("Stopped.", true));
    let (second, _) = fixture.start_at(
        "second",
        scope,
        Model::fake(|input| {
            if String::from_utf8_lossy(input).contains("broken until fixed") {
                Reply::Text("The draft is still there.".into())
            } else {
                call("files", "read", None, json!({"path":"tint/index.ts"}))
            }
        }),
        |tools| Box::new(tools),
    );
    // The gate fails on the draft (unpublished staging), so the turn ends
    // "not done"; what matters is that the model read the draft back.
    let (result, _) = complete_with_progress(&second);
    match result {
        RunResult::Success { text, .. } => assert_eq!(text, "The draft is still there."),
        RunResult::Failure { error, .. } => assert_eq!(
            error,
            "Aero stopped before its checks passed: 1 problem remains (1 unpublished draft). Review the result before you continue."
        ),
    }
}

/// P1-2: a draft written before the host was killed is there on reopen.
#[test]
fn a_draft_survives_a_killed_host_and_reopen() {
    let fixture = Fixture::new().with_extensions();
    let scope = fixture.profile.path().join("aero/sessions/thread");
    let mut tools = fixture.tools_at(&scope, Access::Project);
    write_extension(&mut tools, "grain", "export const grain = 'kept';");
    // A killed host runs no cleanup.
    std::mem::forget(tools);
    let mut reopened = fixture.tools_at(&scope, Access::Project);
    let read = read_staged(&mut reopened, "grain/index.ts").expect("the draft survived");
    assert!(read.to_string().contains("kept"), "{read}");
}

/// P1-2: a turn that ends with its gate exhausted by unpublished staging
/// leaves the drafts for the next Send.
#[test]
fn a_draft_survives_an_exhausted_gate_and_the_next_send() {
    let fixture = Fixture::new().with_extensions();
    let scope = fixture.profile.path().join("aero/sessions/thread");
    let step = AtomicUsize::new(0);
    let (first, _) = fixture.start_at(
        "first",
        scope.clone(),
        Model::fake(move |_| match step.fetch_add(1, Ordering::SeqCst) {
            0 => call(
                "files",
                "write",
                None,
                json!({"path":"glow/index.ts","text":"export const glow = 'kept for later';"}),
            ),
            _ => Reply::Text("Done, I think.".into()),
        }),
        |tools| Box::new(tools),
    );
    let (result, _) = complete_with_progress(&first);
    assert!(
        matches!(&result, RunResult::Failure { error, .. } if error.starts_with("Aero stopped before its checks passed")),
        "{result:?}"
    );
    let mut reopened = fixture.tools_at(&scope, Access::Project);
    let read = read_staged(&mut reopened, "glow/index.ts").expect("the draft survived");
    assert!(read.to_string().contains("kept for later"), "{read}");
}

/// P1-2: undoing one publication keeps the session's other drafts.
#[test]
fn undoing_a_publication_keeps_unrelated_drafts() {
    let fixture = Fixture::new().with_extensions();
    let scope = fixture.profile.path().join("aero/sessions/thread");
    let mut tools = fixture.tools_at(&scope, Access::Project);
    write_extension(&mut tools, "one", "export const one = 1;");
    let published = tools
        .call(
            "script",
            &script(
                None,
                r#"return await pm.extensions.publish({ extensions: [{ id: "one", action: "created", summary: "One" }] });"#,
            ),
            &mut |_| true,
        )
        .unwrap();
    let change_set = published["value"]["changeSetId"]
        .as_str()
        .unwrap_or_else(|| panic!("{published}"))
        .to_owned();
    write_extension(&mut tools, "two", "export const two = 'draft';");
    tools
        .call(
            "undo",
            &args("extension", None, json!({"changeSetId":change_set})),
            &mut |_| true,
        )
        .unwrap();
    let read = read_staged(&mut tools, "two/index.ts").expect("the unrelated draft stays");
    assert!(read.to_string().contains("draft"), "{read}");
    assert!(
        read_staged(&mut tools, "one/index.ts").is_err(),
        "the undone extension left the stage with its installed tree"
    );
}

/// Someone who takes longer to approve a publish than the script has time
/// left still gets it: the wait isn't the script's, so it doesn't publish
/// and then fail as timed out.
#[test]
fn a_late_approval_does_not_run_the_script_out_of_time() {
    let fixture = Fixture::new().with_extensions();
    let scope = fixture.profile.path().join("aero/sessions/thread");
    let mut tools = fixture.tools_at(&scope, Access::Project);
    write_extension(&mut tools, "one", "export const one = 1;");
    let body = r#"const done = await pm.extensions.publish({ extensions: [{ id: "one", action: "created", summary: "One" }] });
await pm.project.state();
return done;"#;
    let mut asked = 0;
    let published = tools.call(
        "script",
        &args("run", None, json!({"script": body, "timeoutSeconds": 5})),
        &mut |_| {
            asked += 1;
            std::thread::sleep(Duration::from_secs(6));
            true
        },
    );
    let published = published.unwrap_or_else(|error| panic!("{}", error.message));
    assert_eq!(asked, 1);
    assert!(published["value"]["changeSetId"].is_string(), "{published}");
}

/// P1-4: Sol's sequence: a good edit, a rejected batch, then session Undo.
#[test]
fn session_undo_works_after_a_rejected_batch() {
    let fixture = Fixture::new();
    let mut tools = fixture.tools(Access::Project);
    tools
        .call(
            "script",
            &edit_script(
                Some(fixture.revision),
                json!([{"type":"set_layer","target":"keeper","patch":{"name":"Renamed"}}]),
            ),
            &mut |_| false,
        )
        .unwrap();
    let revision = fixture
        .host
        .lock()
        .unwrap()
        .revision(&fixture.project)
        .unwrap();
    assert!(
        tools
            .call(
                "script",
                &edit_script(
                    Some(revision),
                    json!([{"type":"set_layer","target":"no-such-layer","patch":{"name":"x"}}]),
                ),
                &mut |_| false,
            )
            .is_err()
    );
    tools
        .call("undo", &args("session", None, json!({})), &mut |_| false)
        .expect("session Undo stays available after a clean abort");
    assert_eq!(keeper_name(&fixture), "Keep");
}

/// P1-4: session Undo restores authored data byte for byte, lone UTF-16
/// surrogates included.
#[test]
fn session_undo_keeps_lone_surrogates_byte_for_byte() {
    use pm_kernel::{Command as KernelCommand, MediaCommand, Origin};
    let fixture = Fixture::new();
    {
        let mut host = fixture.host.lock().unwrap();
        let revision = host.revision(&fixture.project).unwrap();
        let asset = pm_model::json::parse(
            r#"{"id":"a","name":"Take \ud800 one","kind":"video","dur":3,"w":640,"h":360,"persisted":true,"sourcePath":"/synthetic/take.mp4"}"#,
        )
        .unwrap();
        let command: KernelCommand = MediaCommand::AddAsset {
            asset_id: "a".into(),
            asset,
        }
        .into();
        host.apply_commands(
            &fixture.project,
            vec![command],
            "Synthetic asset",
            Origin::Mcp,
            revision,
            1,
        )
        .unwrap();
    }
    let native = |fixture: &Fixture| {
        let host = fixture.host.lock().unwrap();
        let view = host.view(&fixture.project).unwrap();
        pm_model::json::to_canonical_string(&view.snapshot.document.to_value().unwrap())
    };
    let before = native(&fixture);
    assert!(before.contains(r"\ud800"), "{before}");
    let revision = fixture
        .host
        .lock()
        .unwrap()
        .revision(&fixture.project)
        .unwrap();
    let scope = fixture.profile.path().join("surrogates");
    let mut tools = fixture.tools_at(&scope, Access::Project);
    tools
        .call(
            "script",
            &edit_script(
                Some(revision),
                json!([{"type":"set_layer","target":"keeper","patch":{"name":"Renamed"}}]),
            ),
            &mut |_| false,
        )
        .unwrap();
    tools
        .call("undo", &args("session", None, json!({})), &mut |_| false)
        .unwrap();
    let after = native(&fixture);
    assert!(
        after.contains(r"\ud800"),
        "the surrogate was rewritten: {after}"
    );
    assert!(after.contains("\"Keep\""));
}

/// P1-5: closing the project during a run gives the next edit a terminal
/// conflict, never a panic.
#[test]
fn closing_the_project_during_a_run_gives_a_conflict_not_a_panic() {
    let fixture = Fixture::new();
    let mut tools = fixture.tools(Access::Project);
    fixture.host.lock().unwrap().close_headless().unwrap();
    let _ = tools.call(
        "script",
        &script(None, "return await pm.project.state();"),
        &mut |_| false,
    );
    let error = tools
        .call(
            "script",
            &rename(Some(fixture.revision), "keeper", "x"),
            &mut |_| false,
        )
        .unwrap_err();
    assert_eq!(error.code, "revision_conflict", "{}", error.message);
}

/// Holds the completion check until the test releases it.
struct HeldGate {
    tools: Tools,
    checking: mpsc::Sender<()>,
    release: mpsc::Receiver<()>,
    held: bool,
}
impl aero::Session for HeldGate {
    fn context(&mut self) -> Result<Value, String> {
        aero::Session::context(&mut self.tools)
    }
    fn call(
        &mut self,
        tool: &str,
        input: &str,
        approve: &mut dyn FnMut(&str) -> bool,
    ) -> Result<aero::ToolResult, String> {
        aero::Session::call(&mut self.tools, tool, input, approve)
    }
    fn failures(&mut self) -> Vec<aero::Failure> {
        if !self.held {
            self.held = true;
            let _ = self.checking.send(());
            let _ = self.release.recv();
        }
        Vec::new()
    }
    fn finish(&mut self) -> Result<(), String> {
        aero::Session::finish(&mut self.tools)
    }
}

fn steer(handle: &Handle, run: &str, prompt: &str) {
    let accepted = handle
        .send_checked(Action::Steer {
            run: run.into(),
            prompt: prompt.into(),
            images: Vec::new(),
        })
        .unwrap()
        .recv_timeout(Duration::from_secs(10))
        .unwrap();
    assert!(accepted, "{prompt} was refused");
}

/// The order in which the steers first reach the model.
fn steer_order(bodies: &[String], steers: &[&str]) -> Vec<String> {
    let all = bodies.join("\n");
    let mut found: Vec<(usize, String)> = steers
        .iter()
        .filter_map(|steer| all.find(steer).map(|at| (at, (*steer).to_owned())))
        .collect();
    found.sort();
    found.into_iter().map(|(_, steer)| steer).collect()
}

/// P1-6: steers accepted while the turn is finishing all come back and run,
/// in order (none lost to a single slot or a stale request).
#[test]
fn steers_accepted_at_the_end_of_a_turn_all_run_in_order() {
    let fixture = Fixture::new();
    let bodies = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen = bodies.clone();
    let (checking, at_gate) = mpsc::channel();
    let (release, held) = mpsc::channel();
    let (turn, _) = fixture.start(
        Model::fake(move |input| {
            let mut bodies = seen.lock().unwrap();
            bodies.push(String::from_utf8_lossy(input).into());
            Reply::Text(format!("Answer {}.", bodies.len()))
        }),
        move |tools| {
            Box::new(HeldGate {
                tools,
                checking,
                release: held,
                held: false,
            })
        },
    );
    at_gate.recv_timeout(Duration::from_secs(10)).unwrap();
    let steers = [
        "Steer alpha please",
        "Steer bravo please",
        "Steer charlie please",
    ];
    for text in steers {
        steer(&turn, "cut", text);
    }
    release.send(()).unwrap();
    let (result, _) = complete_with_progress(&turn);
    assert!(matches!(result, RunResult::Success { .. }), "{result:?}");
    let bodies = bodies.lock().unwrap();
    assert_eq!(
        steer_order(&bodies, &steers),
        steers,
        "{} requests",
        bodies.len()
    );
}

/// P1-6: steers accepted before Stop are kept and run first, in order, when
/// the thread is sent to again.
#[test]
fn steers_kept_across_stop_run_in_order_on_the_next_send() {
    let fixture = Fixture::new();
    let scope = fixture.profile.path().join("aero/sessions/thread");
    let (started, ready) = mpsc::channel();
    let (release, held) = mpsc::channel();
    let (first, _) = fixture.start_at(
        "first",
        scope.clone(),
        Model::fake(|_| call("project", "summary", None, json!({}))),
        move |tools| {
            Box::new(Gated {
                tools,
                started,
                release: held,
            })
        },
    );
    ready.recv_timeout(Duration::from_secs(10)).unwrap();
    let steers = ["Then make it blue", "Then make it red"];
    for text in steers {
        steer(&first, "first", text);
    }
    first.send(Action::Cancel("first".into())).unwrap();
    release.send(()).unwrap();
    assert_eq!(complete(&first), RunResult::failure("Stopped.", true));
    let bodies = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen = bodies.clone();
    let (second, _) = fixture.start_prompt(
        "second",
        scope,
        "Now tidy the timeline.",
        Model::fake(move |input| {
            seen.lock()
                .unwrap()
                .push(String::from_utf8_lossy(input).into());
            Reply::Text("Done.".into())
        }),
        |tools| Box::new(tools),
    );
    let (result, _) = complete_with_progress(&second);
    assert!(matches!(result, RunResult::Success { .. }), "{result:?}");
    let bodies = bodies.lock().unwrap();
    let order = steer_order(&bodies, &[steers[0], steers[1], "Now tidy the timeline."]);
    assert_eq!(order, [steers[0], steers[1], "Now tidy the timeline."]);
}

/// P1-6: a steer the core admits but then answers with a REQUEST_DONE that
/// is not FX_OK (FX_STALE, or an error: here the turn's steer queue is full)
/// comes back and runs as a prompt. Every steer the panel was told was
/// accepted reaches the model.
#[test]
fn a_steer_answered_not_ok_comes_back_and_reaches_the_model() {
    let fixture = Fixture::new();
    let bodies = Arc::new(Mutex::new(String::new()));
    let seen = bodies.clone();
    let (turn, _) = fixture.start(
        Model::fake(move |input| {
            seen.lock()
                .unwrap()
                .push_str(&String::from_utf8_lossy(input));
            Reply::Text("ok".into())
        }),
        |tools| Box::new(tools),
    );
    let mut replies = Vec::new();
    for index in 0..80 {
        let text = format!("Steer number {index:03} now");
        match turn.send_checked(Action::Steer {
            run: "cut".into(),
            prompt: text.clone(),
            images: Vec::new(),
        }) {
            Ok(reply) => replies.push((text, reply)),
            Err(_) => break,
        }
    }
    let accepted: Vec<String> = replies
        .into_iter()
        .filter_map(|(text, reply)| {
            reply
                .recv_timeout(Duration::from_secs(20))
                .ok()
                .filter(|ok| *ok)
                .map(|_| text)
        })
        .collect();
    let (result, _) = complete_with_progress(&turn);
    assert!(matches!(result, RunResult::Success { .. }), "{result:?}");
    assert!(
        accepted.len() > 10,
        "only {} steers were accepted",
        accepted.len()
    );
    let bodies = bodies.lock().unwrap();
    let lost: Vec<_> = accepted
        .iter()
        .filter(|text| !bodies.contains(text.as_str()))
        .collect();
    assert!(
        lost.is_empty(),
        "accepted steers never reached the model: {lost:?}"
    );
}

/// A copy of the fixture with layers hidden on purpose (opacity 0, as a
/// real project's loading veils are): the project check reports each one
/// as never visible before any turn starts.
fn with_hidden_layers(fixture: Fixture) -> Fixture {
    {
        let mut seed = McpSession::new(fixture.host.clone());
        seed.dispatch("start_session", &json!({"prompt":"Seed hidden layers"}))
            .unwrap();
        let commands: Vec<_> = (0..3)
            .flat_map(|n| {
                let id = format!("veil{n}");
                [
                    json!({"type":"add_layer","id":id,"name":format!("Loading veil {n}"),
                        "layerType":"solid","from":0,"duration":4}),
                    json!({"type":"set_property","target":id,"path":"opacity","value":0}),
                ]
            })
            .collect();
        seed.dispatch("apply_commands", &json!({"commands":commands}))
            .unwrap();
        let check = seed.dispatch("check_project", &json!({})).unwrap();
        assert_eq!(
            check["issues"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|issue| issue["code"] == "never-visible")
                .count(),
            3,
            "{check}"
        );
        seed.finish(true).unwrap();
    }
    let revision = fixture
        .host
        .lock()
        .unwrap()
        .revision(&fixture.project)
        .unwrap();
    Fixture {
        revision,
        ..fixture
    }
}

/// Every request body the fake model received, in order.
fn recorded(
    f: impl Fn(usize, &str) -> Reply + Send + Sync + 'static,
) -> (Model, Arc<Mutex<Vec<String>>>) {
    let bodies = Arc::new(Mutex::new(Vec::new()));
    let seen = bodies.clone();
    let model = scripted(move |step, input| {
        let body = String::from_utf8_lossy(input).into_owned();
        seen.lock().unwrap().push(body.clone());
        f(step, &body)
    });
    (model, bodies)
}

/// PM-730: on a real project the gate sent the project's own hidden layers
/// to the model as problems to fix, three rounds, then failed the turn.
#[test]
fn a_rename_on_a_project_with_hidden_layers_passes_the_gate_in_one_round() {
    let fixture = with_hidden_layers(Fixture::new());
    let rev = fixture.revision;
    let (model, bodies) = recorded(move |step, _| match step {
        0 => call(
            "edit",
            "commands",
            Some(rev),
            json!({"commands":[{"type":"set_layer","target":"keeper","patch":{"name":"Harness Title"}}]}),
        ),
        _ => Reply::Text("Renamed Keep to Harness Title.".into()),
    });
    let (turn, notes) = fixture.start(model, |tools| Box::new(tools));
    assert_eq!(
        complete(&turn),
        RunResult::success("Renamed Keep to Harness Title.".into(), Access::Project)
    );
    assert_eq!(
        notes
            .try_iter()
            .filter(|v| v["type"] == "gate-continuation")
            .count(),
        0
    );
    let bodies = bodies.lock().unwrap();
    assert_eq!(bodies.len(), 2, "one edit, one answer, no repair round");
    // Their names reach the model only in its own reads of the project,
    // never as findings to fix.
    for body in bodies.iter() {
        assert!(!body.contains("never shows"), "{body}");
        assert!(!body.contains("Completion checks failed"), "{body}");
    }
    let project = fixture
        .host
        .lock()
        .unwrap()
        .read_document(&fixture.project)
        .unwrap();
    let layers = project["layers"].as_array().unwrap();
    assert!(layers.iter().any(|l| l["name"] == "Harness Title"));
    assert_eq!(
        layers
            .iter()
            .filter(|l| l["name"].as_str().unwrap().starts_with("Loading veil"))
            .count(),
        3
    );
}

/// PM-730: a problem the turn adds still fails the gate, and the repair
/// prompt names that one problem, not the project's older findings.
#[test]
fn a_problem_the_turn_adds_is_the_only_one_the_gate_names() {
    let fixture = with_hidden_layers(Fixture::new());
    let rev = fixture.revision;
    let (model, bodies) = recorded(move |step, _| match step {
        0 => call(
            "edit",
            "commands",
            Some(rev),
            json!({"commands":[{"type":"set_property","target":"flub","path":"opacity","value":0}]}),
        ),
        1 => Reply::Text("Hid the flubbed take.".into()),
        2 => call(
            "edit",
            "commands",
            Some(rev + 1),
            json!({"commands":[{"type":"set_property","target":"flub","path":"opacity","value":100}]}),
        ),
        _ => Reply::Text("Showed the take again.".into()),
    });
    let (turn, notes) = fixture.start(model, |tools| Box::new(tools));
    assert_eq!(
        complete(&turn),
        RunResult::success("Showed the take again.".into(), Access::Project)
    );
    let continued: Vec<_> = notes
        .try_iter()
        .filter(|v| v["type"] == "gate-continuation")
        .collect();
    assert_eq!(continued.len(), 1, "{continued:?}");
    let failures = continued[0]["failures"].as_array().unwrap();
    assert_eq!(failures.len(), 1, "{failures:?}");
    assert!(
        failures[0].as_str().unwrap().starts_with(
            "“Remove” is fully transparent wherever it plays in 0s–4s (its opacity or its group's opacity is 0), so it never shows. (layer flub"
        ),
        "{failures:?}"
    );
    let bodies = bodies.lock().unwrap();
    // The edit's own result warns about the new problem only.
    assert!(
        bodies[1].contains("“Remove” is fully transparent"),
        "{}",
        bodies[1]
    );
    let repair = &bodies[2];
    assert!(repair.contains("Completion checks failed"), "{repair}");
    for body in bodies.iter() {
        assert!(!body.contains("“Loading veil"), "{body}");
    }
}

/// PM-730: a gate still failing after its last round ends the turn in one
/// plain sentence (the panel showed "couldn't finish" and Details the raw
/// JSON list).
#[test]
fn an_exhausted_gate_ends_the_turn_in_plain_words() {
    let fixture = with_hidden_layers(Fixture::new());
    let rev = fixture.revision;
    let (model, _) = recorded(move |step, _| match step {
        0 => call(
            "edit",
            "commands",
            Some(rev),
            json!({"commands":[{"type":"set_property","target":"flub","path":"opacity","value":0}]}),
        ),
        _ => Reply::Text("Done.".into()),
    });
    let (turn, notes) = fixture.start(model, |tools| Box::new(tools));
    let RunResult::Failure { error, .. } = complete(&turn) else {
        panic!("an unrepaired problem fails the turn");
    };
    assert_eq!(
        notes
            .try_iter()
            .filter(|v| v["type"] == "gate-continuation")
            .count(),
        3
    );
    assert_eq!(
        error,
        "Aero stopped before its checks passed: 1 problem remains (1 hidden layer). Review the result before you continue."
    );
    assert!(
        !error.contains(['{', '[', '"']) && error.len() <= 400,
        "{error}"
    );
}

/// The person's own edit through another session (the editor's writer).
fn person_edits(fixture: &Fixture, commands: Value) {
    let mut person = McpSession::new(fixture.host.clone());
    person
        .dispatch("start_session", &json!({"prompt":"The person edits"}))
        .unwrap();
    person
        .dispatch("apply_commands", &json!({ "commands": commands }))
        .unwrap();
    person.finish(true).unwrap();
}

fn revision_now(host: &Arc<Mutex<Automation>>, project: &str) -> u64 {
    host.lock().unwrap().revision(project).unwrap()
}

fn layer_value(fixture: &Fixture, id: &str, path: &str) -> Value {
    let project = fixture
        .host
        .lock()
        .unwrap()
        .read_document(&fixture.project)
        .unwrap();
    let layer = project["layers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|layer| layer["id"] == id)
        .unwrap()
        .clone();
    path.split('/').fold(layer, |v, key| v[key].clone())
}

/// PM-730 P1-6: the turn's final words are a fixed sentence with counts.
/// A plan item's wording (here JSON and a credential) never reaches them.
#[test]
fn an_exhausted_gate_never_quotes_a_plan_or_the_project() {
    const SECRET: &str = "sk-live-PM730-never-shown";
    let fixture = Fixture::new();
    let revision = fixture.revision;
    let index = fixture
        .host
        .lock()
        .unwrap()
        .read_document(&fixture.project)
        .unwrap()["layers"]
        .as_array()
        .unwrap()
        .iter()
        .position(|layer| layer["id"] == "keeper")
        .unwrap();
    let pointer = format!("/layers/{index}/name");
    let behavior = format!("Keep {{\"token\":\"{SECRET}\",\"list\":[1]}} \"Keep\"");
    let (model, _) = recorded(move |step, _| match step {
        0 => call(
            "plan",
            "add",
            None,
            json!({
                "id":"first","behavior":behavior,"check":{"type":"state","pointer":pointer,"equals":"Keep"}
            }),
        ),
        1 => call("plan", "verify", None, json!({"id":"first"})),
        2 => call(
            "edit",
            "commands",
            Some(revision),
            json!({"commands":[{"type":"set_layer","target":"keeper","patch":{"name":"Other"}}]}),
        ),
        _ => Reply::Text("Done.".into()),
    });
    let (turn, _) = fixture.start(model, |tools| Box::new(tools));
    let result = complete(&turn);
    let serialized = serde_json::to_string(&result).unwrap();
    let RunResult::Failure { error, .. } = result else {
        panic!("the regressed plan fails the turn");
    };
    assert_eq!(
        error,
        "Aero stopped before its checks passed: 1 problem remains (1 plan check). Review the result before you continue."
    );
    assert!(
        error.len() <= 200 && !error.contains(['{', '[', '"']),
        "{error}"
    );
    assert!(!serialized.contains(SECRET), "{serialized}");
}

/// PM-730 P1-2: a layer the person hides while the turn runs is their
/// choice: no tool result and no gate round asks the model to change it.
#[test]
fn a_layer_the_person_hides_mid_turn_is_never_the_models_to_fix() {
    let fixture = Arc::new(Fixture::new());
    let person = fixture.clone();
    let (model, bodies) = recorded(move |step, _| match step {
        0 => {
            person_edits(
                &person,
                json!([{"type":"set_property","target":"flub","path":"opacity","value":0}]),
            );
            let revision = revision_now(&person.host, &person.project);
            call(
                "edit",
                "commands",
                Some(revision),
                json!({"commands":[{"type":"set_layer","target":"keeper","patch":{"name":"Harness Title"}}]}),
            )
        }
        _ => Reply::Text("Renamed.".into()),
    });
    let (turn, notes) = fixture.start(model, |tools| Box::new(tools));
    assert_eq!(
        complete(&turn),
        RunResult::success("Renamed.".into(), Access::Project)
    );
    assert_eq!(
        notes
            .try_iter()
            .filter(|v| v["type"] == "gate-continuation")
            .count(),
        0
    );
    let bodies = bodies.lock().unwrap();
    assert_eq!(bodies.len(), 2, "one edit, one answer, no repair round");
    assert!(!bodies[1].contains("“Remove”"), "{}", bodies[1]);
    assert_eq!(
        layer_value(&fixture, "flub", "p/opacity/v").as_f64(),
        Some(0.),
        "the person's choice stays"
    );
}

/// Holds the first gate check until released (so a steer queues a second
/// prompt behind the turn), and otherwise is the real tools.
struct FirstGateHeld {
    tools: Tools,
    checking: mpsc::Sender<()>,
    release: mpsc::Receiver<()>,
    held: bool,
}
impl aero::Session for FirstGateHeld {
    fn context(&mut self) -> Result<Value, String> {
        aero::Session::context(&mut self.tools)
    }
    fn call(
        &mut self,
        tool: &str,
        input: &str,
        approve: &mut dyn FnMut(&str) -> bool,
    ) -> Result<aero::ToolResult, String> {
        aero::Session::call(&mut self.tools, tool, input, approve)
    }
    fn failures(&mut self) -> Vec<aero::Failure> {
        if !self.held {
            self.held = true;
            let _ = self.checking.send(());
            let _ = self.release.recv();
        }
        aero::Session::failures(&mut self.tools)
    }
    fn finish(&mut self) -> Result<(), String> {
        aero::Session::finish(&mut self.tools)
    }
    fn begin(&mut self) {
        aero::Session::begin(&mut self.tools)
    }
}

/// PM-730 P1-3: the person's next request, sent as the first one ends,
/// owes nothing the first one fixed. The turn hid a layer and showed it
/// again; the person then hides it and asks for a rename: no repair round.
/// (The core joins a steer sent at the gate into the running turn; a fresh
/// prompt's reset is a_fresh_prompt_forgets_what_the_last_turn_introduced.)
#[test]
fn a_request_sent_as_the_turn_ends_owes_nothing_the_turn_fixed() {
    let fixture = Arc::new(Fixture::new());
    let rev = fixture.revision;
    let person = fixture.clone();
    let (model, _) = recorded(move |step, _| match step {
        0 => call(
            "edit",
            "commands",
            Some(rev),
            json!({"commands":[{"type":"set_property","target":"flub","path":"opacity","value":0}]}),
        ),
        1 => call(
            "edit",
            "commands",
            Some(rev + 1),
            json!({"commands":[{"type":"set_property","target":"flub","path":"opacity","value":100}]}),
        ),
        2 => Reply::Text("Prompt one done.".into()),
        3 => {
            person_edits(
                &person,
                json!([{"type":"set_property","target":"flub","path":"opacity","value":0}]),
            );
            let revision = revision_now(&person.host, &person.project);
            call(
                "edit",
                "commands",
                Some(revision),
                json!({"commands":[{"type":"set_layer","target":"keeper","patch":{"name":"Harness Title"}}]}),
            )
        }
        _ => Reply::Text("Renamed.".into()),
    });
    let (checking, at_gate) = mpsc::channel();
    let (release, held) = mpsc::channel();
    let (turn, notes) = fixture.start(model, move |tools| {
        Box::new(FirstGateHeld {
            tools,
            checking,
            release: held,
            held: false,
        })
    });
    at_gate.recv_timeout(Duration::from_secs(10)).unwrap();
    steer(&turn, "cut", "Steer: now rename Keep please");
    release.send(()).unwrap();
    let (result, _) = complete_with_progress(&turn);
    assert_eq!(
        result,
        RunResult::success("Renamed.".into(), Access::Project)
    );
    assert_eq!(
        notes
            .try_iter()
            .filter(|v| v["type"] == "gate-continuation")
            .count(),
        0
    );
    assert_eq!(
        layer_value(&fixture, "flub", "p/opacity/v").as_f64(),
        Some(0.)
    );
}

/// The fixture with a composition `comp` the editor doesn't have open.
fn with_composition(
    fixture: Fixture,
    comp: &str,
    fps: f64,
    duration: f64,
    commands: Value,
) -> Fixture {
    {
        let mut host = fixture.host.lock().unwrap();
        let revision = host.revision(&fixture.project).unwrap();
        host.apply_commands(
            &fixture.project,
            vec![
                pm_kernel::CompCommand::Create {
                    comp_id: comp.into(),
                    settings: pm_kernel::commands::comps::NewComp {
                        name: Some(comp.into()),
                        fps: Some(fps),
                        duration: Some(duration),
                        ..Default::default()
                    },
                }
                .into(),
            ],
            "Fixture",
            pm_kernel::Origin::Mcp,
            revision,
            1,
        )
        .unwrap();
    }
    let mut seed = McpSession::new(fixture.host.clone());
    seed.dispatch("start_session", &json!({"prompt":"Seed a composition"}))
        .unwrap();
    seed.dispatch(
        "apply_commands",
        &json!({"compositionId":comp,"commands":commands}),
    )
    .unwrap();
    seed.finish(true).unwrap();
    let revision = revision_now(&fixture.host, &fixture.project);
    Fixture {
        revision,
        ..fixture
    }
}

fn comp_layers(fixture: &Fixture, comp: &str) -> Vec<Value> {
    let mut reader = McpSession::new(fixture.host.clone());
    reader
        .dispatch("start_session", &json!({"prompt":"Read"}))
        .unwrap();
    let state = reader
        .dispatch(
            "get_project_state",
            &json!({"compositionId":comp,"indexOnly":true}),
        )
        .unwrap();
    reader.finish(false).unwrap();
    state["layers"].as_array().unwrap().clone()
}

/// PM-730: an edit is checked in the composition it lands in, and an edit
/// the kernel can't take back (one aimed at a composition by id, PM-734) is
/// never refused: it is applied, the model is told what it broke, and one
/// Undo takes it back. The project and the undo history agree.
#[test]
fn an_edit_in_a_closed_composition_is_kept_and_warned_never_refused_half_applied() {
    let fixture = with_composition(
        Fixture::new(),
        "pre",
        30.,
        4.,
        json!([{"type":"add_layer","id":"inside","name":"Inside","layerType":"solid","from":0,"duration":4}]),
    );
    let rev = fixture.revision;
    let (model, bodies) = recorded(move |step, _| match step {
        0 => call(
            "edit",
            "commands",
            Some(rev),
            json!({"compositionId":"pre","commands":[{"type":"delete_layers","targets":["inside"]}]}),
        ),
        _ => Reply::Text("Done.".into()),
    });
    let (turn, _) = fixture.start(model, |tools| Box::new(tools));
    let result = complete(&turn);
    assert!(
        matches!(&result, RunResult::Failure { error, .. } if error.contains("1 blank range")),
        "{result:?}"
    );
    let bodies = bodies.lock().unwrap();
    assert!(!bodies[1].contains("Project check failed"), "{}", bodies[1]);
    assert!(
        bodies[1].contains("It is applied (one Undo takes it back)"),
        "{}",
        bodies[1]
    );
    assert!(
        bodies[1].contains("newly blank span totaling 4s"),
        "{}",
        bodies[1]
    );
    assert!(
        comp_layers(&fixture, "pre").is_empty(),
        "the edit is applied"
    );
    undo_once(&fixture);
    assert!(
        comp_layers(&fixture, "pre")
            .iter()
            .any(|layer| layer["id"] == "inside"),
        "one Undo takes it back"
    );
}

/// PM-730 P1-1: the person opening another composition mid-turn shows the
/// model none of that composition's older findings.
#[test]
fn opening_another_composition_mid_turn_surfaces_nothing_from_it() {
    let fixture = Arc::new(with_composition(
        Fixture::new(),
        "pre",
        30.,
        4.,
        json!([
            {"type":"add_layer","id":"inside","name":"Inside","layerType":"solid","from":0,"duration":4},
            {"type":"add_layer","id":"preveil","name":"Pre veil","layerType":"solid","from":0,"duration":4},
            {"type":"set_property","target":"preveil","path":"opacity","value":0}
        ]),
    ));
    let rev = fixture.revision;
    let person = fixture.clone();
    let (model, bodies) = recorded(move |step, _| match step {
        0 => call(
            "edit",
            "commands",
            Some(rev),
            json!({"commands":[{"type":"set_layer","target":"keeper","patch":{"name":"Harness Title"}}]}),
        ),
        1 => {
            let mut host = person.host.lock().unwrap();
            let revision = host.revision(&person.project).unwrap();
            host.apply_commands(
                &person.project,
                vec![
                    pm_kernel::CompCommand::Open {
                        comp_id: "pre".into(),
                    }
                    .into(),
                ],
                "Open",
                pm_kernel::Origin::Mcp,
                revision,
                1,
            )
            .unwrap();
            Reply::Text("Renamed.".into())
        }
        _ => Reply::Text("Renamed again.".into()),
    });
    let (turn, notes) = fixture.start(model, |tools| Box::new(tools));
    assert_eq!(
        complete(&turn),
        RunResult::success("Renamed.".into(), Access::Project)
    );
    assert_eq!(
        notes
            .try_iter()
            .filter(|v| v["type"] == "gate-continuation")
            .count(),
        0
    );
    for body in bodies.lock().unwrap().iter() {
        assert!(!body.contains("“Pre veil”"), "{body}");
    }
}

/// The open composition: 50 one-second layers two seconds apart, so 50
/// blank ranges, more than the public check lists.
fn strip() -> Fixture {
    let layers: Vec<_> = (0..50)
        .map(|k| {
            json!({"type":"add_layer","id":format!("s{k}"),"name":format!("Strip {k}"),
                "layerType":"solid","from":2 * k,"duration":1})
        })
        .collect();
    let fixture = with_composition(Fixture::new(), "strip", 10., 100., json!(layers));
    let mut reader = McpSession::new(fixture.host.clone());
    reader
        .dispatch("start_session", &json!({"prompt":"Read"}))
        .unwrap();
    let check = reader
        .dispatch("check_project", &json!({"compositionId":"strip"}))
        .unwrap();
    reader.finish(false).unwrap();
    let blank = check["issues"]
        .as_array()
        .unwrap()
        .iter()
        .find(|issue| issue["code"] == "empty-frames")
        .unwrap()
        .clone();
    assert!(
        blank["message"].as_str().unwrap().contains("in 50 spans"),
        "{blank}"
    );
    {
        let mut host = fixture.host.lock().unwrap();
        let revision = host.revision(&fixture.project).unwrap();
        host.apply_commands(
            &fixture.project,
            vec![
                pm_kernel::CompCommand::Open {
                    comp_id: "strip".into(),
                }
                .into(),
            ],
            "Open",
            pm_kernel::Origin::Mcp,
            revision,
            1,
        )
        .unwrap();
    }
    let revision = revision_now(&fixture.host, &fixture.project);
    Fixture {
        revision,
        ..fixture
    }
}

fn strip_edit(command: Value) -> (Fixture, String) {
    let fixture = strip();
    let rev = fixture.revision;
    let (model, bodies) = recorded(move |step, _| match step {
        0 => call(
            "edit",
            "commands",
            Some(rev),
            json!({ "commands": [command] }),
        ),
        _ => Reply::Text("Done.".into()),
    });
    let (turn, _) = fixture.start(model, |tools| Box::new(tools));
    complete(&turn);
    let edit = bodies.lock().unwrap()[1].clone();
    (fixture, edit)
}

/// PM-730 P1-4: closing the first blank range is no failure, though the
/// project's 41st blank range then moves into the first forty.
#[test]
fn closing_a_gap_never_surfaces_the_projects_forty_first() {
    let (fixture, edit) =
        strip_edit(json!({"type":"set_layer","target":"s0","patch":{"duration":2}}));
    assert!(!edit.contains("Project check failed"), "{edit}");
    let s0 = comp_layers(&fixture, "strip")
        .into_iter()
        .find(|layer| layer["id"] == "s0")
        .unwrap();
    assert_eq!(s0["duration"].as_f64(), Some(2.), "{s0}");
}

/// PM-730 P1-4: a new blank range past the first forty is still caught.
#[test]
fn a_new_gap_past_the_first_forty_is_caught() {
    let (fixture, edit) = strip_edit(json!({"type":"delete_layers","targets":["s47"]}));
    assert!(edit.contains("Project check failed"), "{edit}");
    assert!(edit.contains("[[94.0,95.0]]"), "only the new range: {edit}");
    drop(fixture);
}

/// PM-730 P1-3: a fresh prompt in the same session starts owing nothing:
/// what the last turn's own edits introduced is no longer the model's.
#[test]
fn a_fresh_prompt_forgets_what_the_last_turn_introduced() {
    let fixture = Fixture::new();
    let mut tools = fixture.tools(Access::Project);
    tools
        .call(
            "script",
            &edit_script(
                Some(fixture.revision),
                json!([{"type":"set_property","target":"flub","path":"opacity","value":0}]),
            ),
            &mut |_| false,
        )
        .unwrap();
    let owed = aero::Session::failures(&mut tools);
    assert_eq!(owed.len(), 1, "{owed:?}");
    assert_eq!(owed[0].kind, aero::Failing::HiddenLayer);
    aero::Session::begin(&mut tools);
    assert_eq!(aero::Session::failures(&mut tools), Vec::new());
    assert_eq!(
        layer_value(&fixture, "flub", "p/opacity/v").as_f64(),
        Some(0.)
    );
}

/// Media states for the offline-media test: "live" plays, anything else
/// is offline.
struct Library;
impl pm_mcp::media::MediaRegistry for Library {
    fn state(&self, _: &str, id: &str) -> pm_mcp::media::MediaState {
        pm_mcp::media::MediaState {
            available: id == "live",
            duration: (id == "live").then_some(30.),
            has_audio: id == "live",
            ..Default::default()
        }
    }
}

/// PM-730: switching a layer to media that is offline is the edit's doing:
/// it is caught, though media that goes offline on its own never is.
#[test]
fn switching_a_track_to_offline_media_is_caught() {
    let fixture = Fixture::new();
    {
        let mut host = fixture.host.lock().unwrap();
        let commands: Vec<pm_kernel::Command> = ["live", "gone"]
            .into_iter()
            .map(|id| {
                pm_kernel::MediaCommand::AddAsset {
                    asset_id: id.into(),
                    asset: pm_model::json::parse(
                        &json!({"id":id,"name":id,"kind":"audio","dur":30,"persisted":true})
                            .to_string(),
                    )
                    .unwrap(),
                }
                .into()
            })
            .collect();
        let revision = host.revision(&fixture.project).unwrap();
        host.apply_commands(
            &fixture.project,
            commands,
            "Synthetic media",
            pm_kernel::Origin::Mcp,
            revision,
            1,
        )
        .unwrap();
        host.media_registry = Some(Arc::new(Library));
    }
    person_edits(
        &fixture,
        json!([{"type":"add_layer","id":"track","name":"Track","layerType":"audio",
            "from":0,"duration":4,"content":{"asset":"live"}}]),
    );
    let fixture = Fixture {
        revision: revision_now(&fixture.host, &fixture.project),
        ..fixture
    };
    let rev = fixture.revision;
    let (model, bodies) = recorded(move |step, _| match step {
        0 => call(
            "edit",
            "commands",
            Some(rev),
            json!({"commands":[{"type":"set_content","target":"track","patch":{"asset":"gone"}}]}),
        ),
        _ => Reply::Text("Switched.".into()),
    });
    let (turn, _) = fixture.start(model, |tools| Box::new(tools));
    complete(&turn);
    let bodies = bodies.lock().unwrap();
    assert!(bodies[1].contains("media-offline"), "{}", bodies[1]);
    assert_eq!(
        layer_value(&fixture, "track", "d/asset"),
        "live",
        "the refused switch is taken back"
    );
}

/// Aero's one route, as each request leaves Powermove (PM-746, PM-750):
/// emulate (`PM_EMULATE`, its executable) answers Chat Completions on a
/// loopback port of its own, standing in for Powermove inference. Fake
/// credentials only, in memory.
mod routes {
    use super::*;
    use pm_agents::edge::{Chunk, Loopback, MemorySecrets, Net, NetRequest};
    use pm_agents::inference::{PowermoveAccount, Session};
    use pm_agents::launch::Environment;
    use pm_agents::{compatible, keys};
    use std::process::{Child, Command, Stdio};
    use std::sync::atomic::AtomicBool;

    const ORIGIN: &str = "https://cloud.trypowermove.com";
    const TOKEN: &str = "pm-session-fake-routes";

    struct Emulate {
        child: Child,
        base: String,
        _dir: tempfile::TempDir,
    }
    impl Drop for Emulate {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
    /// emulate with `rules`, or `None` (the test is skipped, and says so)
    /// when `PM_EMULATE` is unset.
    fn emulate(rules: Value) -> Option<Emulate> {
        let Some(bin) = std::env::var_os("PM_EMULATE") else {
            eprintln!("skipped: PM_EMULATE (emulate's executable) is not set");
            return None;
        };
        let dir = tempfile::tempdir().unwrap();
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let models = [
            "openai/gpt-6-sol",
            "anthropic/claude-opus-5-5",
            "claude-opus-5-5",
            "claude-opus-4-6",
            "claude-haiku-4-5-20251001",
            "claude-3-7-sonnet-20250219",
        ];
        let seed = json!({"ai":{"strict":false,"models":models,"rules":rules}});
        let path = dir.path().join("seed.yaml");
        std::fs::write(&path, seed.to_string()).unwrap();
        let child = Command::new(bin)
            .args(["start", "--service", "ai", "--host", "127.0.0.1", "--port"])
            .arg(port.to_string())
            .arg("--seed")
            .arg(&path)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let emulate = Emulate {
            child,
            base: format!("http://127.0.0.1:{port}"),
            _dir: dir,
        };
        let deadline = Instant::now() + Duration::from_secs(30);
        let rules = format!("{}/_ai/rules", emulate.base);
        let get = NetRequest {
            method: "GET",
            url: &rules,
            headers: &[],
            body: b"",
        };
        while pm_agents::edge::fetch(&Loopback, &get).map_or(true, |(code, _)| code != 200) {
            assert!(Instant::now() < deadline, "emulate did not start");
            std::thread::sleep(Duration::from_millis(100));
        }
        Some(emulate)
    }

    /// One request as it left Powermove's fetch edge (credential headers
    /// included), and the reply's bytes.
    #[derive(Clone, Debug)]
    struct Sent {
        url: String,
        headers: Vec<(String, String)>,
        body: Value,
    }
    impl Sent {
        fn header(&self, name: &str) -> Option<&str> {
            self.headers
                .iter()
                .find(|(n, _)| n.eq_ignore_ascii_case(name))
                .map(|(_, v)| v.as_str())
        }
    }
    /// The app's network as the routes see it: every provider origin
    /// (Powermove's and the ones Aero must never reach) goes to emulate.
    #[derive(Debug)]
    struct Wire {
        base: String,
        sent: Mutex<Vec<Sent>>,
    }
    impl Net for Wire {
        fn stream(
            &self,
            request: &NetRequest<'_>,
            stop: &AtomicBool,
            on: &mut dyn FnMut(Chunk<'_>) -> Result<(), String>,
        ) -> Result<(), String> {
            let url = [
                ORIGIN,
                "https://chatgpt.com",
                "https://api.openai.com",
                "https://api.anthropic.com",
            ]
            .iter()
            .find_map(|origin| request.url.strip_prefix(origin))
            .map_or_else(
                || request.url.to_owned(),
                |rest| format!("{}{rest}", self.base),
            );
            self.sent.lock().unwrap().push(Sent {
                url: request.url.into(),
                headers: request.headers.to_vec(),
                body: serde_json::from_slice(request.body).unwrap_or_default(),
            });
            Loopback.stream(
                &NetRequest {
                    url: &url,
                    ..*request
                },
                stop,
                on,
            )
        }
    }

    /// The signed-in Powermove account.
    #[derive(Debug)]
    struct Signed;
    impl PowermoveAccount for Signed {
        fn session(&self) -> Option<Session> {
            Some(Session {
                origin: ORIGIN.into(),
                token: TOKEN.into(),
            })
        }
    }
    /// A saved custom endpoint (the Compatible connection), which Aero
    /// never reaches.
    #[derive(Debug)]
    struct Custom(String);
    impl compatible::ChatHost for Custom {
        fn saved(&self) -> Option<compatible::Saved> {
            Some(compatible::Saved {
                base_url: self.0.clone(),
                model: "gpt-5.5".into(),
                vision: false,
                models: vec![],
            })
        }
        fn key(&self, _: &str) -> Option<String> {
            Some("custom-fake-key".into())
        }
        fn stream(
            &self,
            _: &str,
            _: Option<&str>,
            _: Vec<u8>,
            _: &AtomicBool,
            _: &mut dyn FnMut(&[u8]) -> Result<(), String>,
        ) -> Result<u16, String> {
            Err("unused".into())
        }
    }

    struct Routes {
        fixture: Fixture,
        env: Environment,
        wire: Arc<Wire>,
        emulate: Emulate,
    }
    fn routes(rules: Value) -> Option<Routes> {
        let emulate = emulate(rules)?;
        let fixture = Fixture::new();
        let wire = Arc::new(Wire {
            base: emulate.base.clone(),
            sent: Mutex::default(),
        });
        let env = Environment {
            profile: fixture.profile.path().join("app"),
            keychain_prefix: "pm-effort-routes".into(),
            secrets: Some(Arc::new(MemorySecrets::default())),
            net: Some(wire.clone()),
            powermove: Some(Arc::new(Signed)),
            compatible: Some(Arc::new(Custom(format!("{}/custom/v1", emulate.base)))),
            ..Environment::default()
        };
        Some(Routes {
            fixture,
            env,
            wire,
            emulate,
        })
    }
    impl Routes {
        fn secret(&self, service: &str, account: &str, value: &[u8]) {
            self.env
                .secrets
                .as_ref()
                .unwrap()
                .write(service, account, value)
                .unwrap();
        }
        /// One turn on the picker's `id` at `effort` in `env`; the model
        /// requests it sent.
        fn turn_in(&self, env: &Environment, id: &str, effort: &str) -> Vec<Sent> {
            let before = self.wire.sent.lock().unwrap().len();
            let live = pm_agents::inference::live(env, id, effort, None).unwrap();
            let run = format!("{}-{effort}", id.replace(['/', '.'], "-"));
            let scope = self.fixture.profile.path().join("aero/sessions").join(&run);
            let (turn, _notes) = self.fixture.start_choice(
                &run,
                scope,
                "Say hello.",
                (Some(id), Some(effort)),
                Model::live(live),
                |tools| Box::new(tools),
            );
            let result = complete(&turn);
            let sent = self.wire.sent.lock().unwrap()[before..].to_vec();
            assert!(
                matches!(result, RunResult::Success { .. }),
                "{id} at {effort}: {result:?}; sent {sent:#?}"
            );
            sent
        }
        fn turn(&self, id: &str, effort: &str) -> Vec<Sent> {
            let sent = self.turn_in(&self.env, id, effort);
            assert!(!sent.is_empty(), "{id} at {effort} sent nothing");
            sent
        }
    }

    fn hello() -> Value {
        json!([{"id":"hello","reply":[{"type":"reasoning","text":"Considering the request."},
            {"type":"text","text":"Hello from emulate."}]}])
    }

    /// Each picker level goes to Powermove inference as `reasoning_effort`,
    /// on the Powermove session; no level sends none.
    #[test]
    fn the_aero_route_sends_each_picker_level_as_reasoning_effort_on_the_powermove_session() {
        let Some(r) = routes(hello()) else { return };
        for level in ["low", "medium", "high", "xhigh", "max", ""] {
            for request in r.turn("pm/openai/gpt-6-sol", level) {
                assert_eq!(request.url, format!("{ORIGIN}/v2/aero/chat/completions"));
                assert_eq!(request.body["model"], "openai/gpt-6-sol");
                if level.is_empty() {
                    assert!(request.body.get("reasoning_effort").is_none());
                } else {
                    assert_eq!(request.body["reasoning_effort"], level, "{level}");
                }
                assert_eq!(
                    request.header("authorization"),
                    Some(format!("Bearer {TOKEN}").as_str())
                );
                assert!(request.header("x-powermove-client").is_some());
            }
        }
    }

    /// With an Anthropic key, a ChatGPT
    /// sign-in's old model ids and a saved custom endpoint, every Aero
    /// request still goes to Powermove inference on the Powermove session:
    /// no key or other origin is ever reached.
    #[test]
    fn no_openai_key_anthropic_key_or_custom_connection_reaches_aero() {
        let Some(r) = routes(hello()) else { return };
        r.secret(
            &keys::anthropic_service(&r.env),
            "api-key",
            b"sk-ant-fake-abcdef12",
        );
        // Ids saved on the old routes never run on Aero at all.
        for saved in [
            "openai/gpt-6-sol",
            "anthropic/claude-opus-5-5",
            "custom/gpt-5.5",
            "chatgpt/gpt-6-sol",
        ] {
            assert_eq!(
                pm_agents::inference::live(&r.env, saved, "high", None)
                    .err()
                    .as_deref(),
                Some(pm_agents::inference::CHOOSE),
                "{saved}"
            );
        }
        for id in ["pm/openai/gpt-6-sol", "pm/anthropic/claude-opus-5-5"] {
            for request in r.turn(id, "high") {
                assert_eq!(
                    request.url,
                    format!("{ORIGIN}/v2/aero/chat/completions"),
                    "{id}"
                );
                assert_eq!(
                    request.header("authorization"),
                    Some(format!("Bearer {TOKEN}").as_str()),
                    "{id}"
                );
                assert!(request.header("x-api-key").is_none(), "{id}");
                assert!(request.header("chatgpt-account-id").is_none(), "{id}");
                for (_, value) in &request.headers {
                    assert!(!value.contains("sk-"), "{id}: a key reached Aero");
                }
            }
        }
        // Signed out of Powermove: Aero has no way in, whatever keys exist.
        let signed_out = Environment {
            powermove: None,
            ..r.env.clone()
        };
        assert_eq!(
            pm_agents::inference::live(&signed_out, "pm/openai/gpt-6-sol", "high", None)
                .err()
                .as_deref(),
            Some(pm_agents::inference::SIGN_IN)
        );
    }

    /// A development build with the switch on reaches the test endpoint
    /// (emulate) directly, and nothing else.
    #[test]
    fn the_test_endpoint_reaches_emulate_with_the_development_switch_on() {
        let Some(r) = routes(hello()) else { return };
        let mut env = r.env.clone();
        env.vars.insert(
            pm_agents::inference::TEST_ENDPOINT.into(),
            r.emulate.base.clone(),
        );
        // Switch off: the endpoint is not read.
        assert!(!r.turn_in(&env, "pm/openai/gpt-6-sol", "low").is_empty());
        env.aero = Some(aero::Launcher(Arc::new(|_, _, _| Err("unused".into()))));
        assert!(
            r.turn_in(&env, "pm/openai/gpt-6-sol", "low").is_empty(),
            "the turn went to the test endpoint, not the network"
        );
    }

    /// Claude Code on an Anthropic key: the key's model list offers each
    /// Claude model the levels it takes, and none for one the table doesn't
    /// know.
    #[test]
    fn the_anthropic_key_lists_claude_code_models_with_each_models_levels() {
        let Some(r) = routes(hello()) else { return };
        let models = keys::anthropic_models(&*r.wire, "sk-ant-fake-abcdef12").unwrap();
        let levels = |id: &str| {
            let model = models.iter().find(|m| m.id == id).unwrap();
            (model.efforts.join(" "), model.default_effort.clone())
        };
        let high = Some("high".to_owned());
        assert_eq!(
            levels("claude-opus-5-5"),
            ("low medium high xhigh max".into(), high.clone())
        );
        assert_eq!(
            levels("claude-opus-4-6"),
            ("low medium high max".into(), high.clone())
        );
        assert_eq!(
            levels("claude-haiku-4-5-20251001"),
            ("low medium high".into(), high)
        );
        assert_eq!(levels("claude-3-7-sonnet-20250219"), (String::new(), None));
    }
}

/// Every model call carries the system prompt, the tools and the thread so
/// far: Aero's own instructions and session context, never the CLI
/// providers' launch brief or the whole layer catalogue, and a summary that
/// is a paged index, not every layer's properties (w119: a first call was
/// ~100 KB on an 80-layer project, its follow-up ~143 KB).
#[test]
fn a_turn_on_a_working_project_sends_a_lean_request() {
    use pm_agents::edge::{Chunk, Net, NetRequest};
    use std::sync::atomic::AtomicBool;
    #[derive(Debug, Default)]
    struct Wire(Mutex<Vec<Vec<u8>>>);
    impl Net for Wire {
        fn stream(
            &self,
            request: &NetRequest<'_>,
            _: &AtomicBool,
            on: &mut dyn FnMut(Chunk<'_>) -> Result<(), String>,
        ) -> Result<(), String> {
            let mut sent = self.0.lock().unwrap();
            sent.push(request.body.to_vec());
            on(Chunk::Status(200))?;
            let delta = if sent.len() == 1 {
                json!({"role":"assistant","tool_calls":[{"index":0,"id":"call_1","type":"function",
                    "function":{"name":"script","arguments":"{\"op\":\"run\",\"args\":{\"script\":\"return (await pm.layers.list()).map((l) => l.name);\"}}"}}]})
            } else {
                json!({"role":"assistant","content":"Hello."})
            };
            let chunk = json!({"id":"c","object":"chat.completion.chunk","created":0,"model":"m",
                "choices":[{"index":0,"delta":delta,"finish_reason":if sent.len() == 1 {"tool_calls"} else {"stop"}}]});
            on(Chunk::Data(
                format!("data: {chunk}\n\ndata: [DONE]\n\n").as_bytes(),
            ))
        }
    }
    let mut fixture = Fixture::new();
    {
        let mut seed = McpSession::new(fixture.host.clone());
        seed.dispatch("start_session", &json!({"prompt":"Seed"}))
            .unwrap();
        let commands: Vec<Value> = (0..80)
            .map(|i| {
                json!({"type":"add_layer","id":format!("l{i}"),"name":format!("Title card {i}"),
                "layerType":"solid","from":i as f64 * 0.05,"duration":2})
            })
            .collect();
        seed.dispatch("apply_commands", &json!({"commands":commands}))
            .unwrap();
        seed.finish(true).unwrap();
    }
    fixture.revision = fixture
        .host
        .lock()
        .unwrap()
        .revision(&fixture.project)
        .unwrap();
    let wire = Arc::new(Wire::default());
    let configured = json!({"custom":{"protocol":"openai-chat-completions",
        "base_url":"http://127.0.0.1:9/v1","auth":{"type":"none"},"tool_choice_mode":"omit",
        "model_metadata":{"m":{"supports_tool_use":true,"supports_vision":true}}}});
    let live = aero::Live {
        provider: "custom".into(),
        team: None,
        configured: configured.to_string(),
        model: "m".into(),
        net: wire.clone(),
        current: Arc::new(|| true),
        credentials: Arc::new(|_| Ok(("http://127.0.0.1:9".into(), vec![]))),
    };
    let scope = fixture.profile.path().join("aero/sessions/lean");
    let (turn, _notes) = fixture.start_prompt("lean", scope, "hello", Model::live(live), |tools| {
        Box::new(tools)
    });
    assert_eq!(
        complete(&turn),
        RunResult::success("Hello.".into(), Access::Project)
    );
    let sent = wire.0.lock().unwrap();
    assert_eq!(sent.len(), 2);
    let (first, second) = (sent[0].len(), sent[1].len());
    // Still ~5x leaner than the legacy ~100 KB / ~143 KB requests, even with
    // all 12 coding-agent tools (shell, files, search, web, questions, agent, skill, mcp).
    // 20,134 bytes measured 2026-12-02 (w216): main was 19,975; the shared
    // instructions' one UI line (pm.ui and the present rule every run must
    // know) and the customize-editor skill in the index add 159.
    // 20,503 on 12-03 (w255): main after w254's skills was 20,494, and the
    // owner's rule that exports happen only when asked adds 9.
    // 23,390 on 12-16 (PMV-7): main at bb21eca2f was already 22,376, past
    // this cap; the shared instructions' project memory line (what PROJECT
    // MEMORY is, what to keep with pm.project.remember, fixing a stale note
    // by id) and pm.watch line add 1,014.
    assert!(first < 23_500, "first call {first} bytes");
    assert!(second < 30_000, "follow-up {second} bytes");
    let body: Value = serde_json::from_slice(&sent[1]).unwrap();
    // The cached prefix: Aero's system prompt first, then the tools, the same on both calls.
    let prefix = |body: &[u8]| {
        let v: Value = serde_json::from_slice(body).unwrap();
        (v["messages"][0].clone(), v["tools"].clone())
    };
    assert_eq!(prefix(&sent[0]), prefix(&sent[1]));
    assert_eq!(body["messages"][0]["role"], "system");
    let text = body.to_string();
    for brief in [
        "TASK FOCUS",
        "LIVE COMPOSITION",
        "EDITABLE SOURCE CATALOG",
        "\"keyframes\"",
    ] {
        assert!(!text.contains(brief), "{brief} reached the model");
    }
    // The script read the layer names it needed to find targets.
    assert!(text.contains("Title card 79"), "{text}");
}

/// One experience for every agent (owner, 2026-12-01): an agent connected from
/// outside, Claude Code and Codex in the app, and Aero get the same
/// instructions, tool list and `pm` types from one source.
#[test]
fn every_agent_gets_the_same_instructions_tools_and_types() {
    let fixture = Fixture::new();
    let project = fixture.project.clone();
    {
        let mut host = fixture.host.lock().unwrap();
        host.agent_grants = Some(Arc::new(|token| {
            (token == "synthetic-grant").then(|| ("synthetic-run".into(), "project".into()))
        }));
        host.agent_projects = Some(Arc::new(move |token| {
            (token == "synthetic-grant").then(|| project.clone())
        }));
    }
    let shared = pm_agents::AGENT_INSTRUCTIONS;
    for guidance in [
        "Default to Agent Groups whenever the user asks you to create something new on a timeline",
        "including a single-layer element",
        "nested in one group when they play as one sequence",
        "pm.layers.agentGroup(",
        "reuse its group",
    ] {
        assert!(
            shared.contains(guidance),
            "Missing creation guidance: {guidance}"
        );
    }
    // MCP: an external client and an in-app run (its grant token).
    let mut served = vec![];
    for in_app in [false, true] {
        let mut session = McpSession::new(fixture.host.clone());
        if in_app {
            session.set_agent_run("synthetic-grant");
        }
        let mut rpc = pm_mcp::transport::Rpc::new(session);
        let mut id = 0;
        let mut send = |method: &str, params: Value| {
            id += 1;
            let reply = rpc
                .handle(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))
                .unwrap();
            assert!(reply.get("error").is_none(), "{reply}");
            reply["result"].clone()
        };
        let init = send("initialize", json!({"protocolVersion":"2025-06-18"}));
        // An in-app run has them in its launch prompt already.
        if in_app {
            assert!(init.get("instructions").is_none(), "{init}");
        } else {
            assert_eq!(init["instructions"], shared, "initialize");
        }
        let tools = send("tools/list", json!({}))["tools"].clone();
        let mut call = |name: &str, args: Value| {
            let result = send("tools/call", json!({"name":name,"arguments":args}));
            assert_eq!(result["isError"], false, "{result}");
            serde_json::from_str::<Value>(result["content"][0]["text"].as_str().unwrap()).unwrap()
        };
        let started = call("start_session", json!({"prompt":"Synthetic"}));
        // An in-app run already has them in its system prompt.
        if in_app {
            assert!(started.get("instructions").is_none(), "{started}");
        } else {
            assert_eq!(started["instructions"], shared, "start_session");
        }
        let types = call(pm_mcp::script::TOOL, json!({"types":["overview"]}));
        call("finish_session", json!({"commit":false}));
        served.push((tools, types));
    }
    assert_eq!(
        served[0], served[1],
        "external and in-app MCP clients differ"
    );
    let (tools, types) = &served[0];
    let names: Vec<&str> = tools
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(names[0], pm_mcp::script::TOOL);
    // In-app Claude Code and Codex: the same instructions open every launch
    // prompt, and every listed tool is allowed to them.
    let environment = pm_agents::launch::Environment::current(
        fixture.profile.path().to_path_buf(),
        pm_mcp::catalog::names(),
        pm_mcp::catalog::composition_names(),
    );
    for name in &names {
        assert!(
            environment.tools.iter().any(|t| t == name),
            "{name} is not allowed in-app"
        );
    }
    assert!(
        environment
            .composition_tools
            .iter()
            .any(|t| t == pm_mcp::script::TOOL)
    );
    for access in [Access::Editor, Access::Project] {
        let request = Request {
            run: "synthetic".into(),
            prompt: "Synthetic".into(),
            provider: Provider::Claude,
            model: None,
            effort: None,
            access,
            approval: Default::default(),
            computer_consent: false,
            workspace: fixture.profile.path().to_path_buf(),
            images: vec![],
            role: None,
            files: vec![],
            project: Some(fixture.project.clone()),
        };
        for (provider, prompt) in pm_agents::launch::system_prompts(&environment, &request).unwrap()
        {
            assert!(
                prompt.starts_with(shared),
                "{provider} ({access:?}) does not open with the shared instructions"
            );
        }
    }
    // Aero: the same instructions word for word, then its marked addendum,
    // and the same types through its script tool.
    for skip_topics in [false, true] {
        let aero = aero::instructions(skip_topics);
        let (common, addendum) = aero
            .split_once("\nAERO ONLY (where Aero differs from every other agent):\n")
            .unwrap();
        assert_eq!(common, shared);
        assert!(addendum.len() < shared.len(), "the addendum is small");
    }
    let mut aero_tools = fixture.tools(Access::Project);
    let aero_types = aero_tools
        .call(
            "script",
            &json!({"op":"types","args":{"types":["overview"]}}).to_string(),
            &mut |_| true,
        )
        .unwrap();
    assert_eq!(&aero_types, types, "Aero's types differ from MCP's");
    // Aero has full coding-agent parity with Claude Code & Codex in Project/Computer
    // while keeping Powermove's tools alongside them.
    for access in [Access::Project, Access::Computer] {
        let aero_list = aero::tool_names(access);
        for required in [
            "shell",
            "read_file",
            "write_file",
            "edit_file",
            "glob_files",
            "grep_files",
            "web_fetch",
            "web_search",
            "ask_user_question",
            "agent",
            "skill",
            "mcp",
            "script",
            "look",
            "export",
        ] {
            assert!(
                aero_list.contains(&required),
                "Aero ({access:?}) missing required capability {required}: {aero_list:?}"
            );
        }
    }
}

/// Editing skills come from one library: `pm.skills` in scripts (an external
/// MCP client, an in-app run's MCP, Aero's script tool) and Aero's own
/// `skill` tool read the same guides, and the person's copy in their profile
/// wins over the shipped one.
#[test]
fn every_agent_sees_the_same_skills_and_the_persons_copy_wins() {
    use pm_agents::edge::{Chunk, Net, NetRequest};
    use std::sync::atomic::AtomicBool;
    let fixture = Fixture::new();
    let project = fixture.project.clone();
    {
        let mut host = fixture.host.lock().unwrap();
        host.agent_grants = Some(Arc::new(|token| {
            (token == "synthetic-grant").then(|| ("synthetic-run".into(), "project".into()))
        }));
        host.agent_projects = Some(Arc::new(move |token| {
            (token == "synthetic-grant").then(|| project.clone())
        }));
    }
    let profile = fixture.profile.path().join("person");
    let write = |name: &str, text: &str| {
        let dir = profile.join(pm_agents::skills::FOLDER).join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("SKILL.md"), text).unwrap();
    };
    write(
        "dialogue-pass",
        "---\nname: dialogue-pass\ndescription: My pass: cut tight but keep every laugh.\n---\nKeep every laugh, even a long one.\n",
    );
    write(
        "house-style",
        "---\nname: house-style\ndescription: Our channel's captions and grade.\n---\nYellow captions.\n",
    );
    pm_agents::skills::install(&profile);
    let script = json!({"script":"return { list: pm.skills.list().map((s) => `${s.name}:${s.source}`), pass: pm.skills.read('dialogue-pass') };"});
    let mut seen = vec![];
    for in_app in [false, true] {
        let mut session = McpSession::new(fixture.host.clone());
        if in_app {
            session.set_agent_run("synthetic-grant");
        }
        let mut rpc = pm_mcp::transport::Rpc::new(session);
        let init = rpc
            .handle(json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}))
            .unwrap();
        // An in-app run has them from its launch; an outside client gets them here.
        let told = init["result"]["instructions"].as_str().unwrap_or_default();
        assert_eq!(told.contains("pm.skills.read"), !in_app, "{told}");
        let mut id = 0;
        let mut call = |name: &str, args: Value| {
            id += 1;
            let reply = rpc
                .handle(json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":name,"arguments":args}}))
                .unwrap();
            assert_eq!(reply["result"]["isError"], false, "{reply}");
            serde_json::from_str::<Value>(reply["result"]["content"][0]["text"].as_str().unwrap())
                .unwrap()
        };
        call("start_session", json!({"prompt":"Skills"}));
        seen.push(call(pm_mcp::script::TOOL, script.clone())["value"].clone());
        call("finish_session", json!({"commit":false}));
    }
    let mut aero_tools = fixture.tools(Access::Project);
    let aero = aero_tools
        .call("script", &json!({"op":"run","args":script}).to_string(), &mut |_| true)
        .unwrap();
    seen.push(aero["value"].clone());
    let expected = &seen[0];
    assert!(seen.iter().all(|s| s == expected), "{seen:#?}");
    let list: Vec<&str> = expected["list"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert_eq!(list.len(), pm_agents::skills::stock_names().count() + 1, "{list:?}");
    assert_eq!(list[0], "dialogue-pass:edited");
    assert!(list.contains(&"punch-in:stock"));
    assert_eq!(*list.last().unwrap(), "house-style:added");
    assert!(expected["pass"].as_str().unwrap().contains("Keep every laugh"));
    // Aero's own skill tool reads the same guide (a fake model calls it).
    #[derive(Debug, Default)]
    struct Wire(Mutex<Vec<Vec<u8>>>);
    impl Net for Wire {
        fn stream(
            &self,
            request: &NetRequest<'_>,
            _: &AtomicBool,
            on: &mut dyn FnMut(Chunk<'_>) -> Result<(), String>,
        ) -> Result<(), String> {
            let mut sent = self.0.lock().unwrap();
            sent.push(request.body.to_vec());
            on(Chunk::Status(200))?;
            let delta = if sent.len() == 1 {
                json!({"role":"assistant","tool_calls":[{"index":0,"id":"call_1","type":"function",
                    "function":{"name":"skill","arguments":"{\"action\":\"read\",\"name\":\"dialogue-pass\"}"}}]})
            } else {
                json!({"role":"assistant","content":"Read it."})
            };
            let chunk = json!({"id":"c","object":"chat.completion.chunk","created":0,"model":"m",
                "choices":[{"index":0,"delta":delta,"finish_reason":if sent.len() == 1 {"tool_calls"} else {"stop"}}]});
            on(Chunk::Data(format!("data: {chunk}\n\ndata: [DONE]\n\n").as_bytes()))
        }
    }
    let wire = Arc::new(Wire::default());
    let configured = json!({"custom":{"protocol":"openai-chat-completions",
        "base_url":"http://127.0.0.1:9/v1","auth":{"type":"none"},"tool_choice_mode":"omit",
        "model_metadata":{"m":{"supports_tool_use":true,"supports_vision":true}}}});
    let live = aero::Live {
        provider: "custom".into(),
        team: None,
        configured: configured.to_string(),
        model: "m".into(),
        net: wire.clone(),
        current: Arc::new(|| true),
        credentials: Arc::new(|_| Ok(("http://127.0.0.1:9".into(), vec![]))),
    };
    let scope = fixture.profile.path().join("aero/sessions/skills");
    let (turn, _notes) = fixture.start_prompt("skills", scope, "use dialogue-pass", Model::live(live), |tools| {
        Box::new(tools)
    });
    assert_eq!(
        complete(&turn),
        RunResult::success("Read it.".into(), Access::Project)
    );
    let sent = wire.0.lock().unwrap();
    let followup = String::from_utf8_lossy(&sent[1]);
    assert!(followup.contains("Keep every laugh, even a long one."), "{followup}");
    // Every agent's shared instructions carry the one-line index.
    for name in pm_agents::skills::stock_names() {
        assert!(pm_agents::AGENT_INSTRUCTIONS.contains(name), "{name}");
    }
}

/// A whole-window interface is written in one script and published by it: at
/// 64 KB a full editor's was refused, and the agent wrote it a second time.
#[test]
fn one_script_writes_a_whole_interface() {
    let f = Fixture::new().with_extensions();
    let mut session = McpSession::new(f.host.clone());
    let started = session.call(
        "start_session",
        json!({"prompt":"Synthetic test","includeExtensionStaging":true}),
    );
    assert_eq!(started["isError"], false, "{started}");
    let part: String = (0..1500).map(|n| format!("export const part{n} = (x: number) => ({{ value: x + {n} }});\n")).collect();
    let script = format!(
        r#"await pm.extensions.write({{
            "mine/manifest.json": {{ id: "mine", name: "Mine", version: "1.0.0", apiVersion: 4, entry: "index.ts", author: "agent" }},
            "mine/one.ts": String.raw`{part}`,
            "mine/two.ts": String.raw`{part}`,
            "mine/index.ts": `import {{ part1 }} from "./one"; import {{ part2 }} from "./two"; export function activate() {{ return [part1(1), part2(2)]; }}`,
        }}); return await pm.extensions.publish();"#
    );
    assert!(script.len() > 150 * 1024, "{}", script.len());
    let reply = session.call("run_script", json!({"script": script}));
    let done: Value = serde_json::from_str(reply["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(done["value"]["published"], json!(["mine created"]), "{done}");
}

/// What a script changes in an extension that already runs shows when the
/// script ends; a new one waits to be published, and a broken edit leaves the
/// running version alone.
#[test]
fn a_script_updates_the_extensions_that_already_run() {
    let f = Fixture::new().with_extensions();
    let mut session = McpSession::new(f.host.clone());
    let started = session.call(
        "start_session",
        json!({"prompt":"Synthetic test","includeExtensionStaging":true}),
    );
    assert_eq!(started["isError"], false, "{started}");
    let mut run = |script: &str| -> Value {
        let reply = session.call("run_script", json!({"script": script}));
        serde_json::from_str(reply["content"][0]["text"].as_str().unwrap()).unwrap()
    };
    let written = run(
        r#"await pm.extensions.write({
            "mine/manifest.json": { id: "mine", name: "Mine", version: "1.0.0", apiVersion: 4, entry: "index.ts", author: "agent" },
            "mine/index.ts": "export function activate() { return 1; }",
        });"#,
    );
    assert_eq!(written["ok"], true, "{written}");
    assert!(written["live"].is_null(), "nothing runs yet: {written}");
    let published = run("return await pm.extensions.publish();");
    assert_eq!(published["value"]["published"], json!(["mine created"]), "{published}");
    assert!(published["live"].is_null(), "{published}");
    let edited = run(r#"await pm.extensions.edit("mine/index.ts", { find: "return 1", replace: "return 2" });"#);
    assert_eq!(edited["live"]["updated"], json!(["mine"]), "{edited}");
    let again = run("return await pm.extensions.publish();");
    assert_eq!(again["value"]["published"], json!([]), "it is live already: {again}");
    let broken = run(r#"await pm.extensions.write({ "mine/manifest.json": "{" });"#);
    assert!(broken["live"]["error"].is_string() || broken["ok"] == false, "{broken}");
    let read = run(r#"return await pm.extensions.read("mine/index.ts");"#);
    assert!(read["live"].is_null(), "{read}");
    assert!(read["value"].as_str().unwrap().contains("return 2"), "{read}");
}
/// `pm.extensions.write` reaches the session's own extension stage and nothing
/// outside it.
#[test]
fn extension_files_stay_in_the_stage() {
    let f = Fixture::new().with_extensions();
    let mut session = McpSession::new(f.host.clone());
    let started = session.call(
        "start_session",
        json!({"prompt":"Synthetic test","includeExtensionStaging":true}),
    );
    assert_eq!(started["isError"], false, "{started}");
    let mut run = |script: &str| -> Value {
        let reply = session.call("run_script", json!({"script": script}));
        serde_json::from_str(reply["content"][0]["text"].as_str().unwrap()).unwrap()
    };
    let kept = run(
        "await pm.extensions.write({ 'mine/index.ts': 'export function activate() {}' }); return await pm.extensions.read('mine/index.ts');",
    );
    assert_eq!(kept["value"], "export function activate() {}", "{kept}");
    for path in ["../out.ts", "mine/../../out.ts", "/tmp/pm-out.ts"] {
        let refused = run(&format!("await pm.extensions.write({{ '{path}': 'x' }});"));
        assert_eq!(refused["ok"], false, "{path}: {refused}");
    }
    let read = run("return await pm.extensions.read('../../../../etc/hosts');");
    assert_eq!(read["ok"], false, "{read}");
}
