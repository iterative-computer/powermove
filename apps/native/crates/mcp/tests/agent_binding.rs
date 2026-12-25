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
/// A running app's host with editor windows 1 and 2 showing projects A and B.
fn two_windows() -> (
    tempfile::TempDir,
    pm_kernel::KernelActor,
    Arc<pm_mcp::app_host::Host>,
    Automation,
    String,
    String,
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
    let _one = app.attach_window(1);
    let _two = app.attach_window(2);
    let mut host = Automation::attached(app.clone(), profile.join("exports"));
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
