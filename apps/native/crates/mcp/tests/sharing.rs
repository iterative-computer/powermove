//! `pm.sharing` through an agent's session: each call reaches the app as the
//! tool it is, and nothing an agent can send answers what the app asks the
//! person.
use pm_mcp::{Automation, McpSession, Result, automation::SurfaceHook, sharing::Sharing};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex, atomic::{AtomicBool, Ordering}};

/// The app: what reached it, and what it says to the next `ask_person`.
#[derive(Default)]
struct App {
    calls: Mutex<Vec<(String, Value)>>,
    says: Mutex<Value>,
    /// Whether the run goes on, which ends in the middle of the next call.
    stops: Mutex<Option<Arc<AtomicBool>>>,
}
impl App {
    fn called(&self) -> Vec<(String, Value)> {
        std::mem::take(&mut *self.calls.lock().unwrap())
    }
}
impl Sharing for App {
    fn call(&self, _: &str, tool: &str, args: &Value, stopped: &(dyn Fn() -> bool + Sync)) -> Result<Value> {
        self.calls.lock().unwrap().push((tool.into(), args.clone()));
        let stop = self.stops.lock().unwrap().take();
        if let Some(run) = stop {
            assert!(!stopped());
            run.store(false, Ordering::Release);
            assert!(stopped(), "it is heard in the middle of it");
        }
        Ok(match tool {
            "ask_person" => self.says.lock().unwrap().clone(),
            _ => json!({"tool": tool}),
        })
    }
}
impl SurfaceHook for App {
    fn call(&self, tool: &str, _: Option<&str>, args: &Value) -> Result<Value> {
        self.calls.lock().unwrap().push((tool.into(), args.clone()));
        Ok(json!({}))
    }
}
/// An agent's session; the last dropped removes the folder.
fn session() -> (McpSession, Arc<App>, tempfile::TempDir) {
    let profile = tempfile::tempdir().unwrap();
    let mut host = Automation::new(profile.path().into(), profile.path().join("exports")).unwrap();
    host.create_project(&json!({"name": "Synthetic sharing"})).unwrap();
    let app = Arc::new(App::default());
    host.sharing = Some(app.clone());
    host.surfaces = Some(app.clone());
    let mut session = McpSession::new(Arc::new(Mutex::new(host)));
    session.dispatch("start_session", &json!({"prompt": "Synthetic sharing"})).unwrap();
    app.called();
    (session, app, profile)
}
fn script(session: &mut McpSession, body: &str) -> Value {
    let out = session.call("run_script", json!({"script": body}));
    let text = out["content"][0]["text"].as_str().unwrap_or_default().to_owned();
    assert_eq!(out["isError"], false, "{text}");
    let said: Value = serde_json::from_str(&text).unwrap();
    assert_ne!(said["ok"], false, "{text}");
    said["value"].clone()
}

#[test]
fn a_run_that_is_stopped_ends_the_pull_it_waits_for() {
    let profile = tempfile::tempdir().unwrap();
    let mut host = Automation::new(profile.path().into(), profile.path().join("exports")).unwrap();
    host.create_project(&json!({"name": "Synthetic sharing"})).unwrap();
    let (app, runs) = (Arc::new(App::default()), Arc::new(AtomicBool::new(true)));
    host.sharing = Some(app.clone());
    let on = runs.clone();
    host.agent_grants = Some(Arc::new(move |_| on.load(Ordering::Acquire).then(|| ("thread".into(), "run".into()))));
    let mut session = McpSession::new(Arc::new(Mutex::new(host)));
    session.set_agent_run("token");
    session.dispatch("start_session", &json!({"prompt": "Synthetic sharing"})).unwrap();
    *app.stops.lock().unwrap() = Some(runs);
    let _ = session.dispatch("pull_project", &json!({}));
    assert_eq!(app.called().last().unwrap().0, "pull_project");
    assert!(app.stops.lock().unwrap().is_none());
}

