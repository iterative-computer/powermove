//! A provider run's tool server carries its run's grant token (`--agent-run`):
//! orchestration calls reach the app's surfaces as that run, over the real
//! loopback bridge; a token the host didn't issue acts as no run.
use pm_mcp::{Automation, McpSession, automation::SurfaceHook, transport::LoopbackServer};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    process::{Command, Stdio},
    sync::{Arc, Mutex},
};
fn scratch() -> std::path::PathBuf {
    let root = std::env::temp_dir().join(pm_kernel::new_id("mcp-agent-run"));
    std::fs::create_dir_all(&root).unwrap();
    root.canonicalize().unwrap()
}
/// What the app's resolver answers: one issued token, for a planning run.
fn grants() -> pm_mcp::automation::AgentGrants {
    Arc::new(|token: &str| (token == "token-7").then(|| ("run-7".to_owned(), "editor".to_owned())))
}
#[derive(Default)]
struct Recorded(Mutex<Vec<(String, Value)>>);
impl SurfaceHook for Recorded {
    fn call(&self, tool: &str, _: Option<&str>, args: &Value) -> pm_mcp::Result<Value> {
        self.0.lock().unwrap().push((tool.into(), args.clone()));
        Ok(json!({"taskId":"t1","status":"running"}))
    }
}
#[test]
fn orchestration_calls_carry_the_launching_run() {
    let profile = scratch();
    let mut host = Automation::new(profile.clone(), profile.join("exports")).unwrap();
    host.create_project(&json!({"name":"Synthetic orchestration"}))
        .unwrap();
    let recorded = Arc::new(Recorded::default());
    host.surfaces = Some(recorded.clone());
    host.agent_grants = Some(grants());
    let host = Arc::new(Mutex::new(host));
    let mut server = LoopbackServer::start_with(&profile, {
        let host = host.clone();
        move || McpSession::new(host.clone())
    })
    .unwrap();
    let mut process = Command::new(env!("CARGO_BIN_EXE_powermove-mcp"))
        .args(["--powermove-mcp", "--profile"])
        .arg(&profile)
        .args(["--agent-run", "token-7"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = process.stdin.take().unwrap();
    let mut output = BufReader::new(process.stdout.take().unwrap());
    let mut call = |id: u64, name: &str, arguments: Value| -> Value {
        let request = json!({"jsonrpc":"2.0","id":id,"method":if name.is_empty() { "initialize" } else { "tools/call" },
            "params":{"name":name,"arguments":arguments,"protocolVersion":"2025-11-25","capabilities":{},
            "clientInfo":{"name":"test","version":"1"}}});
        writeln!(input, "{request}").unwrap();
        input.flush().unwrap();
        let mut line = String::new();
        assert!(output.read_line(&mut line).unwrap() > 0);
        serde_json::from_str(&line).unwrap()
    };
    call(1, "", json!({}));
    // The run has planning access: its session can't take more.
    let wider = call(
        2,
        "start_session",
        json!({"prompt":"Synthetic","access":"project"}),
    );
    assert_eq!(wider["result"]["isError"], true, "{wider}");
    let started = call(2, "start_session", json!({"prompt":"Synthetic"}));
    assert_eq!(started["result"]["isError"], false, "{started}");
    assert!(
        started["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("\"access\":\"editor\""),
        "{started}"
    );
    let delegated = call(3, "delegate_task", json!({"task":"Child brief"}));
    assert_eq!(delegated["result"]["isError"], false, "{delegated}");
    // Schema validation precedes the window: an unknown key never reaches it.
    let invalid = call(4, "task_status", json!({"taskId":"t1","extra":1}));
    assert_eq!(invalid["result"]["isError"], true, "{invalid}");
    drop(input);
    assert!(process.wait().unwrap().success());
    server.shutdown();
    let seen = recorded.0.lock().unwrap();
    let (tool, args) = seen
        .iter()
        .find(|(tool, _)| tool == "delegate_task")
        .expect("delegate_task reached the app");
    assert_eq!(tool, "delegate_task");
    assert_eq!(args["agentRunId"], "run-7", "{args}");
    assert_eq!(args["task"], "Child brief");
    assert!(!seen.iter().any(|(tool, _)| tool == "task_status"));
}
#[test]
fn a_session_without_its_runs_token_acts_as_no_run() {
    let profile = scratch();
    let mut host = Automation::new(profile.clone(), profile.join("exports")).unwrap();
    host.create_project(&json!({"name":"Synthetic orchestration"}))
        .unwrap();
    let recorded = Arc::new(Recorded::default());
    host.surfaces = Some(recorded.clone());
    host.agent_grants = Some(grants());
    let host = Arc::new(Mutex::new(host));
    let mut session = McpSession::new(host.clone());
    session
        .dispatch("start_session", &json!({"prompt":"x"}))
        .unwrap();
    let refused = session
        .dispatch("delegate_task", &json!({"task":"Child brief"}))
        .unwrap_err();
    assert!(
        refused.message.contains("belong to a Powermove agent run"),
        "{}",
        refused.message
    );
    // Claiming a run by its id (not its token) gets nothing.
    let mut forged = McpSession::new(host);
    forged.set_agent_run("run-7");
    assert_eq!(
        forged
            .dispatch("start_session", &json!({"prompt":"x"}))
            .unwrap_err()
            .message,
        "This agent run is no longer active."
    );
    assert!(recorded.0.lock().unwrap().is_empty());
}

#[test]
fn one_provider_socket_uses_distinct_grants_and_sessions_and_cannot_edit_between_runs() {
    use pm_agents::{
        Access, ApprovalMode, Event, Provider, RunResult,
        launch::{self, Environment, LaunchContext, Request, Resume},
    };
    use pm_mcp::transport::{Bridge, ToolConnection};
    use std::{
        fs,
        os::unix::fs::PermissionsExt,
        thread,
        time::{Duration, Instant},
    };
    let temp = tempfile::tempdir().unwrap();
    let profile = temp.path().canonicalize().unwrap();
    let mut host = Automation::new(profile.clone(), profile.join("exports")).unwrap();
    host.create_project(&json!({"name":"Synthetic turns"}))
        .unwrap();
    host.agent_grants = Some(Arc::new(|token| {
        launch::grants::resolve(token).map(|(run, _)| (run, "project".to_owned()))
    }));
    let recorded = Arc::new(Recorded::default());
    host.surfaces = Some(recorded.clone());
    let host = Arc::new(Mutex::new(host));
    let mut server = LoopbackServer::start(&profile, host).unwrap();
    let fake = profile.join("provider");
    fs::write(&fake, include_str!("../../agents/tests/fakes/warm.py")).unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o700)).unwrap();
    let env = Environment {
        profile: profile.clone(),
        vars: [("CODEX_BINARY".to_owned(), fake.display().to_string()), ("PM_AGENT_FAKE_SANDBOX".into(), "1".into())].into(),
        ..Environment::default()
    };
    let workspace = profile.join("workspace");
    let mut request = Request {
        run: "one".into(),
        provider: Provider::Chatgpt,
        prompt: "first".into(),
        access: Access::Project,
        approval: ApprovalMode::Supervised,
        computer_consent: false,
        workspace: workspace.clone(),
        model: None,
        effort: None,
        images: vec![],
        role: None,
        files: vec![],
        project: None,
    };
    launch::prewarm(
        &env,
        request.clone(),
        None,
        pm_agents::transport::warm::reserve(&request.workspace).unwrap(),
    )
    .unwrap();
    let key = fs::read_to_string(workspace.join("key")).unwrap();
    assert_eq!(launch::grants::resolve(&key), None);
    let mut bridge = Bridge::open(&profile, Some(key.clone())).unwrap();
    let mut impostor = Bridge::open(&profile, Some(key)).unwrap();
    let begin = |socket: &mut Bridge| socket.invoke("start_session", json!({"prompt":"task"}));
    assert!(begin(&mut bridge).is_err());
    for id in ["one", "two"] {
        request.run = id.into();
        fs::write(workspace.join("hold"), "").unwrap();
        let handle = launch::launch_prepared(
            &env,
            request.clone(),
            (id == "two").then(|| Resume {
                session: "fixture-thread".into(),
                prompt: "follow".into(),
                sign_in: String::new(),
            }),
            LaunchContext {
                keep_process: true,
                ..Default::default()
            },
        )
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(8);
        let wait = || {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(5));
        };
        while !matches!(handle.try_event(), Ok(Event::Session { .. })) {
            wait();
        }
        assert_eq!(begin(&mut impostor).unwrap()["isError"], true);
        assert_eq!(begin(&mut bridge).unwrap()["isError"], false);
        let delegated = bridge
            .invoke("delegate_task", json!({"task":"Child brief"}))
            .unwrap();
        assert_eq!(delegated["isError"], false, "{delegated}");
        assert_eq!(
            recorded.0.lock().unwrap().last().unwrap().1["agentRunId"],
            id
        );
        fs::remove_file(workspace.join("hold")).unwrap();
        loop {
            match handle.try_event() {
                Ok(Event::Completed { result, .. }) => {
                    assert!(matches!(result, RunResult::Success { .. }))
                }
                Ok(Event::Stopped(_)) => break,
                _ => wait(),
            }
        }
        assert!(begin(&mut bridge).is_err());
        drop(handle);
        assert!(!launch::grants::run_live(id));
    }
    pm_agents::transport::warm::forget(&workspace);
    server.shutdown();
}
