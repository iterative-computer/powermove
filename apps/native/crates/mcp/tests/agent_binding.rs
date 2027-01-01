//! An agent run works in the project its thread was started from, whichever
//! window is in front (PM-550); an application-window run is told how to get
//! a project and keeps the one it creates or opens (PM-549).
use pm_mcp::{Automation, McpSession};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
fn ok(v: Value) -> Value {
    assert_eq!(v["isError"], false, "{v}");
    serde_json::from_str(v["content"][0]["text"].as_str().unwrap()).unwrap()
}
fn layers(host: &Arc<Mutex<Automation>>, id: &str) -> usize {
    host.lock().unwrap().read_document(id).unwrap()["layers"]
        .as_array()
        .unwrap()
        .len()
}
fn add_layer(session: &mut McpSession, id: &str) -> Value {
    session.call(
        "apply_commands",
        json!({"commands":[{"type":"add_layer","id":id,"layerType":"shape","name":"Synthetic"}]}),
    )
}
/// A running app's host before its first window.
fn no_windows() -> (
    tempfile::TempDir,
    pm_kernel::KernelActor,
    Arc<pm_mcp::app_host::Host>,
    Automation,
) {
    use pm_kernel::{
        KernelActor, KernelConfig,
        locks::OpenDecision,
        persistence::DiskFormat,
        session::{ShellCall, ShellReply},
    };
    let root = tempfile::tempdir().unwrap();
    let profile = root.path().to_path_buf();
    let actor = KernelActor::spawn(KernelConfig::default());
    assert!(matches!(
        actor
            .handle()
            .shell(ShellCall::AttachLibrary {
                profile: profile.clone(),
                format: DiskFormat::V1_2,
                electron_profile: None
            })
            .wait()
            .unwrap()
            .unwrap(),
        ShellReply::Library(OpenDecision::Writable)
    ));
    let app = pm_mcp::app_host::Host::new(actor.handle(), profile.clone());
    let host = Automation::attached(app.clone(), profile.join("exports"));
    (root, actor, app, host)
}
/// A running app's host with editor windows 1 and 2 showing projects A and B.
fn two_windows() -> (
    tempfile::TempDir,
    pm_kernel::KernelActor,
    Arc<pm_mcp::app_host::Host>,
    Automation,
    String,
    String,
) {
    let (root, actor, app, mut host) = no_windows();
    let _one = app.attach_window(1);
    let _two = app.attach_window(2);
    let mut create = |name: &str| {
        host.create_project(&json!({ "name": name })).unwrap()["projectId"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let a = create("Synthetic A");
    let b = create("Synthetic B");
    assert_eq!(app.claim_placed(1).unwrap().project, a);
    assert_eq!(app.claim_placed(2).unwrap().project, b);
    (root, actor, app, host, a, b)
}
fn agent_session(
    mut host: Automation,
    project: Option<String>,
) -> (Arc<Mutex<Automation>>, McpSession) {
    host.agent_grants = Some(Arc::new(|token| {
        (token == "synthetic-grant").then(|| ("synthetic-run".into(), "project".into()))
    }));
    host.agent_projects = Some(Arc::new(move |token| {
        (token == "synthetic-grant")
            .then(|| project.clone())
            .flatten()
    }));
    let host = Arc::new(Mutex::new(host));
    let mut session = McpSession::new(host.clone());
    session.set_agent_run("synthetic-grant");
    (host, session)
}
#[test]
fn a_run_from_project_a_edits_a_while_project_bs_window_is_key() {
    let (_root, _actor, app, host, a, b) = two_windows();
    app.activate_window(2);
    assert_eq!(app.current().unwrap().project, b);
    let (host, mut session) = agent_session(host, Some(a.clone()));
    let started = ok(session.call("start_session", json!({"prompt":"Synthetic"})));
    assert_eq!(started["projectId"], a.as_str(), "{started}");
    ok(add_layer(&mut session, "bound"));
    assert_eq!(layers(&host, &a), 1);
    assert_eq!(layers(&host, &b), 0);
    // Starting there never brought A's window to the front.
    assert_eq!(app.current().unwrap().project, b);
    session.finish(true).unwrap();
}
#[test]
fn a_run_from_project_a_edits_a_while_an_empty_window_is_key() {
    let (_root, _actor, app, host, a, b) = two_windows();
    let _three = app.attach_window(3);
    app.activate_window(3);
    assert!(app.current().is_none());
    let (host, mut session) = agent_session(host, Some(a.clone()));
    let started = ok(session.call("start_session", json!({"prompt":"Synthetic"})));
    assert_eq!(started["projectId"], a.as_str(), "{started}");
    ok(add_layer(&mut session, "bound"));
    assert_eq!(layers(&host, &a), 1);
    assert_eq!(layers(&host, &b), 0);
    session.finish(true).unwrap();
}
#[test]
fn a_run_whose_project_closed_is_told_so_instead_of_editing_another() {
    let (_root, _actor, app, host, a, b) = two_windows();
    app.activate_window(2);
    let (host, mut session) = agent_session(host, Some("synthetic-closed-project".into()));
    let refused = session.call("start_session", json!({"prompt":"Synthetic"}));
    assert_eq!(refused["isError"], true, "{refused}");
    assert!(
        refused["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("This thread's project isn't open"),
        "{refused}"
    );
    assert_eq!(layers(&host, &a), 0);
    assert_eq!(layers(&host, &b), 0);
}
#[test]
fn an_app_run_without_a_project_keeps_the_key_window_default() {
    let (_root, _actor, app, host, a, b) = two_windows();
    app.activate_window(2);
    let (host, mut session) = agent_session(host, None);
    let started = ok(session.call("start_session", json!({"prompt":"Synthetic"})));
    assert_eq!(started["projectId"], b.as_str(), "{started}");
    ok(add_layer(&mut session, "front"));
    assert_eq!(layers(&host, &a), 0);
    assert_eq!(layers(&host, &b), 1);
    session.finish(true).unwrap();
}
fn app_session() -> (tempfile::TempDir, Arc<Mutex<Automation>>, McpSession, Value) {
    let root = tempfile::tempdir().unwrap();
    let host = Automation::new(root.path().into(), root.path().join("exports")).unwrap();
    let (host, mut session) = agent_session(host, None);
    let started = ok(session.call(
        "start_session",
        json!({"prompt":"Synthetic","context":"app"}),
    ));
    (root, host, session, started)
}
#[test]
fn an_app_session_that_creates_a_project_can_edit_it_at_once() {
    let (_root, host, mut session, _) = app_session();
    let created = ok(session.call("create_project", json!({"name":"Synthetic created"})));
    let id = created["projectId"].as_str().unwrap().to_owned();
    ok(add_layer(&mut session, "first"));
    assert_eq!(layers(&host, &id), 1);
    ok(session.call("get_project_state", json!({"indexOnly":true})));
    assert_eq!(
        ok(session.call("finish_session", json!({"commit":true})))["changed"],
        true
    );
    assert_eq!(layers(&host, &id), 1);
}
#[test]
fn an_app_session_that_creates_through_manage_project_can_edit_it_at_once() {
    let (_root, host, mut session, _) = app_session();
    let created = ok(session.call(
        "manage_project",
        json!({"operation":"create","name":"Synthetic managed"}),
    ));
    let id = created["projectId"].as_str().unwrap().to_owned();
    ok(add_layer(&mut session, "first"));
    assert_eq!(layers(&host, &id), 1);
    ok(session.call("finish_session", json!({"commit":true})));
    assert_eq!(layers(&host, &id), 1);
}
#[test]
fn an_app_session_that_opens_a_project_can_edit_it_at_once() {
    let (_root, host, mut session, _) = app_session();
    let id = host
        .lock()
        .unwrap()
        .create_project(&json!({"name":"Synthetic existing"}))
        .unwrap()["projectId"]
        .as_str()
        .unwrap()
        .to_owned();
    ok(session.call("open_project", json!({"projectId":id})));
    ok(add_layer(&mut session, "first"));
    assert_eq!(layers(&host, &id), 1);
    ok(session.call("finish_session", json!({"commit":true})));
}
#[test]
fn the_app_session_reply_says_how_to_get_a_project() {
    let (_root, _host, _session, started) = app_session();
    // Its launch prompt has the instructions already.
    assert!(started.get("instructions").is_none(), "{started}");
    let instructions = started["situation"].as_str().unwrap();
    assert!(
        instructions.contains(
            "No project is open. Call create_project (or open_project), then edit with run_script and look with render_frames."
        ),
        "{instructions}"
    );
    // Composition tools are refused until a project is attached: not advertised.
    for refused in ["get_project_state", "apply_commands", "compositionId"] {
        assert!(!instructions.contains(refused), "{refused}: {instructions}");
    }
}
#[test]
fn an_app_session_refuses_composition_tools_until_it_has_a_project() {
    let (_root, _host, mut session, _) = app_session();
    let refused = session.call("get_project_state", json!({"indexOnly":true}));
    assert_eq!(refused["isError"], true, "{refused}");
    assert!(
        refused["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("This agent has no project attached"),
        "{refused}"
    );
}
/// Agents create a project with an Output as New Project does, through
/// create_project and manage_project alike; a bad one is refused.
#[test]
fn an_agent_creates_a_project_with_an_output() {
    let (_root, host, mut session, _) = app_session();
    let created = ok(session.call(
        "create_project",
        json!({"name":"Synthetic HDR","output":"hlg","masteringPeak":600}),
    ));
    assert_eq!(created["output"], "hlg");
    assert_eq!(created["masteringPeak"].as_f64(), Some(600.));
    let doc = host
        .lock()
        .unwrap()
        .read_document(created["projectId"].as_str().unwrap())
        .unwrap();
    assert_eq!(doc["color"]["mode"], "hdr");
    assert_eq!(doc["color"]["hdrTransfer"], "hlg");
    assert_eq!(doc["color"]["masteringPeak"].as_f64(), Some(600.));
    assert_eq!(doc["colorDepth"].as_f64(), Some(32.));
    ok(session.call("finish_session", json!({"commit":true})));
    let (_root, host, mut session, _) = app_session();
    let created = ok(session.call(
        "manage_project",
        json!({"operation":"create","name":"Synthetic PQ","output":"pq"}),
    ));
    let doc = host
        .lock()
        .unwrap()
        .read_document(created["projectId"].as_str().unwrap())
        .unwrap();
    assert_eq!(doc["color"]["hdrTransfer"], "pq");
    assert_eq!(doc["color"]["masteringPeak"].as_f64(), Some(1000.));
    ok(session.call("finish_session", json!({"commit":true})));
    let (_root, _host, mut session, _) = app_session();
    let refused = session.call("create_project", json!({"name":"Synthetic","output":"hdr"}));
    assert!(refused.to_string().contains("output"), "{refused}");
    let created = ok(session.call("create_project", json!({"name":"Synthetic SDR"})));
    assert_eq!(created["output"], "sdr");
    assert!(created.get("masteringPeak").is_none());
}

/// "Cut here" means where the person was as they sent it: the run reads that,
/// however far playback has got since, and moves with their next message.
#[test]
fn a_run_reads_where_the_person_was_as_they_sent_their_message() {
    use pm_agents::launch::Asked;
    let (_root, _actor, _app, mut host, a, _b) = two_windows();
    let sent = Arc::new(Mutex::new(Asked::new(&a, 4.5, vec!["here".into()], Some("timeline".into()))));
    let read = sent.clone();
    host.agent_asked = Some(Arc::new(move |_| Some(read.lock().unwrap().clone())));
    let (_host, mut session) = agent_session(host, Some(a.clone()));
    let at = |session: &mut McpSession| {
        let state = ok(session.call("get_project_state", json!({})));
        (state["composition"]["playhead"].as_f64().unwrap(), state["selection"]["layers"].clone())
    };
    assert_eq!(at(&mut session), (4.5, json!(["here"])));
    // A seek is the run's own, until the person says something more.
    ok(session.call("run_command", json!({"command":"transport.seek","args":[7.]})));
    assert_eq!(at(&mut session).0, 7.);
    *sent.lock().unwrap() = Asked::new(&a, 9., vec![], None);
    assert_eq!(at(&mut session), (9., json!([])));
    // A run started from another project says nothing about this one.
    *sent.lock().unwrap() = Asked::new("synthetic-other", 1., vec![], None);
    assert_eq!(at(&mut session).0, 9.);
}
/// A run works in one composition wherever the person goes, and moves to one
/// it opens itself: its later edits once landed in the original instead.
#[test]
fn a_run_follows_the_composition_it_opens_and_not_the_persons() {
    let (_root, _actor, _app, host, a, _b) = two_windows();
    let (host, mut session) = agent_session(host, Some(a.clone()));
    ok(session.call("start_session", json!({"prompt":"Synthetic"})));
    let run = |session: &mut McpSession, script: &str| {
        let out = session.call("run_script", json!({"script": script}));
        serde_json::from_str::<Value>(out["content"][0]["text"].as_str().unwrap()).unwrap()
    };
    let made = run(
        &mut session,
        "const main = (await pm.project.state()).composition.id;
         const reel = await pm.compositions.add({ name: 'Reel', width: 1080, height: 1920 });
         await pm.compositions.open(reel);
         const layer = await pm.layers.add('solid', { name: 'Card' });
         const s = await pm.project.state();
         return { main, reel, layer, now: s.composition, layers: s.layerCount, changed: s.compositionChanged,
           inMain: await pm.compositions.with(main, async (pm) => (await pm.layers.list()).length) };",
    );
    let v = &made["value"];
    let (main, reel) = (v["main"].as_str().unwrap(), v["reel"].as_str().unwrap());
    assert_eq!(v["now"]["id"], reel, "{made}");
    assert_eq!(v["now"]["height"], 1920, "{made}");
    assert_eq!((&v["layers"], &v["inMain"]), (&json!(1), &json!(0)), "{made}");
    assert!(v["changed"].is_null() && made.get("compositionChanged").is_none(), "{made}");
    // A failed script's open is taken back, and with it where the run works.
    run(&mut session, &format!("await pm.compositions.open({main:?}); throw new Error('no');"));
    // The person goes back to the first composition.
    {
        let mut host = host.lock().unwrap();
        let rev = host.revision(&a).unwrap();
        let open = pm_kernel::CompCommand::Open { comp_id: main.to_owned() };
        host.apply_commands(&a, vec![open.into()], "Open", pm_kernel::Origin::Mcp, rev, 9)
            .unwrap();
    }
    let next = run(
        &mut session,
        "await pm.layers.add('solid', { name: 'Second' }); const s = await pm.project.state();
         return { id: s.composition.id, name: s.composition.name, layers: s.layerCount };",
    );
    assert_eq!(next["value"], json!({"id": reel, "name": "Reel", "layers": 2}), "{next}");
    let said = next["compositionChanged"]["message"].as_str().unwrap_or_default();
    assert!(said.contains("You are still working in"), "{next}");
    // A layer named from another composition: the error says where it is.
    let lost = run(
        &mut session,
        &format!(
            "await pm.compositions.with({main:?}, async (pm) => pm.edit([{{ type: 'set_layer', target: {:?} as any, patch: {{ name: 'X' }} }}]));",
            v["layer"].as_str().unwrap()
        ),
    );
    assert!(lost["error"].as_str().unwrap_or_default().contains("“Reel”"), "{lost}");
    session.finish(true).unwrap();
}
/// An outside client on its own connection to `host`.
fn client(host: &Arc<Mutex<Automation>>) -> McpSession {
    McpSession::new(host.clone())
}
fn created(session: &mut McpSession, name: &str) -> String {
    ok(session.call("create_project", json!({ "name": name })))["projectId"]
        .as_str()
        .unwrap()
        .to_owned()
}
fn started_in(session: &mut McpSession) -> String {
    ok(session.call("start_session", json!({"prompt":"Synthetic"})))["projectId"]
        .as_str()
        .unwrap()
        .to_owned()
}
/// Window 2 shows a project, so it hands the one MCP placed there over to a
/// window that is still opening. A session started meanwhile works in the
/// project its client created, never in the one window 2 still shows.
#[test]
fn a_client_starts_in_the_project_it_created_while_its_window_opens() {
    let (_root, _actor, app, host, _a, b) = two_windows();
    app.activate_window(2);
    let host = Arc::new(Mutex::new(host));
    let mut session = client(&host);
    let c = created(&mut session, "Synthetic C");
    assert_eq!(app.hand_over(2).unwrap().project, c);
    assert_eq!(started_in(&mut session), c);
    ok(add_layer(&mut session, "mine"));
    ok(session.call("finish_session", json!({"commit":true})));
    assert_eq!((layers(&host, &c), layers(&host, &b)), (1, 0));
}
/// The same for a client that never calls start_session: its first tool call
/// begins the session.
#[test]
fn a_session_that_begins_by_itself_works_in_the_created_project() {
    let (_root, _actor, app, host, a, b) = two_windows();
    let host = Arc::new(Mutex::new(host));
    let mut session = client(&host);
    session.set_client("synthetic", "1");
    let c = created(&mut session, "Synthetic C");
    app.activate_window(if app.window_of(&c) == Some(1) { 2 } else { 1 });
    ok(add_layer(&mut session, "mine"));
    assert_eq!((layers(&host, &c), layers(&host, &a), layers(&host, &b)), (1, 0, 0));
}
/// Two clients of one app: each works in the project it created or opened,
/// whichever of them did so last.
#[test]
fn each_client_starts_in_its_own_project() {
    let (_root, _actor, app, host, a, _b) = two_windows();
    let _three = app.attach_window(3);
    let _four = app.attach_window(4);
    let host = Arc::new(Mutex::new(host));
    let (mut one, mut two) = (client(&host), client(&host));
    let first = created(&mut one, "Synthetic first");
    let second = created(&mut two, "Synthetic second");
    assert_eq!(started_in(&mut one), first);
    assert_eq!(started_in(&mut two), second);
    ok(one.call("finish_session", json!({"commit":true})));
    ok(two.call("finish_session", json!({"commit":true})));
    ok(one.call("open_project", json!({"projectId":a})));
    created(&mut two, "Synthetic third");
    assert_eq!(started_in(&mut one), a);
}
/// What a client opened decides one session: the next follows the key window
/// again, where the person may have gone since.
#[test]
fn the_next_session_follows_the_key_window_again() {
    let (_root, _actor, app, host, a, b) = two_windows();
    let host = Arc::new(Mutex::new(host));
    let mut session = client(&host);
    ok(session.call("open_project", json!({"projectId":a})));
    app.activate_window(2);
    assert_eq!(started_in(&mut session), a);
    ok(session.call("finish_session", json!({"commit":true})));
    assert_eq!(started_in(&mut session), b);
}
/// The project a client opened closed before its session: it is told, rather
/// than put to work in another project. Asking again uses the one in front.
#[test]
fn a_client_whose_project_closed_is_told_before_it_works_in_another() {
    let (_root, actor, app, host, a, b) = two_windows();
    let host = Arc::new(Mutex::new(host));
    let mut session = client(&host);
    ok(session.call("open_project", json!({"projectId":a})));
    let handle = app.session_of(&a).unwrap();
    actor
        .handle()
        .shell(pm_kernel::session::ShellCall::Close(handle))
        .wait()
        .unwrap()
        .unwrap();
    app.bind_window(1, None);
    app.activate_window(2);
    let refused = session.call("start_session", json!({"prompt":"Synthetic"}));
    assert_eq!(refused["isError"], true, "{refused}");
    assert!(refused.to_string().contains("has closed"), "{refused}");
    assert_eq!(started_in(&mut session), b);
}
/// The app serves MCP before its first window exists: a project created then
/// is the one the client's session works in, and the first window shows it.
#[test]
fn a_project_created_before_the_first_window_can_be_worked_in() {
    let (_root, _actor, app, host) = no_windows();
    let host = Arc::new(Mutex::new(host));
    let mut session = client(&host);
    let id = created(&mut session, "Synthetic early");
    let one = app.attach_window(1);
    let two = app.attach_window(2);
    assert!(one.try_recv().is_ok(), "the first window is told");
    assert!(two.try_recv().is_err(), "and only that one");
    assert_eq!(app.window_of(&id), Some(1));
    // Busy opening its own project then, it is told again when it can take it.
    app.window_ready(1);
    assert!(one.try_recv().is_ok());
    assert_eq!(app.claim_placed(1).unwrap().project, id);
    app.window_ready(1);
    assert!(one.try_recv().is_err(), "nothing waits any more");
    assert_eq!(started_in(&mut session), id);
    ok(add_layer(&mut session, "mine"));
    assert_eq!(layers(&host, &id), 1);
}
/// Creates a project and answers its id.
fn new_project(host: &mut Automation, name: &str) -> String {
    host.create_project(&json!({ "name": name })).unwrap()["projectId"]
        .as_str()
        .unwrap()
        .to_owned()
}
/// Launch reopens three windows' projects, the key one first. What agents
/// open meanwhile goes to the first window that is ready, never to a tab
/// that waits its turn, and stays MCP's default.
#[test]
fn projects_opened_while_windows_reopen_theirs_go_to_the_first_ready_one() {
    let (_root, _actor, app, mut host) = no_windows();
    let early = new_project(&mut host, "Synthetic early");
    let one = app.attach_window(1);
    let two = app.attach_window(2);
    let _three = app.attach_window(3);
    for window in 1..=3 {
        app.window_restoring(window);
    }
    app.activate_window(2);
    let late = new_project(&mut host, "Synthetic late");
    assert_eq!(host.active_project().unwrap(), late);
    while one.try_recv().is_ok() {}
    while two.try_recv().is_ok() {}
    app.window_ready(2);
    assert!(two.try_recv().is_ok() && one.try_recv().is_err());
    assert_eq!((app.window_of(&early), app.window_of(&late)), (Some(2), Some(2)));
    assert_eq!(host.active_project().unwrap(), late);
    // From here on they open where they can be seen, also from a waiting tab.
    app.activate_window(1);
    let next = new_project(&mut host, "Synthetic next");
    assert_eq!(app.window_of(&next), Some(2));
    assert_eq!(host.active_project().unwrap(), next);
}
/// Windows that close (one with projects waiting, then the last one) leave
/// none of them without a window to come.
#[test]
fn projects_waiting_for_a_window_that_closes_wait_for_another() {
    let (_root, _actor, app, mut host, _a, _b) = two_windows();
    app.activate_window(1);
    let first = new_project(&mut host, "Synthetic first");
    let second = new_project(&mut host, "Synthetic second");
    assert_eq!(app.window_of(&first), Some(1));
    app.detach_window(1);
    assert_eq!((app.window_of(&first), app.window_of(&second)), (Some(2), Some(2)));
    assert_eq!(host.active_project().unwrap(), second);
    host.save_library(&first).unwrap();
    app.detach_window(2);
    host.save_library(&first).unwrap();
    let three = app.attach_window(3);
    assert!(three.try_recv().is_ok());
    assert_eq!(app.claim_placed(3).unwrap().project, first);
    assert_eq!(app.hand_over(3).unwrap().project, second);
}
/// A restored window that can't reopen its project closes without what waits
/// for it; one whose project an agent opened first takes that one.
#[test]
fn a_restored_window_takes_its_own_project_or_leaves_without_any() {
    let (_root, _actor, app, mut host) = no_windows();
    let own = new_project(&mut host, "Synthetic own");
    let _one = app.attach_window(1);
    let _two = app.attach_window(2);
    app.window_restoring(1);
    app.window_restoring(2);
    let other = new_project(&mut host, "Synthetic other");
    app.window_ready(1);
    app.window_leaving(1);
    assert!(app.is_restoring(1));
    assert_eq!((app.window_of(&own), app.window_of(&other)), (Some(2), Some(2)));
    // Had it taken both, its own would still be the one it shows.
    app.window_ready(2);
    assert!(app.claim_waiting(1, &other) && app.claim_waiting(1, &own));
    assert_eq!((app.window_of(&own), app.window_of(&other)), (Some(1), Some(1)));
    assert_eq!(app.claim_placed(1).unwrap().project, own);
    assert!(!app.claim_waiting(2, &own), "a window shows it");
    assert_eq!(host.active_project().unwrap(), other);
}
/// A project that closed before the first window opened is not shown there.
#[test]
fn a_project_closed_before_the_first_window_is_not_placed_there() {
    let (_root, actor, app, mut host) = no_windows();
    host.create_project(&json!({"name":"Synthetic early"})).unwrap();
    actor
        .handle()
        .shell(pm_kernel::session::ShellCall::Close(app.current().unwrap()))
        .wait()
        .unwrap()
        .unwrap();
    let one = app.attach_window(1);
    assert!(one.try_recv().is_err());
    assert_eq!(app.window_session(1), None);
}
/// Between one window handing a project over and another showing it, tools
/// still find it: it saves, it opens again as itself, and it is MCP's.
#[test]
fn a_project_between_windows_is_still_found() {
    let (_root, _actor, app, mut host, _a, b) = two_windows();
    app.activate_window(2);
    let c = host.create_project(&json!({"name":"Synthetic C"})).unwrap()["projectId"]
        .as_str()
        .unwrap()
        .to_owned();
    let moving = app.hand_over(2).unwrap();
    assert_eq!(moving.project, c);
    // Window 2 keeps its own project, and is asked only once.
    assert_eq!(app.window_session(2).unwrap().project, b);
    assert_eq!(app.hand_over(2), None);
    host.save_library(&c).unwrap();
    assert_eq!(app.session_of(&b).unwrap().project, b);
    assert_eq!(app.current().unwrap().project, c);
    assert_eq!(host.open_project(&c).unwrap()["projectId"], c.as_str());
    host.open_project(&b).unwrap();
    assert_eq!(host.open_project(&c).unwrap()["projectId"], c.as_str());
    // Its window shows it: from here on it is that window's alone.
    let _three = app.attach_window(3);
    app.bind_window(3, Some(moving));
    app.activate_window(3);
    assert_eq!(app.window_of(&c), Some(3));
    app.activate_window(2);
    assert_eq!(app.current().unwrap().project, b);
    app.detach_window(3);
    assert_eq!(app.session_of(&c), None);
}
/// A handed-over project that closed before a window took it is nobody's.
#[test]
fn a_project_that_closed_between_windows_is_not_the_default() {
    let (_root, actor, app, mut host, _a, b) = two_windows();
    app.activate_window(2);
    host.create_project(&json!({"name":"Synthetic C"})).unwrap();
    let moving = app.hand_over(2).unwrap();
    actor
        .handle()
        .shell(pm_kernel::session::ShellCall::Close(moving.clone()))
        .wait()
        .unwrap()
        .unwrap();
    assert_eq!(app.current().unwrap().project, b);
    assert_eq!(app.session_of(&moving.project), None);
}
/// Two clients create a project each before the window they were placed in
/// catches up: neither is closed, and each client works in its own.
#[test]
fn two_projects_created_before_a_window_catches_up_both_stay_open() {
    let (_root, _actor, app, host, a, b) = two_windows();
    app.activate_window(2);
    let host = Arc::new(Mutex::new(host));
    let (mut one, mut two) = (client(&host), client(&host));
    let first = created(&mut one, "Synthetic first");
    let second = created(&mut two, "Synthetic second");
    assert_eq!(app.current().unwrap().project, second);
    // The window hands them over in turn; the later one stays MCP's.
    assert_eq!(app.hand_over(2).unwrap().project, first);
    assert_eq!(app.current().unwrap().project, second);
    assert_eq!(app.hand_over(2).unwrap().project, second);
    assert_eq!(app.current().unwrap().project, second);
    assert_eq!(app.hand_over(2), None);
    assert_eq!(started_in(&mut one), first);
    assert_eq!(started_in(&mut two), second);
    ok(add_layer(&mut one, "mine"));
    ok(add_layer(&mut two, "mine"));
    let counts = [&first, &second, &a, &b].map(|id| layers(&host, id));
    assert_eq!(counts, [1, 1, 0, 0]);
}
/// Opening a project that waits behind another makes it MCP's again, and it
/// stays so as the window hands both over.
#[test]
fn opening_a_project_that_waits_behind_another_makes_it_the_default() {
    let (_root, _actor, app, mut host, _a, _b) = two_windows();
    app.activate_window(2);
    let mut create = |name: &str| {
        host.create_project(&json!({ "name": name })).unwrap()["projectId"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let first = create("Synthetic first");
    let second = create("Synthetic second");
    host.open_project(&first).unwrap();
    assert_eq!(app.current().unwrap().project, first);
    assert_eq!(app.hand_over(2).unwrap().project, first);
    assert_eq!(app.hand_over(2).unwrap().project, second);
    assert_eq!(app.current().unwrap().project, first);
}