#[test]
fn each_call_reaches_the_app_as_its_tool() {
    let (mut session, app, _profile) = session();
    let id = "a".repeat(40);
    let restore = format!("restore('{id}', {{ extensions: false }})");
    let ours = json!({"project": {"title": "ours"}});
    for (call, tool, args) in [
        ("status()", "project_history", json!({"op": "status"})),
        ("versions({ limit: 5 })", "project_history", json!({"op": "versions", "limit": 5})),
        ("versions({ extension: 'glow' })", "project_history", json!({"op": "versions", "extension": "glow"})),
        ("guestChanges()", "project_history", json!({"op": "guestChanges"})),
        ("pull({ project: { title: 'ours' } })", "pull_project", ours),
        ("push()", "push_project", json!({})),
        ("push({ branch: 'main' })", "push_project", json!({"branch": "main"})),
        ("pull({ branch: 'main' })", "pull_project", json!({"branch": "main"})),
        ("branches()", "project_history", json!({"op": "branches"})),
        ("newBranch('Short')", "change_branch", json!({"op": "new", "name": "Short"})),
        ("switchTo('Main')", "change_branch", json!({"op": "switch", "branch": "Main"})),
        ("merge()", "change_branch", json!({"op": "merge"})),
        ("merge('Short', { into: 'Main' })", "change_branch", json!({"op": "merge", "branch": "Short", "into": "Main"})),
        (&restore, "restore_version", json!({"version": id, "extensions": false})),
        ("library()", "library_sync", json!({})),
        ("workspaces()", "list_workspaces", json!({})),
        ("workspace()", "list_workspaces", json!({"workspace": ""})),
        ("workspace('Studio')", "list_workspaces", json!({"workspace": "Studio"})),
    ] {
        script(&mut session, &format!("return await pm.sharing.{call};"));
        assert_eq!(app.called(), [(tool.to_owned(), args)], "{call}");
    }
}
#[test]
fn what_the_person_does_comes_back_as_it_is() {
    let (mut session, app, _profile) = session();
    for says in [
        json!({"status": "done", "asked": "Make a workspace", "result": {"id": "1"}}),
        json!({"status": "declined", "asked": "Make a workspace"}),
        json!({"status": "waiting", "asked": "Make a workspace", "why": "Powermove isn’t in front."}),
    ] {
        *app.says.lock().unwrap() = says.clone();
        // The same request each time: none is answered from the last one.
        let heard = script(&mut session, "return await pm.sharing.ask({ do: 'newWorkspace', name: 'Studio' });");
        assert_eq!(heard, says);
        assert_eq!(app.called(), [("ask_person".to_owned(), json!({"do": "newWorkspace", "name": "Studio"}))]);
    }
}
#[test]
fn everything_the_api_says_to_ask_for_reaches_the_app() {
    let api = include_str!("../src/script/api.d.ts");
    let requests = api.split_once("type SharingRequest =").unwrap().1.split_once("};\n").unwrap().0;
    let mut said: Vec<&str> = (requests.lines())
        .filter_map(|line| line.split_once("do: ")?.1.split_once([';', '}']))
        .flat_map(|(all, _)| all.split('"').skip(1).step_by(2))
        .collect();
    let known = pm_mcp::catalog::spec("ask_person").unwrap()["inputSchema"]["properties"]["do"]["enum"].clone();
    let mut known: Vec<&str> = known.as_array().unwrap().iter().map(|one| one.as_str().unwrap()).collect::<Vec<_>>();
    said.sort();
    known.sort();
    assert_eq!(said, known);
    let (mut session, app, _profile) = session();
    let asks = "pm.sharing.ask({ do: 'render', who: 'Ana', video: { format: 'prores', profile: '422hq', range: 'work' } })";
    script(&mut session, &format!("return await {asks};"));
    let video = json!({"format": "prores", "profile": "422hq", "range": "work"});
    assert_eq!(app.called(), [("ask_person".to_owned(), json!({"do": "render", "who": "Ana", "video": video}))]);
}
#[test]
fn nothing_an_agent_sends_answers_for_the_person() {
    let (mut session, app, _profile) = session();
    let mut refused = |tool: &str, args: Value| {
        let why = session.dispatch(tool, &args).unwrap_err().message;
        assert_eq!(app.called(), [], "{tool} {args}: {why}");
    };
    for key in ["yes", "answer", "confirm", "confirmed", "approved", "signed", "wait"] {
        refused("ask_person", json!({"do": "deleteWorkspace", key: true}));
    }
    refused("ask_person", json!({"do": "approve"}));
    refused("pull_project", json!({"yes": true}));
    refused("push_project", json!({"yes": true}));
    // Settings' pages say yes too: to people, plans and Macs.
    for panel in ["settings", "agent", "library"] {
        refused("interact_panel", json!({"panelId": panel, "ref": "c1", "action": "click"}));
        refused("computer_use_panel", json!({"panelId": panel, "action": "click", "points": [{"x": 1, "y": 1}]}));
    }
}
