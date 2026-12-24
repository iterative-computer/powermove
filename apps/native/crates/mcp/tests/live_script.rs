//! Scripts that run while the model still writes them, against the app's
//! own kernel: what the person sees meanwhile, what the real call returns,
//! and that a run nothing adopts leaves no trace.
use pm_kernel::{Call, Caller, Origin, Reply, Request};
use pm_mcp::{Automation, McpSession, live::Slot};
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

struct Fixture {
    root: std::path::PathBuf,
    host: Arc<Mutex<Automation>>,
    id: String,
    actor: Option<pm_kernel::KernelActor>,
    session: Arc<Mutex<McpSession>>,
    slot: Slot,
    /// The host calls the scripts made, in order.
    calls: Arc<Mutex<Vec<String>>>,
}
impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(pm_kernel::new_id("live-script"));
        std::fs::create_dir_all(&root).unwrap();
        let actor = pm_kernel::KernelActor::spawn(pm_kernel::KernelConfig {
            journal_root: Some(root.join("journals")),
            backup_root: Some(root.join("backups")),
            ..Default::default()
        });
        actor
            .handle()
            .shell(pm_kernel::session::ShellCall::AttachLibrary {
                profile: root.clone(),
                format: pm_kernel::persistence::DiskFormat::V1_2,
                electron_profile: None,
            })
            .wait()
            .unwrap()
            .unwrap();
        let app = pm_mcp::app_host::Host::new(actor.handle(), root.clone());
        let mut host = Automation::attached(app, root.join("exports"));
        let created = host.create_project(&json!({"name":"Synthetic"})).unwrap();
        host.agent_grants = Some(Arc::new(|_| Some(("live-run".into(), "project".into()))));
        let host = Arc::new(Mutex::new(host));
        let mut session = McpSession::new(host.clone());
        session.set_agent_run("live-grant");
        session
            .dispatch("start_session", &json!({"prompt":"Synthetic"}))
            .unwrap();
        let fixture = Self {
            root,
            host,
            id: created["projectId"].as_str().unwrap().to_owned(),
            actor: Some(actor),
            session: Arc::new(Mutex::new(session)),
            slot: Slot::default(),
            calls: Default::default(),
        };
        fixture.person("Mine", "add_layer");
        fixture
    }
    /// The person's own edit.
    fn person(&self, name: &str, kind: &str) {
        let command = match kind {
            "add_layer" => json!({"type":"add_layer","id":name,"name":name,"layerType":"solid"}),
            _ => json!({"type":"set_layer","target":name,"patch":{"name":"Renamed"}}),
        };
        let project = self.host.lock().unwrap().read_document(&self.id).unwrap();
        let edits = pm_mcp::commands::plan(&project, &[], &[command], 0.).unwrap();
        let call = Call::Transact {
            label: Some(name.into()),
            body: edits.commands.into(),
            expected_revision: None,
        };
        let kernel = self.actor.as_ref().unwrap().handle();
        let request = Request::new(Caller::native(), call);
        let ack = kernel.call_blocking(&self.id, request).unwrap();
        assert!(matches!(ack.reply, Reply::Applied { changed: true, .. }), "{:?}", ack.reply);
    }
    fn document(&self) -> String {
        let mut document = self.host.lock().unwrap().read_document(&self.id).unwrap();
        // It only ever goes up.
        document.as_object_mut().unwrap().remove("revision");
        document.to_string()
    }
    fn names(&self) -> Vec<String> {
        let document: Value = serde_json::from_str(&self.document()).unwrap();
        let layers = document["layers"].as_array().unwrap();
        layers.iter().map(|l| l["name"].as_str().unwrap().to_owned()).collect()
    }
    fn undo_label(&self) -> Option<String> {
        self.host.lock().unwrap().undo_label(&self.id).unwrap()
    }
    fn write(&self, call: &str, json: &str) {
        let (session, calls) = (self.session.clone(), self.calls.clone());
        self.slot.written(call, Some(json), move |script| {
            let mut session = session.lock().unwrap();
            session
                .call_live_script(script, |session, name, args| {
                    calls.lock().unwrap().push(name.to_owned());
                    session.script_call(name, args)
                })
                .map(Ok)
        });
    }
    /// Writes the start of a call, `source` of it in pieces.
    fn start(&self, source: &str) {
        let text = json!({ "script": source }).to_string();
        // Not the closing quote and brace: the call is still being written.
        for piece in text.as_bytes()[..text.len() - 2].chunks(11) {
            self.write("a", std::str::from_utf8(piece).unwrap());
        }
    }
    fn until(&self, done: impl Fn(&Self) -> bool) {
        let from = Instant::now();
        while !done(self) {
            assert!(from.elapsed() < Duration::from_secs(60), "{:?}", self.names());
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    /// The real call: whether it adopted the live run, and its result.
    fn call(&self, args: Value) -> (bool, Value) {
        if let Some(ran) = self.slot.adopt(&args, &mut None, &mut |_| false) {
            return (true, ran.unwrap());
        }
        self.slot.stop();
        let mut session = self.session.lock().unwrap();
        (false, session.call("run_script", args))
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.slot.stop();
        let _ = self.host.lock().unwrap().close_headless();
        if let Some(actor) = self.actor.take() {
            actor.shutdown();
        }
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
fn body(result: &Value) -> Value {
    serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
}

const START: &str = "const at = [0, 1];\nconst one = await pm.layers.add('solid', { name: 'One' });\nfor (const x of at) await pm.keyframes.set(one, 'opacity', [{ time: x, value: x * 100 }]);\n";
const REST: &str = "await pm.layers.set(one, { name: 'First' });\nawait pm.layers.add('solid', { name: 'Two' });\nreturn { at };";

#[test]
fn the_edit_is_there_before_the_call_and_ends_as_the_call_would() {
    let live = Fixture::new();
    live.start(START);
    live.until(|f| f.names().contains(&"One".to_owned()));
    let args = json!({"script":format!("{START}{REST}"),"label":"Two plates"});
    let (adopted, result) = live.call(args.clone());
    assert!(adopted);
    let plain = Fixture::new();
    let (adopted, expected) = plain.call(args);
    assert!(!adopted);
    let keys = |v: &Value| v.as_object().unwrap().keys().cloned().collect::<Vec<_>>();
    let (got, want) = (body(&result), body(&expected));
    assert_eq!(result["isError"], expected["isError"]);
    assert_eq!(keys(&got), keys(&want));
    for key in ["ok", "value", "calls", "changed", "undo"] {
        assert_eq!(got[key], want[key], "{key}");
    }
    assert_eq!(live.names(), plain.names());
    assert_eq!(live.undo_label().as_deref(), Some("Agent · Two plates"));
    // One Undo takes the whole script back.
    let before = Fixture::new();
    live.host.lock().unwrap().undo(&live.id, Origin::Interface, 1).unwrap();
    assert_eq!(live.names(), before.names());
}

/// Every way a live run ends without its call: the project is as it was,
/// byte for byte, before the call itself runs.
#[test]
fn a_run_nothing_adopts_leaves_the_project_as_it_was() {
    let whole = format!("{START}{REST}");
    let finals: [(&str, Value); 5] = [
        ("differs", json!({"script":whole.replace("'One'", "'Uno'")})),
        ("type error", json!({"script":format!("{START}pm.nothing.here();")})),
        ("keeps partial", json!({"script":whole,"keepPartial":true})),
        ("asks for types", json!({"types":["layers"]})),
        ("too long a limit", json!({"script":whole,"timeoutSeconds":100000})),
    ];
    for (why, args) in finals {
        let f = Fixture::new();
        let before = (f.document(), f.undo_label());
        f.start(START);
        f.until(|f| f.names().contains(&"One".to_owned()));
        assert!(f.slot.adopt(&args, &mut None, &mut |_| false).is_none(), "{why}");
        assert_eq!((f.document(), f.undo_label()), before, "{why}");
    }
    // Stopped, replaced by another call, or failed before its call came.
    type End = fn(&Fixture);
    let ends: [(&str, &str, End); 3] = [
        ("cancelled", START, |f| f.slot.written("a", None, |_| None)),
        ("another call", START, |f| f.write("b", "{")),
        ("throws", &format!("{START}JSON.parse('{{');\n"), |_| {}),
    ];
    for (why, source, end) in ends {
        let f = Fixture::new();
        let before = (f.document(), f.undo_label());
        let edits = |f: &Fixture| f.calls.lock().unwrap().iter().filter(|c| *c == "apply_commands").count();
        f.start(source);
        f.until(|f| edits(f) >= 3);
        end(&f);
        f.until(|f| f.document() == before.0);
        drop(f.session.lock().unwrap());
        assert_eq!((f.document(), f.undo_label()), before, "{why}");
        // The call runs as ever afterwards, with its own error.
        let (adopted, result) = f.call(json!({ "script": source }));
        assert_eq!((adopted, result["isError"] == true), (false, why == "throws"), "{why}: {result}");
    }
}

#[test]
fn the_persons_edits_meanwhile_stay() {
    for (adopt, others) in [(false, 1), (false, 2), (true, 1)] {
        let f = Fixture::new();
        f.start(START);
        f.until(|f| f.names().contains(&"One".to_owned()));
        f.person("Theirs", "add_layer");
        f.person("Mine", "rename");
        if others == 2 {
            // And the script goes on after them.
            let more = json!("await pm.layers.add('solid', { name: 'Later' });\n").to_string();
            f.write("a", &more[1..more.len() - 1]);
            f.until(|f| f.names().contains(&"Later".to_owned()));
        }
        if adopt {
            let (adopted, result) = f.call(json!({"script":format!("{START}{REST}")}));
            assert!(adopted, "{result}");
            for name in ["Theirs", "Renamed", "First", "Two"] {
                assert!(f.names().contains(&name.to_owned()), "{name}: {:?}", f.names());
            }
        } else {
            f.slot.stop();
            f.until(|f| f.names().len() == 2);
            let mut names = f.names();
            names.sort();
            assert_eq!(names, ["Renamed", "Theirs"]);
        }
    }
}

/// Slow reads, files and the interface wait for the real call.
#[test]
fn only_project_edits_and_reads_run_before_the_call() {
    let f = Fixture::new();
    let source = format!("{START}await pm.theme.setMode('dark');\nawait pm.layers.add('solid', {{ name: 'After' }});\n");
    f.start(&source);
    f.until(|f| f.names().contains(&"One".to_owned()));
    std::thread::sleep(Duration::from_millis(400));
    assert!(!f.calls.lock().unwrap().contains(&"script.control".to_owned()));
    assert!(!f.names().contains(&"After".to_owned()));
    let (adopted, _) = f.call(json!({ "script": source }));
    assert!(adopted);
    assert!(f.calls.lock().unwrap().contains(&"script.control".to_owned()));
}

/// Once adopted it is the call's own run: a failure is its failed result,
/// rolled back, and nothing runs twice.
#[test]
fn a_failure_after_the_call_arrived_is_the_calls_result() {
    let f = Fixture::new();
    let before = f.document();
    f.start(START);
    f.until(|f| f.names().contains(&"One".to_owned()));
    let (adopted, result) = f.call(json!({"script":format!("{START}throw new Error('no');"),"frames":[0]}));
    assert!(adopted);
    assert_eq!(result["isError"], true);
    let result = body(&result);
    assert_eq!((&result["rolledBack"], &result["error"]), (&json!(true), &json!("Line 4: Error: no")), "{result}");
    assert_eq!(f.document(), before);
}

/// A loosely typed value does not hold a script back; one its call refuses
/// is said with its type, and the whole script can be mended and sent again.
#[test]
fn a_loose_type_runs_live_and_a_failed_script_takes_a_fix() {
    let f = Fixture::new();
    let source = "const kinds = ['solid', 'null'];\nfor (const kind of kinds) { await pm.layers.add(kind, { name: kind }); }\n";
    f.start(source);
    f.until(|f| f.names().len() == 3);
    let (adopted, result) = f.call(json!({"script": source}));
    assert!(adopted && body(&result)["ok"] == true, "{result}");

    let source = "const more = ['solid', 'nothing'];\nfor (const kind of more) { await pm.layers.add(kind, { name: `more ${kind}` }); }\n";
    f.start(source);
    f.until(|f| f.names().len() == 4 || !f.calls.lock().unwrap().is_empty());
    let (_, result) = f.call(json!({"script": source}));
    let failed = body(&result);
    assert_eq!(failed["ok"], false, "{result}");
    assert!(failed["typeErrors"].as_str().unwrap().contains("did not type-check"), "{failed}");
    assert_eq!(f.names().len(), 3);
    let (_, result) = f.call(json!({"fix": [{"find": "'nothing'", "replace": "'text'"}]}));
    assert_eq!(body(&result)["ok"], true, "{result}");
    assert_eq!(f.names().len(), 5);
}

/// Aero's script runs the same way, heard from its run's own stream.
#[test]
fn aeros_script_runs_as_it_is_written_too() {
    use pm_agents::{Access, aero::Session, launch::grants};
    use pm_mcp::session::aero_tools::{LiveTools, Tools};
    let f = Fixture::new();
    let grant = grants::issue_for_workspace("aero-live", Access::Project, None, None, None, None).unwrap();
    let scope = f.root.join("aero");
    std::fs::create_dir_all(&scope).unwrap();
    let tools = Tools::open(f.host.clone(), &f.id, None, &scope, Access::Project, None).unwrap();
    let mut tools = LiveTools::new(tools, grant.token(), || Box::new(()));
    let before = f.document();
    let input = |source: &str| json!({"op":"run","args":{"label":"Plates","script":source}}).to_string();
    let start = |call: &str| {
        let text = input(START);
        for piece in text.as_bytes()[..text.len() - 3].chunks(9) {
            pm_agents::live::written("aero-live", call, Some(std::str::from_utf8(piece).unwrap()));
        }
        f.until(|f| f.names().contains(&"One".to_owned()));
    };
    // Another tool first: the script is taken back before it runs.
    start("a");
    let state = tools.context().unwrap();
    assert_eq!(state["layerCount"], 1, "{state}");
    assert_eq!(f.document(), before);
    start("b");
    let result = tools.call("script", &input(&format!("{START}{REST}")), &mut |_| false).unwrap();
    let result: Value = serde_json::from_str(&result.text).unwrap();
    assert_eq!((&result["ok"], &result["value"]), (&json!(true), &json!({"at":[0,1]})), "{result}");
    assert_eq!(f.names().iter().filter(|n| *n == "First").count(), 1, "{:?}", f.names());
    assert_eq!(f.undo_label().as_deref(), Some("Agent · Plates"));
    tools.finish().unwrap();
}
