use super::*;
use pm_model::json::parse;
use serde_json::json;
fn model(value: &Value) -> pm_model::Value {
    parse(&value.to_string()).unwrap()
}
fn json_value(value: &pm_model::Value) -> Value {
    serde_json::from_str(&pm_model::json::to_canonical_string(value)).unwrap()
}
fn document(p: &Published) -> Value {
    let mut value = json_value(&pm_model::canonical::realize_project(
        p.snapshot.document.to_value().unwrap(),
    ));
    value["revision"] = json!(p.revision());
    value
}
struct Fixture {
    _root: tempfile::TempDir,
    actor: Option<KernelActor>,
    host: Arc<Host>,
    tools: Tools,
}
impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let profile = root.path().join("profile");
        let actor = KernelActor::spawn(KernelConfig {
            journal_root: Some(profile.join("journals")),
            ..Default::default()
        });
        attach(&actor.handle(), &profile).unwrap();
        let host = Host::new(actor.handle(), profile);
        host.open("test".into(),SessionSource::New(model(&json!({"id":"test","name":"Synthetic","compId":"c","w":320,"h":180,"fps":30,"dur":2,"bg":"#000000","layers":[],"assets":{},"comps":{}})))).unwrap();
        host.save(host.current().unwrap(), None).unwrap();
        Self {
            actor: Some(actor),
            tools: Tools::new(host.clone(), host.profile.join("exports")),
            host,
            _root: root,
        }
    }
    fn connection(&self) -> Connection {
        self.tools.connect()
    }
    fn ui(&self, call: impl Into<Call>) -> Ack {
        self.host
            .kernel
            .call_blocking("test", Request::new(Caller::native(), call))
            .unwrap()
    }
    fn add_ui(&self) {
        self.ui(Call::Transact {
            label: Some("UI edit".into()),
            body: WriteBody::Commands(vec![
                CompCommand::Set {
                    patch: Box::new(pm_kernel::commands::comps::CompPatch {
                        name: Some(format!(
                            "UI rename {}",
                            self.host.kernel.published("test").unwrap().revision()
                        )),
                        ..Default::default()
                    }),
                }
                .into(),
            ]),
            expected_revision: None,
        });
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.actor.take().unwrap().shutdown();
    }
}
fn start(c: &mut Connection) {
    c.dispatch("start_session", &json!({"prompt":"Synthetic test"}))
        .unwrap();
}
fn add(c: &mut Connection, id: &str) {
    c.dispatch(
        "apply_commands",
        &json!({"commands":[{"type":"add_layer","id":id,"layerType":"solid","name":"Synthetic"}]}),
    )
    .unwrap();
}
fn layers(f: &Fixture) -> usize {
    document(&f.host.kernel.published("test").unwrap())["layers"]
        .as_array()
        .unwrap()
        .len()
}

#[cfg(debug_assertions)]
#[test]
#[ignore = "requires bun run local:billing and the local Aerolite account"]
fn local_aero_multi_turn_smoke() {
    use pm_agents::{aero, inference, launch};
    #[derive(Debug)]
    struct Local(inference::Session);
    impl inference::PowermoveAccount for Local {
        fn session(&self) -> Option<inference::Session> {
            Some(self.0.clone())
        }
    }
    let origin = std::env::var("PM_CLOUD_ORIGIN").unwrap();
    assert!(inference::local_origin(&origin));
    let session = inference::Session {
        origin,
        token: std::env::var("PM_CLOUD_SESSION").unwrap(),
    };
    let f = Fixture::new();
    let _jobs =
        crate::mcp_services::connect_engine(&f.tools, Default::default(), Default::default())
            .unwrap();
    let mut env = launch::Environment::current(f.host.profile.clone(), vec![], vec![]);
    env.powermove = Some(Arc::new(Local(session)));
    let tools = f.tools.automation.clone();
    env.aero = Some(aero::Launcher(Arc::new(move |request, path, _| {
        pm_mcp::session::aero_tools::Tools::open(
            tools.clone(),
            "test",
            None,
            path,
            request.access,
            None,
        )
        .map(|t| Box::new(t) as Box<dyn aero::Session>)
        .map_err(|e| e.to_string())
    })));
    assert!(matches!(
        inference::standing(&env, None),
        inference::Standing::Ready { .. }
    ));
    let workspace = f._root.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    for turn in 1..=10 {
        let run = format!("smoke-{turn}");
        let multi = turn == 4 || turn == 8;
        let prompt = if multi {
            "[aero-smoke] [multi] Check the duration, then add one title."
        } else {
            "[aero-smoke] Add one title."
        };
        let handle = launch::launch(
            &env,
            launch::Request {
                run: run.clone(),
                prompt: prompt.into(),
                provider: pm_agents::Provider::Aero,
                model: Some("pm/anthropic/claude-opus-5-5".into()),
                effort: Some("high".into()),
                access: pm_agents::Access::Project,
                approval: pm_agents::ApprovalMode::Auto,
                computer_consent: false,
                workspace: workspace.clone(),
                images: vec![],
                role: None,
                files: vec![],
                project: Some("test".into()),
            },
        )
        .unwrap();
        let mut calls = 0;
        let mut steered = false;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
        loop {
            assert!(std::time::Instant::now() < deadline, "turn {turn} stalled");
            match handle.try_event() {
                Ok(pm_agents::Event::Completed { result, .. }) => {
                    assert!(
                        matches!(result, pm_agents::RunResult::Success { .. }),
                        "{result:?}"
                    );
                    break;
                }
                Ok(pm_agents::Event::Trace { value, .. }) if value["kind"] == "tool-end" => {
                    assert_ne!(value["isError"], true, "tool {calls} on turn {turn} failed");
                    calls += 1;
                    if multi && calls == 2 {
                        let receipt = handle
                            .send_checked(pm_agents::transport::Action::Steer {
                                run: run.clone(),
                                prompt: "Keep the title one second long.".into(),
                                images: vec![],
                            })
                            .unwrap();
                        steered = receipt
                            .recv_timeout(std::time::Duration::from_secs(3))
                            .unwrap();
                    }
                }
                Ok(_) => {}
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    std::thread::sleep(std::time::Duration::from_millis(5))
                }
                Err(_) => panic!("turn {turn} closed"),
            }
        }
        assert_eq!(calls, if multi { 8 } else { 1 });
        assert_eq!(steered, multi);
        assert_eq!(layers(&f), turn);
        println!("Turn {turn}: {calls} tools, steer={steered}, {turn} titles");
    }
}
/// The app connects its services before the first launch copy of an original
/// library, which needs a profile without anything in it.
#[test]
fn connecting_services_writes_nothing_the_first_launch_copy_refuses() {
    let fixture = Fixture::new();
    let names = || -> std::collections::BTreeSet<_> {
        std::fs::read_dir(&fixture.host.profile)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect()
    };
    let before = names();
    crate::mcp_services::connect_engine(&fixture.tools, Default::default(), Default::default())
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert_eq!(names(), before);
}
/// What the agent panel saved is what `thread_read` returns.
#[test]
fn thread_tools_page_the_durable_archive() {
    let fixture = Fixture::new();
    crate::mcp_services::connect_engine(&fixture.tools, Default::default(), Default::default())
        .unwrap();
    let long = "é".repeat(30);
    let archive = json!({"version":1,"threads":[{"id":"t1","title":"Headline",
        "updatedAt":5,"provider":"claude","access":"project","lastRunStatus":"completed",
        "lastRunId":"r1","conversation":[{"role":"user","text":long},
        {"role":"assistant","text":"Done."}]}]});
    fixture
        .host
        .kernel
        .profile(pm_kernel::profile::ProfileCall::AgentSet {
            application: false,
            key: "agentThreads.test".into(),
            expected: Some(None),
            value: archive,
        })
        .wait()
        .unwrap()
        .unwrap();
    let mut c = fixture.connection();
    c.dispatch("start_session", &json!({"prompt":"read"}))
        .unwrap();
    let listed = c.dispatch("thread_list", &json!({})).unwrap();
    assert_eq!(listed["total"], 1);
    assert_eq!(listed["threads"][0]["threadId"], "t1");
    assert_eq!(listed["threads"][0]["status"], "completed");
    assert_eq!(listed["threads"][0]["busy"], false);
    assert_eq!(listed["threads"][0]["summary"], "Done.");
    let read = c
        .dispatch(
            "thread_read",
            &json!({"threadId":"t1","limit":1,"maxCharsPerMessage":10}),
        )
        .unwrap();
    assert_eq!(read["messages"][0]["text"], "é".repeat(10));
    assert_eq!(read["messages"][0]["nextTextOffset"], 10);
    assert_eq!(read["nextOffset"], 1);
    assert!(
        c.dispatch("thread_read", &json!({"threadId":"t2"}))
            .is_err()
    );
}
#[test]
fn live_mcp_folds_into_ui_gesture_without_regrouping_or_rollback() {
    let f = Fixture::new();
    let mut c = f.connection();
    start(&mut c);
    let Reply::Gesture(gesture) = f
        .ui(GestureCall::Begin {
            label: "UI drag".into(),
        })
        .reply
    else {
        panic!()
    };
    add(&mut c, "agent");
    assert!(f.host.kernel.published("test").unwrap().entry.is_some());
    assert_eq!(
        c.dispatch("finish_session", &json!({"commit":false}))
            .unwrap_err()
            .code,
        "revision_conflict"
    );
    assert_eq!(layers(&f), 1);
    f.ui(GestureCall::Commit { gesture });
    let p = f.host.kernel.published("test").unwrap();
    assert_eq!(p.history.entries, 1);
    assert_eq!(p.history.undo_label.as_deref(), Some("UI drag"));
}
#[test]
fn uninterrupted_run_groups_and_disconnect_rolls_back() {
    let f = Fixture::new();
    let mut c = f.connection();
    start(&mut c);
    add(&mut c, "one");
    add(&mut c, "two");
    c.dispatch("finish_session", &json!({"commit":true}))
        .unwrap();
    assert_eq!(f.host.kernel.published("test").unwrap().history.entries, 1);
    start(&mut c);
    add(&mut c, "three");
    c.disconnect().unwrap();
    assert_eq!(layers(&f), 2);
}
#[test]
fn stale_and_interleaved_runs_preserve_foreign_work() {
    let f = Fixture::new();
    let mut c = f.connection();
    start(&mut c);
    f.add_ui();
    assert_eq!(
        c.dispatch(
            "apply_commands",
            &json!({"commands":[{"type":"add_layer","id":"stale","layerType":"solid"}]})
        )
        .unwrap_err()
        .code,
        "revision_conflict"
    );
    c.dispatch("get_project_state", &json!({"indexOnly":true}))
        .unwrap();
    add(&mut c, "agent");
    f.add_ui();
    c.dispatch("get_project_state", &json!({"indexOnly":true}))
        .unwrap();
    assert_eq!(
        c.dispatch("finish_session", &json!({"commit":false}))
            .unwrap_err()
            .code,
        "revision_conflict"
    );
    assert_eq!(layers(&f), 1);
    assert!(
        document(&f.host.kernel.published("test").unwrap())["name"]
            .as_str()
            .unwrap()
            .starts_with("UI rename")
    );
}
#[test]
fn no_op_then_foreign_edit_refreshes_rollback_baseline() {
    let f = Fixture::new();
    let mut c = f.connection();
    start(&mut c);
    c.dispatch(
        "apply_commands",
        &json!({"commands":[{"type":"set_composition","patch":{"name":"Synthetic"}}]}),
    )
    .unwrap();
    f.add_ui();
    c.dispatch("get_project_state", &json!({"indexOnly":true}))
        .unwrap();
    add(&mut c, "agent");
    c.dispatch("finish_session", &json!({"commit":false}))
        .unwrap();
    assert!(
        document(&f.host.kernel.published("test").unwrap())["name"]
            .as_str()
            .unwrap()
            .starts_with("UI rename")
    );
    assert_eq!(layers(&f), 0);
}
#[test]
fn reopened_identity_and_editor_permissions_are_fenced() {
    let f = Fixture::new();
    let mut c = f.connection();
    start(&mut c);
    f.host
        .shell(ShellCall::Close(f.host.current().unwrap()))
        .unwrap();
    f.host
        .open(
            "test".into(),
            SessionSource::Library {
                profile: f.host.profile.clone(),
                project: "test".into(),
            },
        )
        .unwrap();
    // A replaced document retires the run, as on main; it never reaches the new one.
    assert_eq!(
        c.dispatch("get_project_state", &json!({"indexOnly":true}))
            .unwrap_err()
            .message,
        "Call start_session before using Powermove tools."
    );
    let mut c = f.connection();
    c.dispatch(
        "start_session",
        &json!({"prompt":"Inspection","access":"editor"}),
    )
    .unwrap();
    c.dispatch("get_project_state", &json!({"indexOnly":true}))
        .unwrap();
    assert!(
        c.dispatch(
            "apply_commands",
            &json!({"commands":[{"type":"add_layer","layerType":"solid"}]})
        )
        .is_err()
    );
}
#[test]
fn closing_gate_refuses_new_calls_and_export_preserves_the_live_document() {
    let f = Fixture::new();
    let mut c = f.connection();
    start(&mut c);
    add(&mut c, "saved");
    let save = c.dispatch("save_project", &json!({})).unwrap();
    assert!(std::path::Path::new(save["path"].as_str().unwrap()).exists());
    assert!(f.host.kernel.published("test").unwrap().dirty);
    assert!(f.host.kernel.published("test").unwrap().path.is_none());
    let operation = f.host.try_operation().unwrap();
    assert_eq!(
        c.dispatch("get_project_state", &json!({"indexOnly":true}))
            .unwrap_err()
            .code,
        "revision_conflict"
    );
    drop(operation);
    c.dispatch("get_project_state", &json!({"indexOnly":true}))
        .unwrap();
    f.host.closing.store(true, Ordering::Release);
    assert_eq!(
        c.dispatch("get_project_state", &json!({"indexOnly":true}))
            .unwrap_err()
            .code,
        "revision_conflict"
    );
}

#[test]
fn library_tools_and_app_context_use_the_same_native_session() {
    let f = Fixture::new();
    let mut c = f.connection();
    assert!(
        !c.dispatch("list_projects", &json!({})).unwrap()["projects"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let created = c
        .dispatch(
            "create_project",
            &json!({"name":"Created","width":320,"height":180,"duration":2}),
        )
        .unwrap();
    let id = created["projectId"].as_str().unwrap();
    c.dispatch("open_project", &json!({"projectId":id}))
        .unwrap();
    c.dispatch(
        "start_session",
        &json!({"prompt":"App library test","context":"app"}),
    )
    .unwrap();
    c.dispatch("manage_project", &json!({"operation":"list"}))
        .unwrap();
    let duplicate = c
        .dispatch(
            "manage_project",
            &json!({"operation":"duplicate","projectId":id,"name":"Copy"}),
        )
        .unwrap();
    let copy = duplicate["projectId"].as_str().unwrap();
    c.dispatch(
        "manage_project",
        &json!({"operation":"trash","projectId":copy}),
    )
    .unwrap();
    c.dispatch(
        "manage_project",
        &json!({"operation":"restore","projectId":copy}),
    )
    .unwrap();
    assert_eq!(
        c.dispatch("finish_session", &json!({"commit":true}))
            .unwrap()["changed"],
        true
    );
    start(&mut c);
    assert_eq!(
        c.dispatch("get_project_state", &json!({"indexOnly":true}))
            .unwrap()["composition"]["workArea"],
        json!([0, 2])
    );
    c.dispatch(
        "manage_project",
        &json!({"operation":"rename","name":"Renamed"}),
    )
    .unwrap();
    c.dispatch("manage_project", &json!({"operation":"save"}))
        .unwrap();
    c.dispatch("finish_session", &json!({"commit":true}))
        .unwrap();
}
#[test]
fn selection_timeline_strips_and_explicit_rollback_share_publications() {
    let f = Fixture::new();
    let mut c = f.connection();
    start(&mut c);
    add(&mut c, "strip");
    c.dispatch("select_layers", &json!({"layerIds":["strip"]}))
        .unwrap();
    assert_eq!(
        f.host.kernel.published("test").unwrap().selection.primary(),
        Some("strip")
    );
    let timeline = c.dispatch("get_timeline", &json!({})).unwrap();
    assert_eq!(timeline["total"], 1);
    let changed = c
        .dispatch(
            "edit_layer_strips",
            &json!({"operation":"state","layerIds":["strip"],"patch":{"name":"Changed"}}),
        )
        .unwrap();
    assert_eq!(
        changed["strips"]["revision"],
        f.host.kernel.published("test").unwrap().revision()
    );
    c.dispatch("rollback_changes", &json!({})).unwrap();
    assert_eq!(layers(&f), 0);
    c.dispatch("finish_session", &json!({"commit":true}))
        .unwrap();
}
#[test]
fn implemented_edits_keep_mcp_origin_in_durable_history() {
    let f = Fixture::new();
    let mut c = f.connection();
    start(&mut c);
    add(&mut c, "origin");
    c.dispatch("finish_session", &json!({"commit":true}))
        .unwrap();
    f.host.kernel.sync().wait().unwrap();
    let recovery = f.host.kernel.recover("test", None, None).wait().unwrap();
    let pm_kernel::journal::Recovery::Recovered(recovered) = recovery else {
        panic!("Expected a recoverable journal")
    };
    assert_eq!(
        recovered.history.records().last().unwrap().origin,
        Origin::Mcp
    );
}

#[test]
fn live_app_mcp_exports_unique_packed_library_files_without_adopting_a_destination() {
    let f = Fixture::new();
    let mut connection = f.connection();
    start(&mut connection);
    add(&mut connection, "changed");
    let before = f.host.kernel.published("test").unwrap();
    let mut paths = Vec::new();
    for _ in 0..2 {
        let response = connection.dispatch("save_project", &json!({})).unwrap();
        let path = PathBuf::from(response["path"].as_str().unwrap());
        assert_eq!(
            path.parent(),
            Some(f.host.profile.join("exports").as_path())
        );
        let opened = pm_kernel::open_project(&path, Default::default()).unwrap();
        assert_eq!(
            opened.document.to_value(),
            before.snapshot.document.to_value()
        );
        paths.push(path);
        let after = f.host.kernel.published("test").unwrap();
        assert_eq!(after.path, before.path);
        assert_eq!(after.revision(), before.revision());
        assert_eq!(after.dirty, before.dirty);
        assert_eq!(after.history.entries, before.history.entries);
        assert_eq!(after.saving, before.saving);
    }
    assert_ne!(paths[0], paths[1]);
    assert!(f.host.kernel.published("test").unwrap().path.is_none());
    connection
        .dispatch("finish_session", &json!({"commit":true}))
        .unwrap();
}

#[test]
fn live_app_ingress_and_actor_export_keep_authored_utf16_and_source_bytes() {
    let f = Fixture::new();
    let source = f._root.path().join("utf16.pmv");
    let bytes =
        include_bytes!("../../../../../engine/crates/pm-model/tests/fixtures/containers/pmv4.pmv");
    std::fs::write(&source, bytes).unwrap();
    let opened = f
        .host
        .open("utf16".into(), SessionSource::File(source.clone()))
        .unwrap();
    assert_eq!(opened["projectId"], "utf16");
    let current = f.host.current().unwrap();
    let before = f.host.kernel.published(&current.project).unwrap();
    let saved = f._root.path().join("actor-export.pmv");
    f.host
        .kernel
        .prepare_export(current, before.snapshot.doc_id, saved.clone())
        .wait()
        .unwrap()
        .unwrap()
        .run()
        .unwrap();
    let opened = pm_kernel::open_project(&saved, Default::default()).unwrap();
    assert_eq!(
        opened.document.to_value(),
        before.snapshot.document.to_value()
    );
    assert!(
        pm_model::json::to_canonical_string(&opened.document.to_value().unwrap())
            .contains("\\ud800")
    );
    assert_eq!(std::fs::read(source).unwrap(), bytes);
}

#[test]
fn queued_app_mcp_call_cannot_edit_a_reopened_document_with_the_same_project_id() {
    let f = Fixture::new();
    let retired = f.host.kernel.published("test").unwrap().snapshot.doc_id;
    assert!(f.host.kernel.close("test").wait().unwrap());
    f.host.kernel.open("test",OpenSource::Untitled(model(&json!({"id":"test","name":"Replacement","compId":"c","w":320,"h":180,"fps":30,"dur":2,"layers":[],"assets":{},"comps":{}})))).wait().unwrap().unwrap();
    let before = f.host.kernel.published("test").unwrap();
    let mut automation = pm_mcp::Automation::fenced(&f.tools.automation, Some(retired)).unwrap();
    let retired_request = automation.apply_commands(
        "test",
        vec![],
        "Retired request",
        Origin::Mcp,
        before.revision(),
        7,
    );
    assert!(retired_request.is_err());
    drop(automation);
    let after = f.host.kernel.published("test").unwrap();
    assert_eq!(after.revision(), before.revision());
    assert!(after.entry.is_none());
    assert_eq!(
        after.snapshot.document.to_value(),
        before.snapshot.document.to_value()
    );
}

#[test]
fn live_app_named_mcp_save_is_in_place_and_stale_document_saves_are_refused() {
    let f = Fixture::new();
    let source = f._root.path().join("working.pmv");
    f.host
        .save(f.host.current().unwrap(), Some(source.clone()))
        .unwrap();
    let original = std::fs::read(&source).unwrap();
    let mut connection = f.connection();
    start(&mut connection);
    add(&mut connection, "named-edit");
    let before = f.host.kernel.published("test").unwrap();
    assert!(before.dirty);
    for _ in 0..2 {
        let response = connection.dispatch("save_project", &json!({})).unwrap();
        assert_eq!(response["path"], json!(source));
        let after = f.host.kernel.published("test").unwrap();
        assert_eq!(after.path.as_ref(), Some(&source));
        assert_eq!(after.revision(), before.revision());
        assert!(!after.dirty);
        let opened = pm_kernel::open_project(&source, Default::default()).unwrap();
        assert_eq!(
            opened.document.to_value(),
            before.snapshot.document.to_value()
        );
    }
    assert_ne!(std::fs::read(&source).unwrap(), original);
    assert!(!f.host.profile.join("exports").exists());
    let bytes = std::fs::read(&source).unwrap();
    let refused = f
        .host
        .kernel
        .prepare_document_save(f.host.current().unwrap(), before.snapshot.doc_id + 1)
        .wait()
        .unwrap();
    assert!(refused.is_err());
    assert_eq!(std::fs::read(source).unwrap(), bytes);
    assert!(!f.host.kernel.published("test").unwrap().saving);
    connection
        .dispatch("finish_session", &json!({"commit":true}))
        .unwrap();
}

#[test]
fn live_mcp_script_replaces_media_even_when_the_working_file_cannot_be_saved() {
    let f = Fixture::new();
    let _jobs =
        crate::mcp_services::connect_engine(&f.tools, Default::default(), Default::default())
            .unwrap();
    let image = |name: &str, red| {
        let path = f._root.path().join(name);
        let bytes = crate::mcp_services::png(&[red, 40, 60, 255], 1, 1).unwrap();
        std::fs::write(&path, &bytes).unwrap();
        (path, bytes)
    };
    let (first, old) = image("first.png", 20);
    let (next, new) = image("next.png", 200);
    let mut setup = f.connection();
    start(&mut setup);
    let imported = setup
        .dispatch("import_media", &json!({"path":first}))
        .unwrap();
    let asset = imported["assetId"].as_str().unwrap();
    setup
        .dispatch("finish_session", &json!({"commit":true}))
        .unwrap();
    let path = f._root.path().join("working.pmv");
    f.host
        .save(f.host.current().unwrap(), Some(path.clone()))
        .unwrap();
    std::fs::remove_file(first).unwrap();
    let incoming = f._root.path().join("incoming.pmv");
    std::fs::write(&incoming, b"outside version").unwrap();
    std::fs::rename(incoming, &path).unwrap();
    let published = || f.host.kernel.published("test").unwrap();
    assert!(!published().dirty);
    let doc = published().snapshot.doc_id;
    f.add_ui();
    let before = document(&published())["name"].clone();
    assert!(before.as_str().unwrap().starts_with("UI rename"));

    let mut c = f.connection();
    start(&mut c);
    let script = format!(
        "const [item] = await pm.media.list(); await pm.media.replace(item.id, {});",
        json!(next)
    );
    let reply = c.invoke("run_script", json!({"script":script})).unwrap();
    assert_eq!(reply["isError"], false, "{reply}");
    assert!(c.dispatch("save_project", &json!({})).is_err());
    c.dispatch("finish_session", &json!({"commit":true}))
        .unwrap();
    let check = |name: &str, expected: &[u8]| {
        let current = published();
        assert_eq!(current.snapshot.doc_id, doc);
        assert_eq!(document(&current)["name"], before);
        assert!(current.dirty);
        let dest = f._root.path().join(name);
        current.media.get(asset).unwrap().copy_to(&dest).unwrap();
        assert_eq!(std::fs::read(dest).unwrap(), expected);
    };
    check("edited", &new);
    f.ui(HistoryCall::Undo);
    check("undone", &old);
    f.ui(HistoryCall::Redo);
    check("redone", &new);
    let copy = f._root.path().join("copy.pmv");
    f.host
        .save(f.host.current().unwrap(), Some(copy.clone()))
        .unwrap();
    assert!(!published().dirty);
    assert!(pm_kernel::open_project(&copy, Default::default()).is_ok());
    assert_eq!(std::fs::read(path).unwrap(), b"outside version");
}

/// Save two replacements of one model in separate MCP sessions. On the
/// second save, simulate a sync client's metadata write during the check
/// of the previous version, with its size, mtime and bytes unchanged.
#[cfg(target_os = "macos")]
#[test]
fn successive_model_replacements_do_not_report_a_sync_metadata_update_as_another_version() {
    use std::os::unix::{ffi::OsStrExt, fs::MetadataExt};
    use std::sync::atomic::{AtomicBool, Ordering};

    let f = Fixture::new();
    let _jobs =
        crate::mcp_services::connect_engine(&f.tools, Default::default(), Default::default())
            .unwrap();
    let model_path = |n| {
        let file = f._root.path().join(format!("model-{n}.obj"));
        std::fs::write(&file, format!("v 0 0 0\nv {n} 0 0\nv 0 1 0\nf 1 2 3\n")).unwrap();
        file
    };
    let mut setup = f.connection();
    start(&mut setup);
    let imported = setup
        .dispatch("import_media", &json!({"path":model_path(1)}))
        .unwrap();
    let asset = imported["assetId"].as_str().unwrap();
    setup
        .dispatch("finish_session", &json!({"commit":true}))
        .unwrap();
    let path = f._root.path().join("working.pmv");
    f.host
        .save(f.host.current().unwrap(), Some(path.clone()))
        .unwrap();

    for n in [2, 3] {
        let mut c = f.connection();
        start(&mut c);
        let next = model_path(n);
        let script = format!(
            "const [item] = await pm.media.list(); await pm.media.replace(item.id, {});",
            json!(next)
        );
        let reply = c.invoke("run_script", json!({"script":script})).unwrap();
        assert_eq!(reply["isError"], false, "{reply}");
        c.dispatch("finish_session", &json!({"commit":true}))
            .unwrap();

        let prior = path.metadata().unwrap();
        let touched = Arc::new(AtomicBool::new(false));
        let did_touch = touched.clone();
        let _guard = pm_kernel::project_io::watch_whole_reads(
            f._root.path(),
            Arc::new(move |file| {
                if n != 3
                    || !matches!(
                        file.extension().and_then(|e| e.to_str()),
                        Some("tmp" | "aside")
                    )
                    || !file.metadata().is_ok_and(|m| m.ino() == prior.ino())
                    || did_touch.swap(true, Ordering::SeqCst)
                {
                    return;
                }
                let name = std::ffi::CString::new(file.as_os_str().as_bytes()).unwrap();
                // SAFETY: both names are NUL-terminated and the value is one byte.
                let rc = unsafe {
                    libc::setxattr(
                        name.as_ptr(),
                        c"com.powermove.test-sync".as_ptr(),
                        b"1".as_ptr().cast(),
                        1,
                        0,
                        0,
                    )
                };
                assert_eq!(rc, 0);
                assert_eq!(
                    file.metadata().unwrap().modified().unwrap(),
                    prior.modified().unwrap()
                );
            }),
        );
        let kernel = &f.host.kernel;
        let plan = kernel
            .prepare_save(f.host.current().unwrap(), None)
            .wait()
            .unwrap()
            .unwrap();
        let saved = kernel.finish_save(plan.run()).wait().unwrap().unwrap();
        assert_eq!(touched.load(Ordering::SeqCst), n == 3);
        assert!(
            matches!(
                saved,
                ShellReply::Saved {
                    displaced: None,
                    recovery_copy: None,
                    ..
                }
            ),
            "{saved:?}"
        );
        let opened = pm_kernel::open_project(&path, Default::default()).unwrap();
        let copy = f._root.path().join(format!("saved-{n}.obj"));
        opened
            .file
            .media
            .get(asset)
            .unwrap()
            .copy_to(&copy)
            .unwrap();
        assert_eq!(std::fs::read(copy).unwrap(), std::fs::read(next).unwrap());
    }
}

#[test]
fn retired_project_notes_are_unavailable_to_app_agents() {
    let f = Fixture::new();
    let mut c = f.connection();
    start(&mut c);
    for operation in ["list", "add", "update", "remove"] {
        assert!(c.dispatch("project_memory", &json!({"operation":operation})).is_err());
    }
}

#[test]
fn a_recovery_choice_in_the_window_is_named_and_library_reads_still_run() {
    let f = Fixture::new();
    let mut c = f.connection();
    start(&mut c);
    let operation = f.host.try_operation().unwrap();
    f.host.awaiting_recovery(Some("Synthetic".into()));
    let refused = c
        .dispatch("get_project_state", &json!({"indexOnly":true}))
        .unwrap_err();
    assert_eq!(refused.code, "revision_conflict");
    assert!(
        refused.message.contains("“Synthetic” has unsaved work"),
        "{}",
        refused.message
    );
    assert!(refused.message.contains("waiting for someone to choose"));
    c.dispatch("list_projects", &json!({})).unwrap();
    f.host.awaiting_recovery(None);
    drop(operation);
    c.dispatch("get_project_state", &json!({"indexOnly":true}))
        .unwrap();
}

#[test]
fn independent_window_stays_usable_while_another_window_awaits_recovery() {
    let f = Fixture::new();
    let session_b = f.host.current().expect("default project session");
    // Window 1 holds a recovering project; Window 2 holds an independent open project.
    let _rx1 = f.host.attach_window(1);
    let _rx2 = f.host.attach_window(2);
    f.host.bind_window(2, Some(session_b));
    f.host.mark_window_recovering(
        1,
        Some("recovering-ae".into()),
        "Effect + Logo Panel — Cut".into(),
    );

    assert_eq!(f.host.window_recovering("recovering-ae"), Some(1));
    assert_eq!(f.host.window_recovering("unrelated"), None);

    // 1. When Window 1 (the recovering window) is active, default start_session
    //    is refused — even if an ignored `projectId` is smuggled in args.
    f.host.activate_window(1);
    let mut c_a = f.connection();
    let refused_active = c_a
        .dispatch(
            "start_session",
            &json!({"prompt": "blocked", "projectId": "unrelated"}),
        )
        .unwrap_err();
    assert_eq!(refused_active.code, "revision_conflict");
    assert!(
        refused_active
            .message
            .contains("“Effect + Logo Panel — Cut” has unsaved work"),
        "{}",
        refused_active.message
    );

    // 2. Attempting to open or manage the recovering project explicitly is ALWAYS refused.
    let refused_open = c_a
        .dispatch("open_project", &json!({"projectId": "recovering-ae"}))
        .unwrap_err();
    assert_eq!(refused_open.code, "revision_conflict");
    assert!(
        refused_open
            .message
            .contains("“Effect + Logo Panel — Cut” has unsaved work"),
        "{}",
        refused_open.message
    );
    let refused_manage = c_a
        .dispatch(
            "manage_project",
            &json!({"operation": "trash", "projectId": "recovering-ae"}),
        )
        .unwrap_err();
    assert_eq!(refused_manage.code, "revision_conflict");

    // 3. Re-checking across fence acquisition catches a project entering recovery while waiting.
    {
        let held = f.host.try_operation().unwrap();
        let host_clone = f.host.clone();
        let releaser = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(40));
            host_clone.mark_window_recovering(
                1,
                Some("entered-while-waiting".into()),
                "Late Recovery".into(),
            );
            drop(held);
        });
        let err = super::admit_for(
            &f.host,
            "open_project",
            &json!({"projectId": "entered-while-waiting"}),
            None,
            true,
        )
        .err()
        .expect("must reject project that entered recovery during fence wait");
        releaser.join().unwrap();
        assert_eq!(err.code, "revision_conflict");
        assert!(err.message.contains("Late Recovery"), "{}", err.message);
        // Restore Window 1's original recovering project marker.
        f.host.mark_window_recovering(
            1,
            Some("recovering-ae".into()),
            "Effect + Logo Panel — Cut".into(),
        );
    }

    // 4. Independent Window 2 (unrelated open project) starts a session and reads state cleanly.
    f.host.activate_window(2);
    let mut c_b = f.connection();
    start(&mut c_b);
    c_b.dispatch("get_project_state", &json!({"indexOnly": true}))
        .unwrap();

    // 5. Clearing Window 1's recovery restores normal behavior.
    f.host.clear_window_recovering(1);
    assert!(f.host.recovering_error_for(Some("recovering-ae")).is_none());
    assert_eq!(f.host.window_recovering("recovering-ae"), None);
}

#[::core::prelude::v1::test]
fn only_agent_stills_draw_offline_cards() {
    use crate::mcp_services::Capture;
    assert!(Capture::AgentStill.draws_offline_cards());
    assert!(!Capture::ExtensionSnapshot.draws_offline_cards());
    assert!(!Capture::Sheet.draws_offline_cards());
    assert!(
        !Capture::Poster.draws_offline_cards(),
        "a poster draws offline media as nothing"
    );
}

/// Each editor window owns its project. MCP acts in the key window, a project a
/// window already shows stays there, and MCP never closes a window's project
/// underneath it (the window does, once it shows the new one).
#[test]
fn window_jumps_import_completion_keeps_the_key_windows_project() {
    let root = tempfile::tempdir().unwrap();
    let profile = root.path().join("profile");
    let actor = KernelActor::spawn(KernelConfig {
        journal_root: Some(profile.join("journals")),
        ..Default::default()
    });
    attach(&actor.handle(), &profile).unwrap();
    let host = Host::new(actor.handle(), profile);
    let first = host.attach_window(1);
    let second = host.attach_window(2);
    let woke = |rx: &async_channel::Receiver<()>| rx.try_recv().is_ok();
    let project = |id: &str| {
        SessionSource::New(model(
            &json!({"id":id,"name":id,"compId":"c","w":320,"h":180,"fps":30,"dur":2,"bg":"#000000","layers":[],"assets":{},"comps":{}}),
        ))
    };
    // The first window attached is key: MCP's project lands there, and only
    // that window hears about it.
    host.open("alpha".into(), project("alpha")).unwrap();
    // The window takes it (follow_mcp) and shows it.
    let alpha = host.claim_placed(1).expect("alpha in window 1");
    assert!(woke(&first));
    assert!(!woke(&second), "window 2 never follows window 1");
    assert_eq!(host.window_session(2), None);
    // Window 2 opens its own project from its UI: window 1 keeps alpha.
    host.activate_window(2);
    let beta = match host
        .shell(ShellCall::PrepareOpen {
            id: "beta".into(),
            source: project("beta"),
            electron_profile: None,
        })
        .unwrap()
    {
        ShellReply::Opened { session, .. } => session,
        other => panic!("{other:?}"),
    };
    host.bind_window(2, Some(beta.clone()));
    assert!(
        !woke(&first) && !woke(&second),
        "a window's own open notifies nobody"
    );
    assert_eq!(host.window_session(1), Some(alpha.clone()));
    assert_eq!(
        host.current(),
        Some(beta.clone()),
        "MCP means the key window's"
    );
    // A real import finishes in window 1 after window 2 took focus.
    let still = host.profile.join("focus-test.png");
    std::fs::write(&still, crate::mcp_services::png(&[20, 40, 60, 255], 1, 1).unwrap()).unwrap();
    let panels = pm_builtins::Builtins::new(actor.handle(), &alpha.project, || {}).unwrap();
    let outcome = panels
        .import_media(
            actor.handle().published(&alpha.project).unwrap().snapshot.doc_id,
            &host.profile,
            pm_builtins::media_import::ImportRequest {
                paths: vec![still],
                ..Default::default()
            },
            &std::sync::atomic::AtomicBool::new(false),
        )
        .unwrap();
    assert_eq!(outcome.imported, ["focus-test.png"]);
    // The window reports its own session when applying the publication.
    host.bind_window(1, Some(alpha.clone()));
    assert_eq!(host.current(), Some(beta.clone()));
    assert!(!woke(&first) && !woke(&second));
    // Tools find a project in whichever window shows it.
    assert_eq!(host.session_of("alpha"), Some(alpha.clone()));
    // open_project of a project window 1 shows: window 1 becomes MCP's, nothing
    // is replaced anywhere.
    host.open(
        "alpha".into(),
        SessionSource::Library {
            profile: host.profile.clone(),
            project: "alpha".into(),
        },
    )
    .unwrap();
    assert_eq!(host.window_session(2), Some(beta.clone()));
    assert_eq!(host.current(), Some(alpha.clone()));
    assert!(!woke(&first) && !woke(&second));
    // An empty window is preferred over replacing a project.
    let third = host.attach_window(3);
    host.open("delta".into(), project("delta")).unwrap();
    assert!(woke(&third) && !woke(&first) && !woke(&second));
    assert_eq!(host.claim_placed(3).unwrap().project, "delta");
    assert_eq!(
        host.current().unwrap().project,
        "delta",
        "and becomes MCP's"
    );
    // Every window has a project: MCP places it in the key window, which is
    // told, and alpha stays open.
    host.activate_window(1);
    host.open("gamma".into(), project("gamma")).unwrap();
    assert!(woke(&first) && !woke(&second) && !woke(&third));
    assert_eq!(host.window_session(1).unwrap().project, "gamma");
    assert!(
        host.kernel.published("alpha").unwrap().session.is_some(),
        "MCP doesn't close a project a window still shows"
    );
    assert_eq!(host.window_session(2), Some(beta));
    // A closed window's project is no longer anyone's; the one that waited
    // there waits for another window, which is told.
    host.detach_window(1);
    assert_eq!(host.session_of("alpha"), None);
    assert_eq!(host.current().unwrap().project, "gamma");
    assert!(woke(&second) && !woke(&third));
    assert_eq!(host.hand_over(2).unwrap().project, "gamma");
    // Two opens before a window catches up: both stay open and MCP means the
    // later one. The empty window shows the first and is told again, then
    // hands the second over to a window of its own.
    let fourth = host.attach_window(4);
    host.activate_window(4);
    host.open("epsilon".into(), project("epsilon")).unwrap();
    host.open("zeta".into(), project("zeta")).unwrap();
    assert!(woke(&fourth));
    assert!(
        host.kernel
            .published("epsilon")
            .is_some_and(|p| p.session.is_some()),
        "a project waiting for its window stays open"
    );
    assert_eq!(host.current().unwrap().project, "zeta");
    assert_eq!(host.claim_placed(4).unwrap().project, "epsilon");
    assert!(woke(&fourth), "one more waits");
    assert_eq!(host.current().unwrap().project, "zeta");
    assert_eq!(host.hand_over(4).unwrap().project, "zeta");
    assert!(!woke(&fourth));
    // Once taken, a later open leaves it open.
    host.open("eta".into(), project("eta")).unwrap();
    assert!(host.kernel.published("epsilon").unwrap().session.is_some());
    assert_eq!(host.window_session(4).unwrap().project, "eta");
    actor.shutdown();
}
/// A provider run's tool server carries its grant token on connect; the app's
/// own connection hands it to the session, so orchestration acts as that run
/// while it lives, and a revoked or forged token acts as no run.
#[test]
fn a_connection_acts_as_the_run_that_launched_it() {
    struct Recorder(std::sync::Mutex<Vec<Value>>);
    impl pm_mcp::automation::SurfaceHook for Recorder {
        fn call(&self, _: &str, _: Option<&str>, args: &Value) -> pm_mcp::Result<Value> {
            self.0.lock().unwrap().push(args.clone());
            Ok(json!({}))
        }
    }
    let f = Fixture::new();
    let recorder = Arc::new(Recorder(Default::default()));
    {
        let mut automation = f.tools.automation.lock().unwrap();
        automation.surfaces = Some(recorder.clone());
        automation.agent_grants = Some(Arc::new(|token: &str| {
            pm_agents::launch::grants::resolve(token).map(|(run, _)| (run, "project".to_owned()))
        }));
    }
    let mut c = f.connection();
    start(&mut c);
    let refused = c
        .dispatch("orchestrator_capabilities", &json!({}))
        .unwrap_err();
    assert!(
        refused.message.contains("Powermove agent run"),
        "{}",
        refused.message
    );
    let grant = pm_agents::launch::grants::issue_for_workspace(
        "run-9",
        pm_agents::Access::Project,
        None,
        None,
        None,
        None,
    )
    .unwrap();
    let mut c = f.connection();
    pm_mcp::transport::ToolConnection::bind_agent_run(&mut c, grant.token());
    start(&mut c);
    c.dispatch("orchestrator_capabilities", &json!({})).unwrap();
    assert_eq!(recorder.0.lock().unwrap()[0]["agentRunId"], "run-9");
    // The run ended: its token no longer acts as it.
    drop(grant);
    assert!(c.dispatch("orchestrator_capabilities", &json!({})).is_err());
    let mut forged = f.connection();
    pm_mcp::transport::ToolConnection::bind_agent_run(&mut forged, "run-9");
    assert!(
        forged
            .dispatch("start_session", &json!({"prompt":"x"}))
            .is_err()
    );
    assert_eq!(recorder.0.lock().unwrap().len(), 1);
}

/// A project given at launch starts its extensions beside the first job's own
/// call: each extension is mounted once, and both draw with it.
#[test]
fn jobs_at_once_share_one_mount_of_a_v4_extension() {
    let f = Fixture::new();
    for id in ["first-probe", "second-probe"] {
        let folder = f.host.profile.join("extensions").join(id);
        std::fs::create_dir_all(&folder).unwrap();
        let manifest = json!({"id":id,"name":id,"version":"1.0.0","apiVersion":4,"entry":"index.ts"});
        std::fs::write(folder.join("manifest.json"), manifest.to_string()).unwrap();
        std::fs::write(folder.join("index.ts"), format!(
            "export function activate(api){{api.effects.register({{id:'{id}.fx',label:'Probe',group:'Test',params:[],frag:'o=src(v_uv);'}});}}"
        )).unwrap();
    }
    let jobs =
        crate::mcp_services::connect_engine(&f.tools, Default::default(), Default::default())
            .unwrap();
    let published = f.host.kernel.published("test").unwrap();
    let together = std::sync::Barrier::new(4);
    std::thread::scope(|scope| {
        let calls: Vec<_> = (0..4)
            .map(|_| {
                scope.spawn(|| {
                    together.wait();
                    jobs.resources(&published, true, &|| false)
                })
            })
            .collect();
        for call in calls {
            let resources = call.join().unwrap().unwrap();
            for id in ["first-probe.fx", "second-probe.fx"] {
                assert!(resources.definitions.iter().any(|d| d.id.as_str() == id), "{id}");
            }
        }
    });
}

/// No page, viewer or window realm: jobs still use the production extension
/// discovery, saved enable state and isolated Store registration path.
#[test]
fn unwindowed_jobs_pin_enabled_local_and_store_effects() {
    let f = Fixture::new();
    for (id, store, enabled) in [
        ("synthetic-local", false, true),
        ("synthetic-store", true, true),
        ("synthetic-disabled", false, false),
    ] {
        let folder = f.host.profile.join("extensions").join(id);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("manifest.json"),
            json!({
                "id":id,"name":id,"version":"1.0.0","apiVersion":3
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(folder.join("index.ts"), format!(
            "export default function(api){{api.effects.register({{id:'{id}.tint',label:'Tint',group:'Stylize',params:[],frag:'o = vec4(1.0,0.0,0.0,1.0);'}})}}"
        )).unwrap();
        if store {
            std::fs::write(
                folder.join(".powermove-store.json"),
                r#"{"repoId":"synthetic","releaseId":"synthetic"}"#,
            )
            .unwrap();
        }
        if !enabled {
            f.host
                .kernel
                .state_transaction(state::StateTransaction {
                    expected_revision: None,
                    ops: vec![state::StateOp::Extension(state::ExtensionEntry {
                        id: id.into(),
                        installed: true,
                        enabled,
                        version: "1.0.0".into(),
                        source: model(&json!({})),
                    })],
                })
                .wait()
                .unwrap()
                .unwrap();
        }
    }
    let jobs =
        crate::mcp_services::connect_engine(&f.tools, Default::default(), Default::default())
            .unwrap();
    let published = f.host.kernel.published("test").unwrap();
    let first = jobs.resources(&published, true, &|| false).unwrap();
    let ids: std::collections::BTreeSet<_> =
        first.definitions.iter().map(|d| d.id.as_str()).collect();
    assert!(ids.contains("synthetic-local.tint"), "{ids:?}");
    assert!(ids.contains("synthetic-store.tint"), "{ids:?}");
    assert!(!ids.contains("synthetic-disabled.tint"));
    assert_eq!(
        first
            .definitions
            .iter()
            .find(|d| d.id.as_str() == "synthetic-store.tint")
            .unwrap()
            .origin,
        pm_protocol::definitions::DefinitionOrigin::Store
    );
    first.validate().unwrap();
    let entry = f.host.kernel.state().extensions["synthetic-local"].clone();
    f.host
        .kernel
        .state_transaction(state::StateTransaction {
            expected_revision: None,
            ops: vec![state::StateOp::Extension(state::ExtensionEntry {
                enabled: false,
                ..entry.clone()
            })],
        })
        .wait()
        .unwrap()
        .unwrap();
    let disabled = jobs.resources(&published, true, &|| false).unwrap();
    assert!(
        !disabled
            .definitions
            .iter()
            .any(|d| d.id.as_str() == "synthetic-local.tint")
    );
    assert!(
        first
            .definitions
            .iter()
            .any(|d| d.id.as_str() == "synthetic-local.tint")
    );
    f.host
        .kernel
        .state_transaction(state::StateTransaction {
            expected_revision: None,
            ops: vec![state::StateOp::Extension(entry)],
        })
        .wait()
        .unwrap()
        .unwrap();
    // Pins are immutable and the next request reuses the running host.
    assert_eq!(
        first.definitions,
        jobs.resources(&published, true, &|| false)
            .unwrap()
            .definitions
    );
    let window = Arc::new(pm_engine_service::resources::ResourceSnapshot {
        generation: 99,
        definitions: first.definitions.clone(),
        unavailable: first.unavailable.clone(),
        ..Default::default()
    });
    crate::mcp_services::set_resources(published.snapshot.doc_id, Some(window.clone()));
    assert!(Arc::ptr_eq(
        &window,
        &jobs.resources(&published, true, &|| false).unwrap()
    ));
    crate::mcp_services::set_resources(published.snapshot.doc_id, None);
    assert_eq!(
        first.definitions,
        jobs.resources(&published, true, &|| false)
            .unwrap()
            .definitions
    );
}

/// A job of a project no window has open stops waiting for its extensions
/// when it is cancelled (Background Tasks, a stopped capture), at once.
#[test]
fn a_cancelled_job_without_a_window_stops_waiting_for_its_extensions() {
    let f = Fixture::new();
    let folder = f.host.profile.join("extensions/synthetic-slow");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        folder.join("manifest.json"),
        json!({"id":"synthetic-slow","name":"Slow","version":"1.0.0","apiVersion":3}).to_string(),
    )
    .unwrap();
    std::fs::write(
        folder.join("index.ts"),
        "export default async function(){await new Promise(r=>setTimeout(r,8000))}",
    )
    .unwrap();
    let jobs =
        crate::mcp_services::connect_engine(&f.tools, Default::default(), Default::default())
            .unwrap();
    let published = f.host.kernel.published("test").unwrap();
    let started = std::time::Instant::now();
    let cancelled = || started.elapsed() > std::time::Duration::from_millis(400);
    let answer = jobs.resources(&published, true, &cancelled);
    assert!(
        answer.is_err(),
        "a cancelled wait answers with no definitions"
    );
    assert!(
        started.elapsed() < std::time::Duration::from_secs(4),
        "the cancel was honoured after {:?}",
        started.elapsed()
    );
}
/// The window's commands are served beside the pinned catalog (which keeps
/// its identity): list_commands and run_command reach the attached project's
/// window, and run_command counts as one of the run's edits.
#[test]
fn run_command_and_list_commands_reach_the_projects_window() {
    type Calls = std::sync::Mutex<Vec<(String, Option<String>, Value)>>;
    struct Recorder(Calls);
    impl pm_mcp::automation::SurfaceHook for Recorder {
        fn call(&self, tool: &str, project: Option<&str>, args: &Value) -> pm_mcp::Result<Value> {
            self.0
                .lock()
                .unwrap()
                .push((tool.into(), project.map(str::to_owned), args.clone()));
            Ok(json!({"ran": true}))
        }
    }
    let f = Fixture::new();
    let recorder = Arc::new(Recorder(Default::default()));
    f.tools.automation.lock().unwrap().surfaces = Some(recorder.clone());
    let mut c = f.connection();
    let listed: Vec<String> = pm_mcp::transport::ToolConnection::list(&mut c)
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str().map(str::to_owned))
        .collect();
    // Scripts reach them (pm.commands); agents aren't listed them.
    assert!(listed.contains(&"run_script".into()) && !listed.contains(&"run_command".into()));
    assert!(
        pm_mcp::catalog::tools()
            .iter()
            .all(|t| t["name"] != "run_command"),
        "the pinned catalog is unchanged"
    );
    assert!(pm_mcp::catalog::names().contains(&"run_command".into()));
    start(&mut c);
    c.dispatch("list_commands", &json!({"query": "ripple"}))
        .unwrap();
    c.dispatch(
        "run_command",
        &json!({"command": "slipLayers", "args": [-1]}),
    )
    .unwrap();
    assert!(
        c.dispatch("run_command", &json!({})).is_err(),
        "a command is required"
    );
    assert!(
        c.dispatch("run_command", &json!({"command": "play", "extra": 1}))
            .is_err()
    );
    let calls = recorder.0.lock().unwrap();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].0, "list_commands");
    assert_eq!(calls[1].0, "run_command");
    assert_eq!(calls[1].1.as_deref(), Some("test"), "the session's project");
    assert_eq!(calls[1].2["args"], json!([-1]));
}
/// Acceptance runs 24 and 27 (PM-454): a new project made from a tab while
/// another tab's open held the fence (waiting on its recovery question) was
/// dropped and its tab stayed Home. The adopting window now waits for the
/// fence and takes it the moment the other open lets go.
#[gpui::test]
async fn a_new_tabs_project_waits_for_the_fence_instead_of_being_dropped(
    cx: &mut gpui::TestAppContext,
) {
    cx.executor().allow_parking();
    let root = tempfile::tempdir().unwrap();
    let profile = root.path().join("profile");
    let actor = KernelActor::spawn(KernelConfig {
        journal_root: Some(profile.join("journals")),
        ..Default::default()
    });
    attach(&actor.handle(), &profile).unwrap();
    let host = Host::new(actor.handle(), profile);
    let recovering = host.try_operation().expect("the other tab's open holds it");
    let executor = cx.executor();
    let waiting = {
        let host = host.clone();
        let executor = executor.clone();
        cx.background_executor
            .spawn(async move { take_fence(&host, &executor).await })
    };
    executor.advance_clock(std::time::Duration::from_millis(500));
    cx.run_until_parked();
    assert!(host.operation_in_progress());
    drop(recovering);
    assert!(!host.operation_in_progress(), "released for a moment");
    executor.advance_clock(std::time::Duration::from_millis(100));
    let taken = waiting.await;
    assert!(host.operation_in_progress(), "now the new tab's open holds it");
    drop(taken);
    assert!(!host.operation_in_progress());
}

/// MCP saves use the headless host, even when the UI project has no file.
#[test]
fn first_save_mcp_never_requires_a_window_or_panel() {
    let fixture = Fixture::new();
    let mut connection = fixture.connection();
    start(&mut connection);
    add(&mut connection, "agent-save");
    assert!(
        fixture
            .host
            .kernel
            .published("test")
            .unwrap()
            .path
            .is_none()
    );
    let first = connection.dispatch("save_project", &json!({})).unwrap();
    let path = std::path::Path::new(first["path"].as_str().unwrap());
    assert!(path.is_file());
    assert!(path.starts_with(&fixture.host.profile));
    let again = connection.dispatch("save_project", &json!({})).unwrap();
    assert_ne!(first["path"], again["path"]);
    assert!(
        fixture
            .host
            .kernel
            .published("test")
            .unwrap()
            .path
            .is_none()
    );
    assert!(!fixture.host.profile.join("document-folders").exists());
}

/// Publication's throwaway activation is not the live project registry. This
/// starts with no extension host and immediately applies the published effect.
#[test]
fn headless_publication_loads_effect_before_first_add_effect() {
    let f = Fixture::new();
    let jobs =
        crate::mcp_services::connect_engine(&f.tools, Default::default(), Default::default())
            .unwrap();
    let mut connection = f.connection();
    let started = connection
        .dispatch(
            "start_session",
            &json!({"prompt":"Synthetic effect proof","includeExtensionStaging":true}),
        )
        .unwrap();
    connection.dispatch("apply_commands", &json!({"commands":[{
        "type":"add_layer", "id":"plate", "layerType":"solid", "content":{"color":"#FF0000","w":320,"h":180}, "name":"Probe plate"
    }]})).unwrap();
    let stage = std::path::PathBuf::from(started["stagingDirectory"].as_str().unwrap());
    let folder = stage.join("cps-probe");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("manifest.json"), json!({"id":"cps-probe","name":"Probe","version":"1.0.0","apiVersion":3,"entry":"index.ts","contributes":["effects"]}).to_string()).unwrap();
    std::fs::write(folder.join("index.ts"), "export default function(api){api.effects.register({id:'cps-probe.fx',label:'Probe',group:'Test',params:[{k:'amount',label:'Amount',min:0,max:1,def:0.5}],frag:'o=src(v_uv)*u_amount;'})}").unwrap();
    connection
        .dispatch(
            "publish_extensions",
            &json!({"extensions":[{"id":"cps-probe","action":"created","summary":"Synthetic effect regression"}]}),
        )
        .unwrap();
    let registered = || {
        let state = f.host.kernel.state();
        state.registries["effects"].iter().filter(|e| e.id == "cps-probe.fx").count()
    };
    // The health read after publishing loads the effect, and its first use
    // takes that one: it is never registered twice.
    assert_eq!(registered(), 1, "after publishing");
    connection
        .dispatch(
            "apply_commands",
            &json!({"commands":[{"type":"add_effect","target":"plate","effect":"cps-probe.fx"}]}),
        )
        .unwrap();
    assert!(
        f.host
            .kernel
            .state()
            .provider("effects", "cps-probe.fx")
            .is_some()
    );
    let saved = document(&f.host.kernel.published("test").unwrap());
    assert_eq!(saved["layers"][0]["fx"][0]["type"], "cps-probe.fx");
    assert_eq!(saved["layers"][0]["fx"][0]["p"]["amount"]["v"], 0.5);
    let exported = connection.dispatch("save_project", &json!({})).unwrap();
    connection
        .dispatch("finish_session", &json!({"commit":true}))
        .unwrap();
    let proof = tempfile::tempdir().unwrap();
    std::fs::copy(
        exported["path"].as_str().unwrap(),
        proof.path().join("saved.pmv"),
    )
    .unwrap();
    let live = f.host.profile.join("extensions/cps-probe");
    for name in ["manifest.json", "index.ts"] {
        std::fs::copy(live.join(name), proof.path().join(name)).unwrap();
    }
    // A new test process has no loaded realm, GPU programs, or live registry.
    for mode in [
        "windowless",
        "windowed-handoff",
        "windowed-pending",
        "removed",
    ] {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "mcp::tests::extension_effect_reopen_child",
                "--nocapture",
            ])
            .env("PM_EXTENSION_REOPEN_PROOF", proof.path())
            .env("PM_EXTENSION_REOPEN_MODE", mode)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{mode}: {}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
    drop(connection);
    drop(jobs);
}

#[test]
fn extension_effect_reopen_child() {
    let Some(root) = std::env::var_os("PM_EXTENSION_REOPEN_PROOF") else {
        return;
    };
    let root = std::path::PathBuf::from(root);
    let mode = std::env::var("PM_EXTENSION_REOPEN_MODE").unwrap();
    let f = Fixture::new();
    if mode != "removed" {
        let folder = f.host.profile.join("extensions/cps-probe");
        std::fs::create_dir_all(&folder).unwrap();
        for name in ["manifest.json", "index.ts"] {
            std::fs::copy(root.join(name), folder.join(name)).unwrap();
        }
    }
    f.host
        .open(
            "restored".into(),
            SessionSource::File(root.join("saved.pmv")),
        )
        .unwrap();
    let published = f.host.kernel.published("restored").unwrap();
    let before = document(&published)["layers"][0]["fx"].clone();
    assert_eq!(before[0]["type"], "cps-probe.fx");
    let jobs =
        crate::mcp_services::connect_engine(&f.tools, Default::default(), Default::default())
            .unwrap();
    let mut window_host = None;
    if mode.starts_with("windowed-") {
        // A window's owner starts before the UI publishes its next resource
        // pin. Deliberately leave an old ready pin to guard that exact race.
        window_host = Some(pm_compat_runner::host::ExtensionHost::start(
            pm_compat_runner::host::HostConfig {
                kernel: f.host.kernel.clone(),
                project: "restored".into(),
                roots: crate::extensions::roots(&f.host.profile),
                cache: f.host.profile.join("window-extension-cache"),
                owner: None,
                text: None,
                frames: None,
                rasters: None,
                clipboard: None,
                vars: None,
                wake: Arc::new(|| {}),
            },
        ));
        crate::mcp_services::set_resources(
            published.snapshot.doc_id,
            Some(Arc::new(pm_engine_service::resources::ResourceSnapshot {
                generation: 1,
                pending: mode == "windowed-pending",
                ..Default::default()
            })),
        );
    }
    // This is the first render's resource request, with no prior effect edit.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    let resources = jobs
        .resources(&published, true, &|| std::time::Instant::now() >= deadline)
        .unwrap();
    if mode.starts_with("windowed-") {
        assert!(
            resources
                .definitions
                .iter()
                .any(|d| d.id.as_str() == "cps-probe.fx")
        );
        assert!(
            resources.generation > 1,
            "the stale ready pin was refreshed"
        );
    }
    let mut renderer = pm_render::Renderer::headless().unwrap();
    renderer.set_bypass_missing_effects(true);
    assert!(
        renderer
            .set_document_effects(&published.snapshot.document, &resources.definitions)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        renderer
            .missing_effects()
            .iter()
            .any(|e| e.effect == "cps-probe.fx"),
        mode == "removed"
    );
    let request = pm_render::RenderRequest::sized(
        pm_protocol::common::Size::new(32, 18),
        pm_protocol::color::Precision::Float16,
    );
    let frame = renderer
        .render(
            &published.snapshot.document,
            "c",
            pm_protocol::common::Ticks::new(0).unwrap(),
            &request,
            &pm_render::MapResolver::default(),
        )
        .unwrap();
    assert!(frame.failures.is_empty(), "{:?}", frame.failures);
    let effected = renderer.read_rgba(&frame).unwrap();
    let mut plain = document(&published);
    plain["layers"][0]["fx"] = json!([]);
    let plain = pm_model::Document::new(Some(model(&plain)), 1);
    let frame = renderer
        .render(
            &plain,
            "c",
            pm_protocol::common::Ticks::new(0).unwrap(),
            &request,
            &pm_render::MapResolver::default(),
        )
        .unwrap();
    let plain = renderer.read_rgba(&frame).unwrap();
    let difference = effected
        .iter()
        .zip(&plain)
        .map(|(a, b)| (a - b).abs())
        .fold(0f32, f32::max);
    if mode == "removed" {
        assert!(
            difference < 0.002,
            "missing effect must bypass: {difference}"
        );
    } else {
        assert!(
            difference > 0.05,
            "first frame must apply saved effect: {difference}"
        );
    }
    assert_eq!(
        before,
        document(&f.host.kernel.published("restored").unwrap())["layers"][0]["fx"]
    );
    crate::mcp_services::set_resources(published.snapshot.doc_id, None);
    drop(window_host);
    drop(jobs);
}

#[test]
fn headless_v4_publication_registers_effects_in_the_live_catalog() {
    let f = Fixture::new();
    let jobs =
        crate::mcp_services::connect_engine(&f.tools, Default::default(), Default::default())
            .unwrap();
    let mut connection = f.connection();
    let started = connection
        .dispatch(
            "start_session",
            &json!({"prompt":"Synthetic native effect","includeExtensionStaging":true}),
        )
        .unwrap();
    add(&mut connection, "plate");
    let folder = std::path::PathBuf::from(started["stagingDirectory"].as_str().unwrap())
        .join("native-probe");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("manifest.json"), json!({"id":"native-probe","name":"Native Probe","version":"1.0.0","apiVersion":4,"entry":"index.ts","contributes":["effects"]}).to_string()).unwrap();
    std::fs::write(folder.join("index.ts"), "export async function mount(env){ env.effects.register({id:'native-probe.fx',label:'Native Probe',group:'Test',params:[{k:'amount',label:'Amount',min:0,max:1,def:0.5}],frag:'o=src(v_uv)*u_amount;'}); const root=env.root(); await root.render(null); return {root,dispose:()=>root.dispose()}; }").unwrap();
    connection
        .dispatch(
            "publish_extensions",
            &json!({"extensions":[{"id":"native-probe","action":"created","summary":"Synthetic native effect regression"}]}),
        )
        .unwrap();
    connection.dispatch("apply_commands", &json!({"commands":[{"type":"add_effect","target":"plate","effect":"native-probe.fx"}]})).unwrap();
    let published = f.host.kernel.published("test").unwrap();
    let resources = jobs.resources(&published, true, &|| false).unwrap();
    assert!(
        resources
            .definitions
            .iter()
            .any(|d| d.id.as_str() == "native-probe.fx")
    );
    let mut renderer = pm_render::Renderer::headless().unwrap();
    assert!(
        renderer
            .set_document_effects(&published.snapshot.document, &resources.definitions)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        document(&published)["layers"][0]["fx"][0]["type"],
        "native-probe.fx"
    );
    connection
        .dispatch("finish_session", &json!({"commit":true}))
        .unwrap();
    drop(connection);
    drop(jobs);
}

#[test]
fn agent_completion_bookkeeping_reuses_the_callers_operation_guard() {
    let fixture = Fixture::new();
    let guard = fixture.host.try_operation().unwrap();
    super::completion_on(
        &fixture.host,
        &fixture.tools.automation,
        "begin",
        "test",
        "run",
        &json!({"threadId":"thread"}),
    )
    .unwrap();
    super::completion_on(
        &fixture.host,
        &fixture.tools.automation,
        "bindChild",
        "test",
        "child",
        &json!({"rootRunId":"run"}),
    )
    .unwrap();
    let report = super::completion_on(
        &fixture.host,
        &fixture.tools.automation,
        "verify",
        "test",
        "run",
        &json!({}),
    )
    .unwrap();
    assert_eq!(report["changed"], false);
    assert!(fixture.host.operation_in_progress());
    let error = super::completion_on(
        &fixture.host,
        &fixture.tools.automation,
        "undo",
        "test",
        "run",
        &report,
    )
    .unwrap_err();
    assert!(error.contains("project is changing"));
    super::completion_on(
        &fixture.host,
        &fixture.tools.automation,
        "keep",
        "test",
        "run",
        &report,
    )
    .unwrap();
    assert!(
        fixture.host.operation_in_progress(),
        "bookkeeping must not release the caller's lease"
    );
    drop(guard);
    assert!(!fixture.host.operation_in_progress());
}

#[test]
fn agent_native_plan_preserves_a_concurrent_editors_history_group() {
    let fixture = Fixture::new();
    super::completion_on(
        &fixture.host,
        &fixture.tools.automation,
        "begin",
        "test",
        "run",
        &json!({}),
    )
    .unwrap();
    let editor = Caller::realm(42, 1, Origin::Agent);
    fixture
        .host
        .kernel
        .call_blocking(
            "test",
            Request::new(
                editor,
                HistoryCall::Begin {
                    label: "Independent editor gesture".into(),
                },
            ),
        )
        .unwrap();
    let revision = fixture.host.kernel.published("test").unwrap().revision();
    let result=super::completion_on(&fixture.host,&fixture.tools.automation,"apply","test","run",&json!({"revision":revision,"commands":[{"type":"add_layer","id":"agent","layerType":"solid"}]})).unwrap();
    assert_eq!(result["changed"], true);
    assert!(
        result["verificationError"]
            .as_str()
            .unwrap()
            .contains("alongside other edits")
    );
    fixture
        .host
        .kernel
        .call_blocking(
            "test",
            Request::new(editor, HistoryCall::Commit { label: None }),
        )
        .unwrap();
    let before = document(&fixture.host.kernel.published("test").unwrap());
    assert_eq!(before["layers"].as_array().unwrap().len(), 1);
    assert!(
        super::completion_on(
            &fixture.host,
            &fixture.tools.automation,
            "undo",
            "test",
            "run",
            &result
        )
        .unwrap_err()
        .contains("Other edits")
    );
    assert_eq!(
        document(&fixture.host.kernel.published("test").unwrap()),
        before
    );
}

#[test]
fn aero_repairs_a_compile_error_and_loads_the_published_extension() {
    use pm_agents::{
        Access, Event, Provider, RunResult,
        aero::{self, Model, Options, Reply},
        launch::Request as Launch,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    let fixture = Fixture::new();
    {
        let mut session = fixture.connection();
        start(&mut session);
        session.dispatch("apply_commands", &json!({"commands":[
            {"type":"add_layer","id":"plate","name":"Plate","layerType":"solid","from":0,"duration":2}
        ]})).unwrap();
        session
            .dispatch("finish_session", &json!({"commit":true}))
            .unwrap();
    }
    // Project frames need the app binary as the engine worker (libtest cannot
    // serve --engine-job): lane runs pass it as PM_TIMELINE_ENGINE_WORKER.
    let worker = std::env::var_os("PM_TIMELINE_ENGINE_WORKER");
    let jobs = match &worker {
        Some(worker) => crate::mcp_services::connect_engine_with_executable(
            &fixture.tools,
            Default::default(),
            Default::default(),
            worker.into(),
        ),
        None => crate::mcp_services::connect_engine(
            &fixture.tools,
            Default::default(),
            Default::default(),
        ),
    }
    .unwrap();
    let frames = worker.is_some();
    /// The person's window, for the look every run takes after it changes the
    /// interface (publishing an extension counts).
    struct Window;
    impl pm_mcp::automation::SurfaceHook for Window {
        fn call(&self, tool: &str, _: Option<&str>, args: &Value) -> pm_mcp::Result<Value> {
            if tool != "capture_panel" || args["panelId"] != "window" {
                return Err(pm_mcp::Error::unavailable(tool));
            }
            let png = crate::mcp_services::png(&[40, 40, 40, 255], 1, 1).unwrap();
            Ok(json!([{"type":"image","data":crate::mcp_services::base64(&png),"mimeType":"image/png"}]))
        }
    }
    fixture.tools.automation.lock().unwrap().surfaces = Some(Arc::new(Window));
    let scope = fixture.host.profile.join("aero/sessions/extension");
    let host = fixture.tools.automation.clone();
    let source = include_str!("../../../js/compat/api-pack/samples/gradient-tint/index.ts");
    let manifest = include_str!("../../../js/compat/api-pack/samples/gradient-tint/manifest.json");
    let step = AtomicUsize::new(0);
    let revisions = host.clone();
    let model = Model::fake(move |request| {
        let tool = |name: &str, op: &str, args: Value| Reply::Tool {
            name: name.into(),
            args: json!({"op":op,"args":args}),
        };
        let text = String::from_utf8_lossy(request);
        match step.fetch_add(1, Ordering::Relaxed) {
            0 => tool(
                "files",
                "write",
                json!({"path":"gradient-tint/manifest.json","text":manifest}),
            ),
            1 => tool(
                "files",
                "write",
                json!({"path":"gradient-tint/index.ts","text":"const valid = 1;\nexport default function ( {"}),
            ),
            2 => tool("files", "check", json!({"id":"gradient-tint"})),
            3 => {
                assert!(String::from_utf8_lossy(request).contains("index.ts:2:"));
                tool(
                    "files",
                    "write",
                    json!({"path":"gradient-tint/index.ts","text":source}),
                )
            }
            4 => tool("files", "check", json!({"id":"gradient-tint"})),
            5 => tool(
                "script",
                "run",
                json!({"script":"return await pm.extensions.publish({ extensions: [{ id: \"gradient-tint\", action: \"created\", summary: \"Gradient tint effect\" }] });"}),
            ),
            6 => {
                // The publish probe rendered the effect over a reference clip.
                assert!(text.contains(r#"\"changed\":true"#), "{text}");
                assert!(text.contains(r#"\"nan\":false"#) && text.contains(r#"\"black\":false"#));
                let revision = revisions.lock().unwrap().revision("test").unwrap();
                // The just-published effect is in the script's typed registry.
                Reply::Tool {
                    name: "script".into(),
                    args: json!({"op":"run","revision":revision,
                    "args":{"script":"await pm.effects.add(pm.ids.layer(\"plate\"), \"gradient-tint.effect\", {});"}}),
                }
            }
            7 => tool("look", "window", json!({})),
            8 if frames => tool("look", "frames", json!({"times":[0.5],"width":160})),
            9 if frames => {
                assert!(text.contains("from look frames"), "{text}");
                Reply::Text("Published the repaired gradient tint.".into())
            }
            _ => Reply::Text("Published the repaired gradient tint.".into()),
        }
    });
    let report: aero::Report = Arc::new(|_| {});
    let handle = aero::start(
        Launch {
            run: "extension".into(),
            prompt: "Make a gradient tint effect.".into(),
            provider: Provider::Aero,
            model: None,
            effort: None,
            access: Access::Project,
            approval: Default::default(),
            computer_consent: false,
            workspace: scope.clone(),
            images: Vec::new(),
            role: None,
            files: Vec::new(),
            project: Some("test".into()),
        },
        "extension".into(),
        scope,
        Options {
            model,
            wall: Duration::from_secs(45),
            report: Some(report),
            ..Options::development()
        },
        move |scope| {
            pm_mcp::session::aero_tools::Tools::open(
                host,
                "test",
                None,
                scope,
                Access::Project,
                None,
            )
            .map(|tools| Box::new(tools) as Box<dyn aero::Session>)
            .map_err(|e| e.to_string())
        },
    );
    let deadline = Instant::now() + Duration::from_secs(50);
    let result = loop {
        match handle.try_event() {
            Ok(Event::Completed { result, .. }) => break result,
            Ok(Event::Trace { value, .. }) if value["kind"] == "tool-end" => eprintln!("{value}"),
            Ok(_) | Err(std::sync::mpsc::TryRecvError::Empty) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(5))
            }
            event => panic!("Aero did not complete: {event:?}"),
        }
    };
    assert_eq!(
        result,
        RunResult::success(
            "Published the repaired gradient tint.".into(),
            Access::Project
        )
    );
    let published = fixture.host.kernel.published("test").unwrap();
    let resources = jobs.resources(&published, true, &|| false).unwrap();
    assert!(
        resources
            .definitions
            .iter()
            .any(|d| d.id.as_str() == "gradient-tint.effect")
    );
    let document = fixture
        .tools
        .automation
        .lock()
        .unwrap()
        .read_document("test")
        .unwrap();
    let plate = document["layers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|layer| layer["id"] == "plate")
        .cloned()
        .unwrap();
    assert_eq!(plate["fx"][0]["type"], "gradient-tint.effect", "{plate}");
    // The eval host attributes the registration to the extension that made it.
    let (engine, view) = {
        let host = fixture.tools.automation.lock().unwrap();
        (host.engine.clone().unwrap(), host.view("test").unwrap())
    };
    let registrations = engine
        .eval_registrations("test", view.document, view.revision)
        .unwrap();
    assert!(
        registrations["registeredEffects"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["id"] == "gradient-tint.effect" && row["extension"] == "gradient-tint"),
        "{registrations}"
    );
    drop(handle);
    drop(jobs);
}

/// "Colour grade my footage to make it more cinematic" through Aero's real
/// path (its drive loop, its tools, the app's tool host and renderer), with
/// the calls a capable model makes knowing only Aero's descriptions and
/// errors: find the grading effects, preview one on the footage, add Color
/// Wheels and Color Curves, adjust, look and check. No call fails (an owner's
/// turn failed eight: guessed effect ids and a string backdrop). Lane runs
/// pass the app binary as PM_TIMELINE_ENGINE_WORKER for project frames, and
/// PM_COLOUR_GRADE_STILLS for a folder to keep before/after stills in.
#[test]
fn aero_colour_grades_footage_with_no_failed_call() {
    use base64::Engine as _;
    use pm_agents::{
        Access, Event, Provider, RunResult,
        aero::{self, Model, Options, Reply},
        launch::Request as Launch,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    let fixture = Fixture::new();
    let worker = std::env::var_os("PM_TIMELINE_ENGINE_WORKER");
    let jobs = match &worker {
        Some(worker) => crate::mcp_services::connect_engine_with_executable(
            &fixture.tools,
            Default::default(),
            Default::default(),
            worker.into(),
        ),
        None => crate::mcp_services::connect_engine(
            &fixture.tools,
            Default::default(),
            Default::default(),
        ),
    }
    .unwrap();
    let frames = worker.is_some();
    let clip = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../engine/fixtures/h264-aac.mp4")
        .canonicalize()
        .unwrap();
    {
        let mut session = fixture.connection();
        start(&mut session);
        session
            .dispatch(
                "import_media_to_timeline",
                &json!({"path":clip.to_str().unwrap(),"at":0}),
            )
            .unwrap();
        session
            .dispatch("finish_session", &json!({"commit":true}))
            .unwrap();
    }
    let footage = fixture
        .tools
        .automation
        .lock()
        .unwrap()
        .read_document("test")
        .unwrap()["layers"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let still = |name: &str| {
        let Some(folder) = std::env::var_os("PM_COLOUR_GRADE_STILLS").filter(|_| frames) else {
            return;
        };
        let out = fixture
            .tools
            .automation
            .lock()
            .unwrap()
            .render("test", &json!({"times":[0.5],"width":640}))
            .unwrap();
        let png = base64::engine::general_purpose::STANDARD
            .decode(&out.images[0].data)
            .unwrap();
        std::fs::write(std::path::Path::new(&folder).join(name), png).unwrap();
    };
    still("before.png");

    let scope = fixture.host.profile.join("aero/sessions/grade");
    let host = fixture.tools.automation.clone();
    let revisions = host.clone();
    let step = AtomicUsize::new(0);
    let layer = footage.clone();
    let model = Model::fake(move |request| {
        let tool = |name: &str, op: &str, args: Value| Reply::Tool {
            name: name.into(),
            args: json!({"op":op,"args":args}),
        };
        let script = |source: String| Reply::Tool {
            name: "script".into(),
            args: json!({"op":"run",
                "revision":revisions.lock().unwrap().revision("test").unwrap(),"args":{"script":source}}),
        };
        let text = String::from_utf8_lossy(request);
        let lab = json!({"effectId":"colorWheels","width":320,"height":180,
            "backdrop":{"type":"composition","compositionId":"c","time":0.5},
            "parameterSets":[{},
                {"temperature":12,"contrast":18,"saturation":88,"liftBlue":0.04,"gainRed":1.06},
                {"temperature":20,"contrast":28,"saturation":80,"liftBlue":0.06,"gainRed":1.1}]});
        let mut i = step.fetch_add(1, Ordering::Relaxed);
        if !frames && i >= 3 {
            // No project frames in a plain test run: skip the looks.
            i += 2;
        }
        if !frames && i >= 7 {
            i += 1;
        }
        match i {
            0 => tool("script", "types", json!({"types":["overview"]})),
            1 => tool("script", "run", json!({"script":"return pm.color.list().map((e) => e.id);"})),
            2 => {
                assert!(
                    text.contains("colorWheels") && text.contains("colorCurves"),
                    "{text}"
                );
                tool("script", "types", json!({"types":["effect:colorWheels"]}))
            }
            3 => tool("look", "frames", json!({"times":[0.5],"width":320})),
            4 => tool("look", "effect_lab", lab.clone()),
            5 => script(format!(
                "const clip = pm.ids.layer({});\n\
                 const wheels = await pm.effects.add(clip, \"colorWheels\", {{ temperature: 12, contrast: 18, saturation: 88, liftBlue: 0.04, gainRed: 1.06 }});\n\
                 const curves = await pm.effects.add(clip, \"colorCurves\", {{ count: 4, x1: 0.25, y1: 0.2, x2: 0.75, y2: 0.82, x3: 1, y3: 1 }});\n\
                 return [wheels.id, curves.id];",
                json!(layer)
            )),
            6 => {
                // The script's reply named the effect ids it added.
                let document = revisions.lock().unwrap().read_document("test").unwrap();
                let fx = document["layers"][0]["fx"][0]["id"]
                    .as_str()
                    .unwrap()
                    .to_owned();
                assert!(text.contains(&fx), "the script's reply names {fx}");
                script(format!(
                    "const [wheels] = await pm.effects.get(pm.ids.layer({}), \"colorWheels\");\nawait wheels.set({{ saturation: 92 }});",
                    json!(layer)
                ))
            }
            7 => tool("look", "frames", json!({"times":[0.5],"width":320})),
            8 => tool("script", "run", json!({"script":"return await pm.project.check();"})),
            _ => Reply::Text("Graded the footage with Color Wheels and an S-curve.".into()),
        }
    });
    let report: aero::Report = Arc::new(|_| {});
    let handle = aero::start(
        Launch {
            run: "grade".into(),
            prompt: "Colour grade my footage to make it more cinematic.".into(),
            provider: Provider::Aero,
            model: None,
            effort: None,
            access: Access::Project,
            approval: Default::default(),
            computer_consent: false,
            workspace: scope.clone(),
            images: Vec::new(),
            role: None,
            files: Vec::new(),
            project: Some("test".into()),
        },
        "grade".into(),
        scope,
        Options {
            model,
            wall: Duration::from_secs(90),
            report: Some(report),
            ..Options::development()
        },
        move |scope| {
            pm_mcp::session::aero_tools::Tools::open(
                host,
                "test",
                None,
                scope,
                Access::Project,
                None,
            )
            .map(|tools| Box::new(tools) as Box<dyn aero::Session>)
            .map_err(|e| e.to_string())
        },
    );
    let deadline = Instant::now() + Duration::from_secs(100);
    let mut labels = Vec::new();
    let mut failed = Vec::new();
    let result = loop {
        match handle.try_event() {
            Ok(Event::Completed { result, .. }) => break result,
            Ok(Event::Trace { value, .. }) if value["kind"] == "tool-start" => {
                labels.push(value["label"].as_str().unwrap_or_default().to_owned())
            }
            Ok(Event::Trace { value, .. }) if value["kind"] == "tool-end" => {
                eprintln!("{value}");
                if value["isError"] == true {
                    failed.push(value["output"].clone());
                }
            }
            Ok(_) | Err(std::sync::mpsc::TryRecvError::Empty) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(5))
            }
            event => panic!("Aero did not complete: {event:?}"),
        }
    };
    assert!(failed.is_empty(), "failed calls: {failed:?}");
    assert_eq!(
        result,
        RunResult::success(
            "Graded the footage with Color Wheels and an S-curve.".into(),
            Access::Project
        )
    );
    if frames {
        assert!(
            labels
                .iter()
                .any(|l| l == "Previewed the Color Wheels effect"),
            "{labels:?}"
        );
    }
    let document = fixture
        .tools
        .automation
        .lock()
        .unwrap()
        .read_document("test")
        .unwrap();
    let fx = &document["layers"][0]["fx"];
    assert_eq!(fx[0]["type"], "colorWheels", "{fx}");
    assert_eq!(fx[1]["type"], "colorCurves", "{fx}");
    assert_eq!(fx[0]["p"]["saturation"]["v"], 92, "{fx}");
    still("after.png");
    drop(handle);
    drop(jobs);
}

/// The eval runner's evidence tools on the real app tool host, over the same
/// stdio loop `powermove-native --listen` serves.
#[test]
fn eval_host_seeks_times_an_effect_and_reports_registrations() {
    use std::io::Write;
    use std::sync::mpsc;
    use std::time::Duration;
    struct Lines(Vec<u8>, mpsc::Sender<Value>);
    impl Write for Lines {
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
    let fixture = Fixture::new();
    {
        let mut session = fixture.connection();
        start(&mut session);
        session
            .dispatch(
                "apply_commands",
                &json!({"commands":[
                    {"type":"add_layer","id":"plate","name":"Plate","layerType":"solid","from":0,"duration":2},
                    {"type":"add_effect","target":"plate","effect":"blur"}
                ]}),
            )
            .unwrap();
        session
            .dispatch("finish_session", &json!({"commit":true}))
            .unwrap();
    }
    let _jobs =
        crate::mcp_services::connect_engine(&fixture.tools, Default::default(), Default::default())
            .unwrap();
    let (reader, mut input) = std::io::pipe().unwrap();
    let (sender, output) = mpsc::channel();
    let automation = fixture.tools.automation.clone();
    let profile = fixture.host.profile.clone();
    let served = std::thread::spawn(move || {
        pm_mcp::aero_rpc::serve(
            std::io::BufReader::new(reader),
            Lines(Vec::new(), sender),
            automation,
            profile,
        )
    });
    let mut id = 0;
    let mut send = |method: &str, params: Value| -> Value {
        id += 1;
        writeln!(
            input,
            "{}",
            json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
        )
        .unwrap();
        output.recv_timeout(Duration::from_secs(60)).unwrap()
    };
    let tool = |send: &mut dyn FnMut(&str, Value) -> Value, name: &str, args: Value| {
        let answer = send("tools/call", json!({"name":name,"arguments":args}));
        let text = answer["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or("")
            .to_owned();
        (answer["result"]["isError"] == true, text)
    };
    let init = send("initialize", json!({"protocolVersion":"2025-06-18"}));
    let flags = &init["result"]["capabilities"]["experimental"]["powermoveEval"];
    assert_eq!(flags["transitions"], true, "{flags}");
    assert_eq!(flags["evaluator"], false);
    let names: Vec<_> = send("tools/list", json!({}))["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap().to_owned())
        .collect();
    for name in ["measure_frame_time", "set_playhead", "render_frames"] {
        assert!(names.iter().any(|n| n == name), "{name} missing: {names:?}");
    }
    let (failed, text) = tool(&mut send, "open_project", json!({"projectId":"test"}));
    assert!(!failed, "{text}");
    let (failed, text) = tool(&mut send, "set_playhead", json!({"time":1.25}));
    assert!(!failed, "{text}");
    let ui = fixture.host.kernel.state().ui.get("test").cloned().unwrap();
    assert_eq!(
        ui.transport
            .as_object()
            .and_then(|t| t.get("time"))
            .and_then(|t| t.as_f64()),
        Some(1.25)
    );
    let (failed, text) = tool(
        &mut send,
        "measure_frame_time",
        json!({"target":"blur","times":[0.5],"samples":2,"width":160}),
    );
    assert!(!failed, "{text}");
    let timed: Value = serde_json::from_str(&text).unwrap();
    for key in ["enabledMs", "disabledMs"] {
        let samples = timed[key].as_array().unwrap();
        assert_eq!(samples.len(), 2, "{timed}");
        assert!(
            samples
                .iter()
                .all(|ms| ms.as_f64().is_some_and(|ms| ms > 0.))
        );
    }
    // A target that is not active at the asked time is refused, not timed.
    let (failed, text) = tool(
        &mut send,
        "measure_frame_time",
        json!({"target":"blur","times":[2.5],"samples":1,"width":160}),
    );
    assert!(failed && text.contains("not active"), "{text}");
    let (failed, _) = tool(
        &mut send,
        "measure_frame_time",
        json!({"target":"no-such-effect","times":[0.5],"samples":1,"width":160}),
    );
    assert!(failed);
    let (failed, text) = tool(&mut send, "get_workspace_state", json!({}));
    assert!(!failed, "{text}");
    let state: Value = serde_json::from_str(&text).unwrap();
    // Built-ins are the engine's; registrations list extension definitions.
    for key in ["registeredEffects", "registeredTransitions", "registeredPanels"] {
        assert!(state[key].is_array(), "{key}: {state}");
    }
    assert!(state["extensions"].is_array());
    drop(input);
    served.join().unwrap().unwrap();
}

fn aero_tools(fixture: &Fixture, name: &str) -> pm_mcp::session::aero_tools::Tools {
    let scope = fixture.host.profile.join("aero/sessions").join(name);
    std::fs::create_dir_all(&scope).unwrap();
    pm_mcp::session::aero_tools::Tools::open(
        fixture.tools.automation.clone(),
        "test",
        None,
        &scope,
        pm_agents::Access::Project,
        None,
    )
    .unwrap()
}

/// P1-3: the editor writes while Aero reads the project (the editor's
/// writes reach the kernel actor directly, between Aero's reads). Every
/// answer's data belongs to the revision it is stamped with.
///
/// The editor writes once per read, racing it, and records its edit only
/// after its ack, so a read can be stamped with a revision the log does not
/// hold yet; the check waits for that record instead of guessing (PM-737).
/// No sleeps: the edits are paced by the reads.
#[test]
fn a_human_edit_between_reads_never_mislabels_project_state() {
    use std::sync::{Condvar, Mutex};
    #[derive(Default)]
    struct Shared {
        /// Reads started; the editor writes once for each.
        reads: u32,
        done: bool,
        edits: Vec<(u64, String)>,
    }
    const READS: u32 = 300;
    let fixture = Fixture::new();
    let mut tools = aero_tools(&fixture, "race");
    let kernel = fixture.host.kernel.clone();
    let base = kernel.published("test").unwrap().revision();
    let shared = Arc::new((Mutex::new(Shared::default()), Condvar::new()));
    let human = {
        let shared = shared.clone();
        std::thread::spawn(move || {
            let (lock, changed) = &*shared;
            for i in 1..=READS {
                drop(
                    changed
                        .wait_while(lock.lock().unwrap(), |s| s.reads < i && !s.done)
                        .unwrap(),
                );
                if lock.lock().unwrap().done {
                    return;
                }
                let name = format!("Human take {i:04}");
                let revision = human_rename(&kernel, &name);
                lock.lock().unwrap().edits.push((revision, name));
                changed.notify_all();
            }
        })
    };
    let (lock, changed) = &*shared;
    let mut checked = 0;
    for _ in 0..READS {
        // The previous read's edit is in, so at most one write lands during
        // this read: one retry, never "kept changing".
        changed
            .wait_while(lock.lock().unwrap(), |s| (s.edits.len() as u32) < s.reads)
            .unwrap()
            .reads += 1;
        changed.notify_all();
        let state = tools
            .script_read(
                "get_project_state",
                json!({"indexOnly":true,"layerLimit":40}),
            )
            .unwrap();
        let revision = state["revision"].as_u64().unwrap();
        if revision <= base {
            continue;
        }
        // Only the editor writes after `base`: its record of this revision
        // comes once its ack does.
        let shared = changed
            .wait_while(lock.lock().unwrap(), |s| {
                s.edits.last().is_none_or(|(at, _)| *at < revision)
            })
            .unwrap();
        let (at, expected) = shared
            .edits
            .iter()
            .rfind(|(at, _)| *at <= revision)
            .unwrap();
        assert_eq!(*at, revision, "revision {revision} was not the editor's");
        let text = state.to_string();
        assert!(
            text.contains(expected.as_str()),
            "data from another revision was stamped {revision}: expected {expected}"
        );
        checked += 1;
    }
    lock.lock().unwrap().done = true;
    changed.notify_all();
    human.join().unwrap();
    // Only the first read can be answered before the editor's first edit.
    assert!(checked >= READS - 1, "only {checked} reads were checked");
}

/// The editor's edit: a composition rename written straight to the kernel
/// actor, as a panel's write is. Returns the revision it committed.
fn human_rename(kernel: &KernelHandle, name: &str) -> u64 {
    kernel
        .call_blocking(
            "test",
            Request::new(
                Caller::native(),
                Call::Transact {
                    label: Some("UI edit".into()),
                    body: WriteBody::Commands(vec![
                        CompCommand::Set {
                            patch: Box::new(pm_kernel::commands::comps::CompPatch {
                                name: Some(name.into()),
                                ..Default::default()
                            }),
                        }
                        .into(),
                    ]),
                    expected_revision: None,
                },
            ),
        )
        .unwrap()
        .revision
}

/// PM-737: the editor's commit is visible to Powermove's reads before the
/// editor's own thread hears its ack. A read in that window is stamped with
/// the new revision and carries the new name; the old race test compared it
/// with an edit log that did not have the commit yet and failed.
#[test]
fn a_read_before_the_editor_hears_its_ack_is_stamped_with_that_edit() {
    let fixture = Fixture::new();
    let mut tools = aero_tools(&fixture, "ack-window");
    let kernel = fixture.host.kernel.clone();
    let mut log: Vec<(u64, String)> = Vec::new();
    for i in 1..=20 {
        let name = format!("Human take {i:04}");
        // Committed; the person's log does not have it yet.
        let revision = human_rename(&kernel, &name);
        let state = tools
            .script_read(
                "get_project_state",
                json!({"indexOnly":true,"layerLimit":40}),
            )
            .unwrap();
        let text = state.to_string();
        assert_eq!(state["revision"].as_u64(), Some(revision), "{text}");
        assert!(
            text.contains(&name),
            "revision {revision} lacks {name}: {text}"
        );
        if let Some((_, older)) = log.last() {
            assert!(
                !text.contains(older),
                "revision {revision} still has {older}"
            );
        }
        log.push((revision, name));
    }
}

/// An Aero script's import of a PNG registers the asset and places it as one
/// edit that reports success at the revision it left; importing the same
/// file again places a second layer and succeeds too (w177 review 2).
#[test]
fn aero_imports_media_and_reports_what_it_did() {
    let fixture = Fixture::new();
    crate::mcp_services::connect_engine(&fixture.tools, Default::default(), Default::default())
        .unwrap();
    let png = fixture.host.profile.join("plate.png");
    std::fs::write(
        &png,
        crate::mcp_services::png(&[200, 40, 40, 255].repeat(16 * 16), 16, 16).unwrap(),
    )
    .unwrap();
    let mut tools = aero_tools(&fixture, "import");
    for expected in 1..=2 {
        let revision = fixture.host.kernel.published("test").unwrap().revision();
        let script = format!(
            "return await pm.media.add({}, {{ at: 0 }});",
            json!(png.to_str().unwrap())
        );
        let input = json!({"op":"run","revision":revision,"args":{"script":script}}).to_string();
        let imported = tools.call("script", &input, &mut |_| true).unwrap();
        assert_eq!(imported["ok"], true, "{imported}");
        assert_eq!(layers(&fixture), expected, "{imported}");
    }
}

/// generate_captions with compositionId finds the clips of that
/// composition, not the open one's (w177 review 5): with no speech model in
/// this process it gets as far as asking for one.
#[test]
fn captions_find_the_clips_of_the_named_composition() {
    let fixture = Fixture::new();
    crate::mcp_services::connect_engine(&fixture.tools, Default::default(), Default::default())
        .unwrap();
    fixture.ui(Call::Transact {
        label: Some("Media".into()),
        body: WriteBody::Commands(vec![
            pm_kernel::MediaCommand::AddAsset {
                asset_id: "talk".into(),
                asset: model(
                    &json!({"id":"talk","name":"Talk","kind":"video","dur":10,"w":320,"h":180,
                "persisted":true,"sourcePath":"/synthetic/talk.mp4"}),
                ),
            }
            .into(),
        ]),
        expected_revision: None,
    });
    let mut c = fixture.connection();
    start(&mut c);
    c.dispatch(
        "apply_commands",
        &json!({"commands":[
        {"type":"add_composition","id":"cutdown","duration":10}]}),
    )
    .unwrap();
    c.dispatch(
        "apply_commands",
        &json!({"compositionId":"cutdown","commands":[
        {"type":"add_layer","id":"clip","layerType":"video","from":0,"duration":5,
         "content":{"asset":"talk","trim":0,"speed":1}}]}),
    )
    .unwrap();
    let error = c
        .dispatch(
            "generate_captions",
            &json!({"compositionId":"cutdown","layerIds":["clip"]}),
        )
        .unwrap_err();
    assert_eq!(
        error.code,
        crate::transcription::MODEL_MISSING,
        "{}",
        error.message
    );
}

/// P1-5: the project is reopened (a new document under the same id) while
/// an Aero run is bound to the old one: its next edit is a terminal
/// conflict and the new document is untouched.
#[test]
fn reopening_the_project_during_a_run_never_edits_the_new_document() {
    let fixture = Fixture::new();
    {
        let mut session = fixture.connection();
        start(&mut session);
        add(&mut session, "plate");
        session
            .dispatch("finish_session", &json!({"commit":true}))
            .unwrap();
    }
    let mut tools = aero_tools(&fixture, "reopen");
    let revision = fixture.host.kernel.published("test").unwrap().revision();
    // Reopen the saved project: a new document under the same id.
    fixture.host.save(fixture.host.current().unwrap(), None).unwrap();
    fixture
        .host
        .shell(ShellCall::Close(fixture.host.current().unwrap()))
        .unwrap();
    fixture
        .host
        .open(
            "test".into(),
            SessionSource::Library {
                profile: fixture.host.profile.clone(),
                project: "test".into(),
            },
        )
        .unwrap();
    let _ = tools.script_read("get_project_state", json!({}));
    let edit = json!({"op":"run","revision":revision,"args":{"script":
        "await pm.layers.set(pm.ids.layer(\"plate\"), { name: \"Old run\" });"}})
    .to_string();
    let error = tools.call("script", &edit, &mut |_| false).unwrap_err();
    assert_eq!(error.code, "revision_conflict", "{}", error.message);
    let document = document(&fixture.host.kernel.published("test").unwrap());
    assert_ne!(document["layers"][0]["name"], "Old run");
}

/// PM-724: a project made while another project with media is open starts
/// with no media, in its Project panel and in its saved file, whichever way it
/// is made: MCP `create_project` or File › New Project (the library's Create).
#[test]
fn a_new_project_never_lists_another_open_projects_media() {
    use crate::library_surface::{
        controller::{Command, Outcome},
        form::NewProjectForm,
        kernel::KernelLibrary,
    };
    let f = Fixture::new();
    // Window 1 shows the open project; window 2 is empty, as a new window is.
    let _first = f.host.attach_window(1);
    f.host.bind_window(1, f.host.current());
    let _second = f.host.attach_window(2);
    // The open project has a real imported clip and is saved with it.
    let still = f.host.profile.join("other-project.png");
    std::fs::write(
        &still,
        crate::mcp_services::png(&[20, 40, 60, 255], 1, 1).unwrap(),
    )
    .unwrap();
    let panels = pm_builtins::Builtins::new(f.host.kernel.clone(), "test", || {}).unwrap();
    let open = f.host.kernel.published("test").unwrap();
    let outcome = panels
        .import_media(
            open.snapshot.doc_id,
            &f.host.profile,
            pm_builtins::media_import::ImportRequest {
                paths: vec![still],
                ..Default::default()
            },
            &std::sync::atomic::AtomicBool::new(false),
        )
        .unwrap();
    assert_eq!(outcome.imported, ["other-project.png"]);
    let test = f.host.session_of("test").unwrap();
    f.host.save(test.clone(), None).unwrap();
    let open = f.host.kernel.published("test").unwrap();
    assert_eq!(
        pm_panel_media::Catalog::published(&open)
            .unwrap()
            .assets
            .len(),
        1
    );
    // MCP create_project.
    let mut c = f.connection();
    let by_mcp = c
        .dispatch("create_project", &json!({"name":"By MCP"}))
        .unwrap()["projectId"]
        .as_str()
        .unwrap()
        .to_owned();
    // File › New Project from the open project's window (its format seeds the form).
    let form = NewProjectForm::new(
        "test".into(),
        crate::project_library::current_format(Some(&open)).as_ref(),
        &crate::project_library::default_format(),
        &["Synthetic".into(), "By MCP".into()],
    );
    let mut library = KernelLibrary {
        kernel: f.host.kernel.clone(),
        profile: f.host.profile.clone(),
    };
    let Outcome::Opened(ShellReply::Opened { session, .. }) = library
        .execute(Command::Create(form.values().unwrap()))
        .unwrap()
    else {
        panic!("a new project opens without recovery");
    };
    let by_menu = session.project.clone();
    f.host
        .kernel
        .shell(ShellCall::Save(session))
        .wait()
        .unwrap()
        .unwrap();
    for project in [&by_mcp, &by_menu] {
        let published = f.host.kernel.published(project).unwrap();
        let catalog = pm_panel_media::Catalog::published(&published).unwrap();
        assert!(
            catalog.assets.is_empty(),
            "{project}: {:?}",
            catalog.assets.keys()
        );
        // The Project panel lists the new project's composition and nothing else.
        let mut panel = pm_panel_media::MediaPanel::default();
        panel.refresh(&catalog, &pm_panel_media::UnknownRuntime);
        let page = panel
            .page(&catalog, &pm_panel_media::UnknownRuntime, 0, 100)
            .unwrap();
        assert!(
            page.rows
                .iter()
                .all(|row| matches!(row.data, pm_panel_media::RowData::Composition(_))),
            "{project}: {:?}",
            page.rows
        );
        // Its saved file has no media either.
        let saved = pm_kernel::LibraryStore::open(&f.host.profile)
            .load(project)
            .unwrap()
            .expect("saved in the library")
            .project;
        let assets = saved.get("assets").and_then(|a| a.as_object());
        assert!(assets.is_none_or(|a| a.is_empty()), "{project}: {saved:?}");
    }
    // The open project keeps its own clip.
    assert_eq!(
        pm_panel_media::Catalog::published(&f.host.kernel.published("test").unwrap())
            .unwrap()
            .assets
            .len(),
        1
    );
}

#[test]
fn locked_library_attach_reports_clean_user_facing_message() {
    let root = tempfile::tempdir().unwrap();
    let profile = root.path().join("profile");
    let first = KernelActor::spawn(KernelConfig {
        journal_root: Some(profile.join("journals")),
        ..Default::default()
    });
    attach(&first.handle(), &profile).unwrap();

    let second = KernelActor::spawn(KernelConfig {
        journal_root: Some(profile.join("journals")),
        ..Default::default()
    });
    let err = attach(&second.handle(), &profile)
        .expect_err("a second kernel must fail when the library is already locked");
    let message = err.to_string();
    assert!(
        message.contains("currently open in another Powermove process"),
        "unexpected lock error: {message}"
    );
    assert!(
        !message.contains("AsCopy(Locked)"),
        "raw Rust Debug must not leak into user-facing details: {message}"
    );

    second.shutdown();
    first.shutdown();
}

/// 1.4 s of quiet with a tone from 0.6 to 0.8 s, as a spoken word would sit.
fn write_word(path: &std::path::Path) {
    const RATE: u32 = 48_000;
    let samples: Vec<i16> = (0..RATE * 14 / 10)
        .map(|i| {
            let t = f64::from(i) / f64::from(RATE);
            let on = (0.6..0.8).contains(&t);
            if on { ((t * 440. * std::f64::consts::TAU).sin() * 9000.) as i16 } else { 0 }
        })
        .collect();
    let bytes = samples.len() as u32 * 2;
    let mut wav = b"RIFF".to_vec();
    wav.extend_from_slice(&(36 + bytes).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    for half in [1u16, 1] {
        wav.extend_from_slice(&half.to_le_bytes());
    }
    wav.extend_from_slice(&RATE.to_le_bytes());
    wav.extend_from_slice(&(RATE * 2).to_le_bytes());
    for half in [2u16, 16] {
        wav.extend_from_slice(&half.to_le_bytes());
    }
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&bytes.to_le_bytes());
    wav.extend(samples.iter().flat_map(|s| s.to_le_bytes()));
    std::fs::write(path, wav).unwrap();
}

/// "Here's my footage, make the video" in one script on the real engine:
/// understand the file, assemble takes, cut a range out of the edit, grade,
/// title, a music bed, review, and a vertical variant.
#[test]
fn a_script_makes_a_video_from_dropped_off_footage() {
    let f = Fixture::new();
    let _jobs =
        crate::mcp_services::connect_engine(&f.tools, Default::default(), Default::default())
            .unwrap();
    let clip = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../engine/fixtures/h264-aac.mp4")
        .canonicalize()
        .unwrap();
    let mut connection = f.connection();
    connection
        .invoke(
            "start_session",
            json!({"prompt":"Make the video","access":"project","context":"project"}),
        )
        .unwrap();
    let tone = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../engine/fixtures/tone.wav")
        .canonicalize()
        .unwrap();
    let word = f._root.path().join("word.wav");
    write_word(&word);
    let script = format!(
        r#"const added = await pm.media.add({path}, {{ place: false }});
const music = await pm.media.add({tone}, {{ place: false }});
const [footage] = await pm.media.understand(added.asset, {{ transcript: false, shots: true }});
const half = footage.duration / 2;
// A word with quiet either side of it.
const voice = await pm.timeline.insert((await pm.media.add({word}, {{ place: false }})).asset, {{ at: 0 }});
const kept = {{ words: [{{ text: "kept", start: 0.6, end: 0.8 }}] }};
const why = (range: [number, number]) => pm.timeline.cut([range], kept).then(() => "", (e) => String(e));
// What is left beside the word: too short for a cut, or nothing at all.
const refused = [await why([0.51, 0.89]), await why([0.55, 0.85])];
const spoken = await pm.timeline.cut([[0.2, 1.2]], kept);
await pm.layers.remove(spoken.clips.length ? spoken.clips : [voice]);
const clips = await pm.timeline.assemble([{{ media: added.asset, in: 0, out: half }}, {{ media: added.asset, in: half, out: footage.duration }}]);
// The footage is one steady tone: an edge no word explains is held.
refused.push(await why([0.3, 1]));
const cut = await pm.timeline.cut([[0.2, 0.4]]);
await pm.color.grade(clips, {{ look: "cinematic" }});
const title = await pm.text.title("Dropped off", {{ kind: "lowerThird", subtitle: "Made by a script", duration: 1 }});
const caps = await pm.captions.add([{{ start: 0.1, end: 0.4, text: "First part" }}, {{ start: 0.7, end: 1.0, text: "Second part" }}], {{ style: "whisper" }});
const bed = await pm.audio.bed(music.asset, {{ under: 18 }});
const videos = (await pm.layers.list({{ type: "video" }})).sort((a, b) => a.start - b.start);
const tones = [bed, await pm.timeline.insert(music.asset, {{ at: 0 }})];
await pm.audio.set(tones, {{ gain: 0.8 }});
const gains = (await pm.layers.get(tones)).map((d) => d.properties.find((p) => p.path === "c.gain")?.value);
const ducked = await pm.audio.duck(bed);
// Item 5: re-running duck replaces its own earlier keys instead of failing.
const reducked = await pm.audio.duck(bed, {{ depth: 6 }});
const [first, second] = videos.map((l) => l.id);
// Sound can't be retimed yet: the first clip's goes before its speed changes.
if (videos[0].hasAudio) await pm.layers.remove([await pm.timeline.separateAudio(first)]);
const beforeSpeed = (await pm.layers.list()).find((l) => l.id === second)!.start;
const cueBefore = (await pm.captions.cues(caps))[1].start;
const bedEndBefore = (await pm.layers.list()).find((l) => l.id === bed)!.end;
const lengthBefore = (await pm.project.state()).composition.duration;
await pm.timeline.speed(first, 2);
const afterSpeed = (await pm.layers.list()).find((l) => l.id === second)!.start;
const cueAfter = (await pm.captions.cues(caps))[1].start;
const bedEndAfter = (await pm.layers.list()).find((l) => l.id === bed)!.end;
const lengthAfter = (await pm.project.state()).composition.duration;
const shots = await pm.media.shots(added.asset);
// Item 4: real rendered mix loudness + target normalization with re-measure.
const normalized = await pm.audio.mixLoudness({{ target: -16 }});
const review = await pm.review({{ frames: false, transcript: false, rubric: {{ flashFrames: 2 }} }});
const vertical = await pm.compositions.variant({{ name: "Vertical", width: 1080, height: 1920 }});
const vertInfo = await pm.compositions.with(vertical, async (vp) => {{
  const size = (await vp.project.state()).composition;
  const [tall] = await vp.layers.list({{ type: "video" }});
  const framed = await vp.layers.get(tall.id);
  const scale = framed.properties.find((p) => p.path === "scale.x")?.value;
  const box = [framed.content.w, framed.content.h];
  const capLayer = (await vp.layers.list({{ type: "captions" }}))[0];
  const capStyle = (await vp.layers.get(capLayer.id)).content.style;
  const barLayer = (await vp.layers.list({{ type: "solid" }}))[0];
  const barDetail = await vp.layers.get(barLayer.id);
  const barW = barDetail.properties.find((p) => p.path === "c.w")?.value;
  const barX = barDetail.properties.find((p) => p.path === "position.x")?.value;
  return {{ size, scale, box, capStyle, barW, barX }};
}});
const again = await pm.review({{ composition: vertical, frames: false, transcript: false }});
return {{ footage: {{ duration: footage.duration, orientation: footage.video?.orientation, transfer: footage.video?.color.transfer, channels: footage.audio?.channels, shots: footage.shots.length, thumbnails: footage.thumbnails.length }},
  clips: clips.length, removed: cut.removed, spokenRemoved: spoken.removed, refused, title: title.bar !== null, bed: bed.length > 0, review: review.findings.map((f) => f.kind), reviewed: review.composition, again: again.composition, vertical,
  ducked: ducked.dips, reducked: reducked.dips, box: vertInfo.box, gains,
  ripple: [beforeSpeed, afterSpeed, lengthBefore, lengthAfter, cueBefore, cueAfter, bedEndBefore, bedEndAfter],
  normalized, reviewLoudness: review.loudness,
  capMaxLines: (vertInfo.capStyle as {{ maxLines?: number }})?.maxLines ?? null,
  barRight: Number(vertInfo.barX ?? 0) + Number(vertInfo.barW ?? 0),
  shots: shots.map((s) => [s.start, s.end, s.flags]), scale: vertInfo.scale, size: [vertInfo.size.width, vertInfo.size.height] }};"#,
        path = json!(clip.to_str().unwrap()),
        tone = json!(tone.to_str().unwrap()),
        word = json!(word.to_str().unwrap())
    );
    let ran = connection
        .invoke(
            "run_script",
            json!({ "script": script, "timeoutSeconds": 240 }),
        )
        .unwrap();
    assert_eq!(ran["isError"], false, "{ran}");
    let out: Value = serde_json::from_str(ran["content"][0]["text"].as_str().unwrap()).unwrap();
    let value = &out["value"];
    assert!(
        value["footage"]["duration"].as_f64().unwrap() > 0.5,
        "{out}"
    );
    assert_eq!(value["footage"]["orientation"], "landscape", "{out}");
    assert!(value["footage"]["shots"].as_u64().unwrap() >= 1, "{out}");
    assert_eq!(
        value["footage"]["shots"], value["footage"]["thumbnails"],
        "{out}"
    );
    assert!(value["footage"]["transfer"].is_string(), "{out}");
    assert_eq!(value["clips"], 2, "{out}");
    assert!(value["removed"].as_f64().unwrap() > 0.15, "{out}");
    // Only the unspoken edges of [0.2, 1.2] go, 0.35 s each side of the word
    // and what is kept around it, never the word inside.
    let spoken = value["spokenRemoved"].as_f64().unwrap();
    assert!((spoken - 0.7).abs() < 0.07, "{out}");
    // A cut takes at least two frames; each refusal says what stopped it.
    let refused = value["refused"].as_array().unwrap();
    assert!(refused[0].as_str().unwrap().contains("under two frames"), "{out}");
    assert!(refused[1].as_str().unwrap().contains("the words kept cover all of it"), "{out}");
    assert!(refused[2].as_str().unwrap().contains("no word explains"), "{out}");
    assert_eq!(value["title"], true, "{out}");
    assert_eq!(value["bed"], true, "{out}");
    assert_eq!(value["size"], json!([1080, 1920]), "{out}");
    // Review names what it checked; a review of another composition says so.
    assert!(value["review"].is_array(), "{out}");
    assert_eq!(value["again"], value["vertical"], "{out}");
    assert_ne!(value["reviewed"], value["vertical"], "{out}");
    // One call sets both clips' gain.
    let gains = value["gains"].as_array().unwrap();
    assert!(!gains.is_empty() && gains.iter().all(|g| g == 0.8), "{out}");
    // Twice the speed: the next clip, spanning caption cues, spanning music bed,
    // and composition end all move up by the time the first clip gave back.
    let ripple: Vec<f64> = value["ripple"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_f64().unwrap())
        .collect();
    let shift = ripple[0] - ripple[1];
    assert!(shift > 0.05, "{out}");
    assert!((ripple[2] - ripple[3] - shift).abs() < 0.05, "{out}");
    assert!((ripple[4] - ripple[5] - shift).abs() < 0.05, "caption cue ripple: {out}");
    assert!((ripple[6] - ripple[7] - shift).abs() < 0.05, "music bed ripple: {out}");
    // Real rendered loudness hits the -16 LUFS target (±1 LU) with truePeakDb.
    let norm_lufs = value["normalized"]["integratedLufs"].as_f64().unwrap();
    assert!((norm_lufs + 16.0).abs() <= 1.0, "mixLoudness target: {out}");
    assert!(value["normalized"]["truePeakDb"].as_f64().is_some(), "{out}");
    assert_eq!(
        value["reviewLoudness"]["deliveryLufs"],
        value["normalized"]["integratedLufs"],
        "{out}"
    );
    // Portrait variant reflows whisper captions (>=2 lines) and clamps bars inside 1080px.
    assert!(value["capMaxLines"].as_u64().unwrap() >= 2, "{out}");
    assert!(value["barRight"].as_f64().unwrap() < 1080.0, "{out}");
    // The bed dips under the clips' sound and re-ducking replaces keys cleanly.
    assert!(value["ducked"].as_u64().is_some(), "{out}");
    assert!(value["reducked"].as_u64().is_some(), "{out}");
    assert_eq!(value["shots"][0][0], 0.0, "{out}");
    assert_eq!(value["shots"][0][2], Value::Null, "{out}");
    // The clip's box filled the landscape frame it was inserted into; reframed
    // in the portrait copy, it scales up to cover that frame.
    let (w, h) = (
        value["box"][0].as_f64().unwrap(),
        value["box"][1].as_f64().unwrap(),
    );
    let cover = 100.0 * (1080.0 / w).max(1920.0 / h);
    assert!(
        (value["scale"].as_f64().unwrap() - cover).abs() < 0.1,
        "{out}"
    );
    assert!(cover > 100.0, "{out}");
    assert_eq!(out["undo"], "One Undo step: Agent · Run script.", "{out}");
}

/// An effect added by a script inside another composition lands there.
#[test]
fn a_script_adds_an_effect_inside_another_composition() {
    // With the engine connected, adding an effect loads definitions between
    // two fences: the edit still lands in the composition the script uses.
    let f = Fixture::new();
    let _jobs = crate::mcp_services::connect_engine(
        &f.tools,
        Default::default(),
        Default::default(),
    )
    .unwrap();
    let mut connection = f.connection();
    connection
        .invoke(
            "start_session",
            json!({"prompt":"Script","access":"project","context":"project"}),
        )
        .unwrap();
    let ran = connection
        .invoke(
            "run_script",
            json!({"script":"const v = await pm.compositions.add({ name: 'Vertical', width: 1080, height: 1920 });\nreturn await pm.compositions.with(v, async (vp) => {\n  const s = await vp.layers.add('solid', { name: 'Plate' });\n  await vp.effects.add(s, 'blur', { amount: 4 });\n  return (await vp.effects.on(s)).map((e) => e.effect);\n});"}),
        )
        .unwrap();
    assert_eq!(ran["isError"], false, "{ran}");
    let out: Value = serde_json::from_str(ran["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(out["value"], json!(["blur"]), "{out}");
}

/// Sol verification: opening an existing saved project makes no load-time
/// rewrite (fit-on-insert and `hasAudio` never alter saved projects on open).
#[test]
fn opening_an_existing_project_makes_no_load_time_rewrite() {
    let f = Fixture::new();
    let legacy = json!({
        "id": "legacy",
        "name": "Existing project",
        "compId": "c",
        "w": 1920,
        "h": 1080,
        "fps": 30,
        "dur": 5,
        "bg": "#000000",
        "comps": {},
        "assets": {
            "a1": {"id": "a1", "name": "clip.mp4", "kind": "video", "w": 3840, "h": 2160, "fps": 30, "dur": 5, "videoColor": "native"}
        },
        "layers": [
            {"id": "v1", "type": "video", "name": "Legacy 4K", "from": 0, "dur": 5, "on": true,
             "d": {"asset": "a1", "w": 3840, "h": 2160, "trim": 0, "embeddedAudio": true}}
        ]
    });
    let path = f._root.path().join("legacy.pmv");
    f.host
        .open("legacy".into(), SessionSource::New(model(&legacy)))
        .unwrap();
    f.host
        .save(f.host.current().unwrap(), Some(path.clone()))
        .unwrap();
    let before_pub = f.host.kernel.published("legacy").unwrap();
    let before_doc = document(&before_pub);
    let before_rev = before_pub.revision();
    assert!(f.host.kernel.close("legacy").wait().unwrap());
    f.host
        .open("legacy".into(), SessionSource::File(path))
        .unwrap();
    let after_pub = f.host.kernel.published("legacy").unwrap();
    let after_doc = document(&after_pub);
    assert_eq!(after_pub.revision(), before_rev);
    assert_eq!(after_doc["layers"], before_doc["layers"]);
    assert_eq!(after_doc["assets"], before_doc["assets"]);
    assert_eq!(after_doc["layers"][0]["d"]["w"], json!(3840));
    assert_eq!(after_doc["layers"][0]["d"]["h"], json!(2160));
    assert!(after_doc["layers"][0]["d"].get("fit").is_none());
    assert!(after_doc["layers"][0]["d"].get("hasAudio").is_none());
}

/// Owner proof: an Aero run on a scratch profile runs `shell` (real `ffprobe`
/// on a video clip), reads and edits a file OUTSIDE the extension stage, and
/// edits the Powermove project with `script`, streaming shell output into the
/// Agent panel trace.
#[test]
fn aero_full_coding_agent_runs_ffprobe_edits_external_file_and_edits_project_with_script() {
    use pm_agents::aero::{self, Model, Options, Reply};
    use std::sync::atomic::{AtomicUsize, Ordering};
    let f = Fixture::new();
    let _jobs = crate::mcp_services::connect_engine(
        &f.tools,
        Default::default(),
        Default::default(),
    )
    .unwrap();
    let clip = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../engine/fixtures/h264-aac.mp4")
        .canonicalize()
        .unwrap();
    let workspace = f._root.path().join("workspace");
    let notes_dir = workspace.join("notes");
    std::fs::create_dir_all(&notes_dir).unwrap();
    let note_file = notes_dir.join("cut-plan.txt");
    std::fs::write(&note_file, "TITLE: PENDING\nSTATUS: draft\n").unwrap();

    // Locate ffprobe (PM_FFMPEG_DIR/bin/ffprobe or PATH).
    let ffprobe = std::env::var("PM_FFMPEG_DIR")
        .ok()
        .map(|d| PathBuf::from(d).join("bin/ffprobe"))
        .filter(|p| p.exists())
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "ffprobe".into());
    let probe_cmd = format!(
        "{ffprobe} -v error -select_streams v:0 -show_entries stream=codec_name,width,height -of csv=p=0 {}",
        clip.display()
    );

    let step = Arc::new(AtomicUsize::new(0));
    let probed = Arc::new(Mutex::new(String::new()));
    let probed_for_model = probed.clone();
    let options = Options {
        model: Model::fake(move |body| {
            let text = String::from_utf8_lossy(body);
            match step.fetch_add(1, Ordering::SeqCst) {
                0 => Reply::Tool {
                    name: "shell".into(),
                    args: json!({"command": probe_cmd}),
                },
                1 => {
                    // Extract ffprobe output line (e.g. "h264,320,180") from the tool result.
                    let info = if text.contains("h264") {
                        "h264-probed"
                    } else {
                        "video-probed"
                    };
                    *probed_for_model.lock().unwrap() = info.to_owned();
                    Reply::Tool {
                        name: "read_file".into(),
                        args: json!({"path": "notes/cut-plan.txt"}),
                    }
                }
                2 => {
                    let info = probed_for_model.lock().unwrap().clone();
                    Reply::Tool {
                        name: "edit_file".into(),
                        args: json!({
                            "path": "notes/cut-plan.txt",
                            "old_string": "TITLE: PENDING",
                            "new_string": format!("TITLE: {info}")
                        }),
                    }
                }
                3 => {
                    let info = probed_for_model.lock().unwrap().clone();
                    Reply::Tool {
                        name: "script".into(),
                        args: json!({
                            "op": "run",
                            "args": {
                                "script": format!(
                                    "const id = await pm.text.add({info:?}, {{ name: 'Probed Title', start: 0, duration: 2 }}); return id;"
                                ),
                                "label": "Add probed title"
                            }
                        }),
                    }
                }
                _ => Reply::Text("Probed clip, updated cut-plan.txt, and added title layer.".into()),
            }
        }),
        skip_gate: true,
        ..Options::development()
    };

    let request = pm_agents::launch::Request {
        run: "aero-proof".into(),
        prompt: "Probe the clip, update notes/cut-plan.txt, and add a title.".into(),
        provider: pm_agents::Provider::Aero,
        model: Some("fake/model".into()),
        effort: None,
        access: pm_agents::Access::Project,
        approval: pm_agents::ApprovalMode::Auto,
        computer_consent: false,
        workspace: workspace.clone(),
        images: vec![],
        role: None,
        files: vec![],
        project: Some("test".into()),
    };
    let scope = f._root.path().join("aero/sessions/proof");
    let tools_host = f.tools.automation.clone();
    let handle = aero::start(
        request.clone(),
        "sess-proof".into(),
        scope,
        options,
        move |session_scope| {
            pm_mcp::session::aero_tools::Tools::open(
                tools_host,
                "test",
                None,
                session_scope,
                request.access,
                None,
            )
            .map(|t| Box::new(t) as Box<dyn aero::Session>)
            .map_err(|e| e.to_string())
        },
    );
    let mut saw_shell_trace = false;
    let mut saw_shell_exit_zero = false;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    let outcome = loop {
        assert!(std::time::Instant::now() < deadline, "Aero proof timed out");
        match handle.try_event() {
            Ok(pm_agents::Event::Completed { result, .. }) => break result,
            Ok(pm_agents::Event::Trace { value, .. }) => {
                if value["kind"] == "tool-start" && value["toolName"] == "shell" {
                    saw_shell_trace = true;
                }
                if value["kind"] == "tool-end" && value["exitCode"] == 0 {
                    saw_shell_exit_zero = true;
                }
            }
            Ok(_) => {}
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => panic!("Aero handle closed"),
        }
    };
    assert!(
        matches!(outcome, pm_agents::RunResult::Success { .. }),
        "{outcome:?}"
    );
    assert!(saw_shell_trace, "shell trace event missing");
    assert!(saw_shell_exit_zero, "ffprobe shell command did not exit 0");
    let note_after = std::fs::read_to_string(&note_file).unwrap();
    assert!(
        note_after.contains("TITLE: h264-probed"),
        "external file outside extension stage not edited: {note_after}"
    );
    let doc = document(&f.host.kernel.published("test").unwrap());
    assert!(
        doc["layers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|l| l["name"] == "Probed Title"),
        "Powermove script edit missing: {doc}"
    );
}

/// A running script holds no project fence: opening or closing a project
/// (an exclusive operation) waits at most for one of its calls.
#[test]
fn a_running_script_holds_no_project_fence() {
    let f = Fixture::new();
    let mut connection = f.connection();
    connection
        .invoke(
            "start_session",
            json!({"prompt":"Script","access":"project","context":"project"}),
        )
        .unwrap();
    let script = std::thread::spawn(move || {
        connection.invoke(
            "run_script",
            json!({"script":"const s = await pm.project.state(); const t = Date.now(); while (Date.now() - t < 1500) {} return s.layerCount"}),
        )
    });
    std::thread::sleep(std::time::Duration::from_millis(600));
    let operation = f.host.try_operation();
    assert!(operation.is_some(), "the script held the project fence");
    drop(operation);
    let ran = script.join().unwrap().unwrap();
    assert_eq!(ran["isError"], false, "{ran}");
}

#[path = "mcp_friction_tests.rs"]
mod friction;

/// An iPhone-style clip: HEVC Main 10, BT.2020 HLG, 3840×2160 stored and
/// turned to portrait by its display matrix, 60 fps, made with the engine's
/// FFmpeg (VideoToolbox). `None` where that FFmpeg is not installed.
fn iphone_hlg_clip(folder: &std::path::Path) -> Option<std::path::PathBuf> {
    let ffmpeg = std::path::PathBuf::from(std::env::var_os("PM_FFMPEG_DIR")?).join("bin/ffmpeg");
    let stored = folder.join("stored.mov");
    let clip = folder.join("IMG_0001.MOV");
    let run = |args: &[&str]| {
        std::process::Command::new(&ffmpeg)
            .args(["-hide_banner", "-loglevel", "error", "-y"])
            .args(args)
            .status()
            .is_ok_and(|s| s.success())
    };
    let made = run(&[
        "-f",
        "lavfi",
        "-i",
        "testsrc2=s=3840x2160:r=60:d=2",
        "-vf",
        "format=p010le",
        "-c:v",
        "hevc_videotoolbox",
        "-profile:v",
        "main10",
        "-b:v",
        "20M",
        "-tag:v",
        "hvc1",
        "-color_primaries",
        "bt2020",
        "-color_trc",
        "arib-std-b67",
        "-colorspace",
        "bt2020nc",
        stored.to_str()?,
    ]) && run(&[
        "-display_rotation",
        "-90",
        "-i",
        stored.to_str()?,
        "-c",
        "copy",
        "-bsf:v",
        "hevc_metadata=colour_primaries=9:transfer_characteristics=18:matrix_coefficients=9",
        "-color_primaries",
        "bt2020",
        "-color_trc",
        "arib-std-b67",
        "-colorspace",
        "bt2020nc",
        clip.to_str()?,
    ]);
    made.then_some(clip)
}

/// A script looks at a portrait 60 fps composition holding an iPhone HLG 4K
/// clip (a user's render_frames failed inside a script): times past the end
/// show the last frame and say so, every width comes back, and the person
/// editing while frames render (a 4K HLG frame takes seconds) does not fail
/// the look. Lane runs pass the app binary as PM_TIMELINE_ENGINE_WORKER
/// (project frames need the engine worker).
#[test]
fn a_script_looks_at_a_portrait_hlg_composition() {
    let Some(worker) = std::env::var_os("PM_TIMELINE_ENGINE_WORKER") else {
        return;
    };
    let folder = tempfile::tempdir().unwrap();
    let Some(clip) = iphone_hlg_clip(folder.path()) else {
        return;
    };
    let fixture = Fixture::new();
    let _jobs = crate::mcp_services::connect_engine_with_executable(
        &fixture.tools,
        Default::default(),
        Default::default(),
        worker.into(),
    )
    .unwrap();
    let mut s = fixture.connection();
    start(&mut s);
    s.dispatch(
        "apply_commands",
        &json!({"commands":[{"type":"set_composition","patch":{"width":1080,"height":1920,"fps":60,"duration":2}}]}),
    )
    .unwrap();
    let placed = s
        .dispatch(
            "import_media_to_timeline",
            &json!({"path":clip.to_str().unwrap(),"at":0}),
        )
        .unwrap();
    // The asset's size is its display size: portrait, as the phone shows it
    // (its stored 3840×2160 squashed it into a landscape box).
    let asset = &fixture
        .tools
        .automation
        .lock()
        .unwrap()
        .read_document("test")
        .unwrap()["assets"][placed["assetId"].as_str().unwrap()];
    assert_eq!(
        (asset["w"].as_f64(), asset["h"].as_f64()),
        (Some(2160.), Some(3840.)),
        "{asset}"
    );
    let mut run = |script: &str| {
        let ran = s
            .invoke(
                "run_script",
                json!({ "script": script, "timeoutSeconds": 240 }),
            )
            .unwrap();
        let out: Value = serde_json::from_str(ran["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(ran["isError"], false, "{out}");
        out["value"].clone()
    };
    // The person keeps editing while the frames render (each 4K HLG frame
    // takes a while): the look still comes back.
    let host = fixture.host.clone();
    let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let editing = done.clone();
    let editor = std::thread::spawn(move || {
        let mut edits = 0;
        while !editing.load(std::sync::atomic::Ordering::Acquire) {
            std::thread::sleep(std::time::Duration::from_millis(150));
            host.kernel
                .call_blocking(
                    "test",
                    Request::new(
                        Caller::native(),
                        Call::Transact {
                            label: Some("Person's edit".into()),
                            body: WriteBody::Commands(vec![
                                CompCommand::Set {
                                    patch: Box::new(pm_kernel::commands::comps::CompPatch {
                                        background: Some(format!("#2020{:02x}", edits % 256)),
                                        ..Default::default()
                                    }),
                                }
                                .into(),
                            ]),
                            expected_revision: None,
                        },
                    ),
                )
                .unwrap();
            edits += 1;
        }
        edits
    });
    let looked = run(
        "const f = await pm.look.frames([0.25, 0.75, 1.25, 1.75], { width: 1080 }); return f.length;",
    );
    done.store(true, std::sync::atomic::Ordering::Release);
    assert!(editor.join().unwrap() > 0);
    assert_eq!(looked, 4);
    // Past the end: the last frame (1.983 s at 60 fps), never a blank one at
    // the end itself, and the label says what was asked.
    let past = run(
        "const f = await pm.look.frames([10, 90, 180, 300]); return f.map((x) => [x.time, x.label]);",
    );
    assert_eq!(past.as_array().unwrap().len(), 1, "{past}");
    assert!(
        (past[0][0].as_f64().unwrap() - 119. / 60.).abs() < 1e-3,
        "{past}"
    );
    assert!(
        past[0][1].as_str().unwrap().contains("the last frame"),
        "{past}"
    );
    for width in [640, 1080, 3840] {
        let n = run(&format!(
            "return (await pm.look.frames([1], {{ width: {width} }})).length;"
        ));
        assert_eq!(n, 1, "width {width}");
    }
}

#[gpui::test]
async fn wave3c_live_editor_control_plane_and_snapshot_rollback(
    cx: &mut gpui::TestAppContext,
) {
    use gpui::px;
    use pm_shell::control_plane::{PanelHeaderOverride, StatusBarOverride, ToolbarOverride};
    use pm_shell::view::Editor;

    cx.executor().allow_parking();
    let (editor, vcx) = cx.add_window_view(|_, cx| Editor::new(crate::v4_view_tests::tokens(), None, cx));
    let mut vcx = vcx.clone();
    vcx.simulate_resize(gpui::size(px(1440.), px(900.)));
    vcx.simulate_events_in_frame(std::iter::empty::<gpui::MouseMoveEvent>());

    let initial_snapshot = editor.read_with(&vcx, |e, _| e.capture_ui_snapshot());
    let mut plane = editor.read_with(&vcx, |e, _| e.control_plane());

    plane.active_tool = "pen".into();
    plane.theme.mode = Some("light".into());
    plane.theme.custom_css = Some("/* wave3c */".into());
    plane.chrome.toolbar = ToolbarOverride {
        hidden: vec!["share".into()],
        centered: Some(Vec::new()),
        style: Some("unifiedCompact".into()),
        display_mode: Some("iconAndLabel".into()),
        visible: Some(false),
        ..Default::default()
    };
    plane.chrome.panel_headers.insert(
        "timeline".into(),
        PanelHeaderOverride {
            title: Some("Custom Timeline".into()),
            ..Default::default()
        },
    );
    plane.chrome.status_bar = StatusBarOverride {
        visible: Some(false),
        ..Default::default()
    };

    editor.update(&mut vcx, |e, cx| {
        e.apply_control_plane(&plane, cx).expect("apply live EditorControlPlane");
    });

    let mutated = editor.read_with(&vcx, |e, _| e.control_plane());
    assert_eq!(mutated.active_tool, "pen");
    assert_eq!(mutated.theme.mode.as_deref(), Some("light"));
    assert_eq!(mutated.theme.custom_css.as_deref(), Some("/* wave3c */"));
    assert_eq!(mutated.chrome.toolbar.hidden, vec!["share".to_string()]);
    assert_eq!(mutated.chrome.toolbar.centered, Some(Vec::new()));
    assert_eq!(
        mutated.chrome.toolbar.style.as_deref(),
        Some("unifiedCompact")
    );
    assert_eq!(
        mutated.chrome.toolbar.display_mode.as_deref(),
        Some("iconAndLabel")
    );
    assert_eq!(mutated.chrome.toolbar.visible, Some(false));
    assert_eq!(
        mutated
            .chrome
            .panel_headers
            .get("timeline")
            .and_then(|h| h.title.as_deref()),
        Some("Custom Timeline")
    );
    assert_eq!(mutated.chrome.status_bar.visible, Some(false));

    // Roll back atomically via Editor::restore_ui_snapshot
    editor.update(&mut vcx, |e, cx| {
        e.restore_ui_snapshot(&initial_snapshot, cx)
            .expect("restore live Editor snapshot");
    });
    let restored_snapshot = editor.read_with(&vcx, |e, _| e.capture_ui_snapshot());
    assert_eq!(restored_snapshot, initial_snapshot);
}

#[gpui::test]
async fn wave3c_header_overrides_aliases_multitab_guard_and_status_items(
    cx: &mut gpui::TestAppContext,
) {
    use gpui::px;
    use pm_shell::control_plane::{FloatingPanelRect, PanelHeaderOverride, StatusBarOverride};
    use pm_shell::view::Editor;

    cx.executor().allow_parking();
    let (editor, vcx) = cx.add_window_view(|_, cx| Editor::new(crate::v4_view_tests::tokens(), None, cx));
    let mut vcx = vcx.clone();
    vcx.simulate_resize(gpui::size(px(1440.), px(900.)));
    vcx.simulate_events_in_frame(std::iter::empty::<gpui::MouseMoveEvent>());

    let mut plane = editor.read_with(&vcx, |e, _| e.control_plane());
    // 1. Make "assets" single-tab, then hide via "media" alias -> single-tab header collapses.
    plane.layout.close_others("assets").unwrap();
    plane.chrome.panel_headers.insert(
        "media".into(),
        PanelHeaderOverride {
            title: Some("Bins".into()),
            hidden: Some(true),
            ..Default::default()
        },
    );
    // 2. Multi-tab group ("timeline" tabbed with another panel) must NOT collapse header strip!
    plane.layout.tab_with("easing", "timeline", None).unwrap();
    plane.chrome.panel_headers.insert(
        "timeline".into(),
        PanelHeaderOverride {
            hidden: Some(true),
            ..Default::default()
        },
    );
    // 3. Multiple label-only status bar items with empty command must not collide on element IDs.
    plane.chrome.status_bar = StatusBarOverride {
        visible: Some(true),
        items: Some(vec![
            serde_json::json!({ "id": "label-1", "side": "right", "text": "One" }),
            serde_json::json!({ "id": "label-2", "side": "right", "text": "Two" }),
        ]),
        ..Default::default()
    };
    // 4. Floating panel with header override (title/icon/badge) renders cleanly.
    plane.chrome.floating_panels.insert(
        "notes".into(),
        FloatingPanelRect {
            x: 100.,
            y: 100.,
            width: 320.,
            height: 240.,
            visible: true,
        },
    );
    plane.chrome.panel_headers.insert(
        "notes".into(),
        PanelHeaderOverride {
            title: Some("Custom Notes".into()),
            icon: Some("note.text".into()),
            badge: Some("2".into()),
            hidden: Some(false),
        },
    );

    editor.update(&mut vcx, |e, cx| {
        e.apply_control_plane(&plane, cx).expect("apply overrides");
    });
    vcx.simulate_events_in_frame(std::iter::empty::<gpui::MouseMoveEvent>());

    editor.read_with(&vcx, |e, _| {
        assert!(e.is_panel_header_hidden("assets"));
        assert!(e.is_panel_header_hidden("media"));
        assert!(
            e.panel_header_rect("assets").is_none(),
            "single-tab assets header should collapse via media alias"
        );
        assert!(
            e.panel_header_rect("timeline").is_some(),
            "multi-tab timeline header must NOT collapse when tabs.len() > 1"
        );
    });
}

#[gpui::test]
async fn wave3c_live_bridge_services_fallback_and_isolated_channel(
    cx: &mut gpui::TestAppContext,
) {
    use pm_mcp::services::McpServices;

    cx.executor().allow_parking();
    // 1. LiveBridgeServices returns None when no bridge is serving, letting McpSession
    // fall back cleanly to headless SessionControlPlane.
    let f = Fixture::new();
    let _jobs = crate::mcp_services::connect_engine(&f.tools, Default::default(), Default::default())
        .expect("connect engine installs EngineJobs MpcServices");
    assert!(
        crate::mcp_services::LiveBridgeServices
            .control_call(Some("test"), "tools.get", &json!({}))
            .is_none()
    );
    assert!(
        crate::mcp_services::LiveBridgeServices
            .capture_ui_snapshot(Some("test"))
            .is_none()
    );
    let mut c = f.connection();
    start(&mut c);
    let ran = c
        .invoke(
            "run_script",
            json!({
                "script": r#"
                    const fonts = await pm.fonts.list();
                    const m = await pm.fonts.measure({ text: "Wave3C", size: 16 });
                    await pm.tools.set("pen");
                    const tool = await pm.tools.get();
                    return { fontCount: fonts.length, width: m.width, tool };
                "#
            }),
        )
        .expect("headless fallback works through McpServices");
    assert_eq!(ran["isError"], false, "{ran}");
    let fallback_tools: Value = serde_json::from_str(ran["content"][0]["text"].as_str().unwrap()).unwrap();
    assert!(fallback_tools["value"]["fontCount"].as_u64().unwrap() > 0);
    assert!(fallback_tools["value"]["width"].as_f64().unwrap() > 0.0);
    assert_eq!(fallback_tools["value"]["tool"]["tool"], "pen");

    // 2. Isolated bridge channel serves requests and cleanly returns None when no window matches.
    let (bridge, bridge_calls) = crate::panel_bridge::channel_isolated();
    let windows = crate::panel_bridge::Shared::default();
    cx.update(|cx| {
        crate::panel_bridge::serve_isolated(bridge_calls, windows, cx);
    });
    cx.run_until_parked();
    let worker = std::thread::spawn(move || {
        assert!(
            bridge
                .control_call(Some("unmatched-project"), "tools.get", &json!({}))
                .is_none()
        );
        assert!(bridge.capture_ui_snapshot(Some("unmatched-project")).is_none());
        assert!(
            bridge
                .restore_ui_snapshot(Some("unmatched-project"), &json!({}))
                .is_none()
        );
        assert!(
            bridge
                .extension_ready_health(Some("unmatched-project"), &[])
                .is_none()
        );
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !worker.is_finished() {
        assert!(
            std::time::Instant::now() < deadline,
            "isolated bridge calls stalled on UI loop"
        );
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    worker.join().unwrap();
}

/// A run without a project never captures a window with one open: with no
/// other window it is told so, and that refusal is one the end check knows.
#[gpui::test]
async fn a_run_without_a_project_captures_no_projects_window(cx: &mut gpui::TestAppContext) {
    use pm_mcp::automation::SurfaceHook;
    use crate::panel_bridge::own_window;
    let shown = |id: &str| Some(id.to_owned());
    assert_eq!(own_window([(shown("a"), 1), (None, 2), (None, 3)], None), Some(2));
    assert_eq!(own_window([(shown("a"), 1), (shown("b"), 2)], None), None);
    assert_eq!(own_window([(None, 1), (shown("b"), 2)], Some("b")), Some(2));
    assert_eq!(own_window([(None, 1), (shown("b"), 2)], Some("a")), None);

    cx.executor().allow_parking();
    let (bridge, calls) = crate::panel_bridge::channel_isolated();
    cx.update(|cx| crate::panel_bridge::serve_isolated(calls, Default::default(), cx));
    let worker = std::thread::spawn(move || {
        for panel in ["window", "home", "toolbar", "inspector"] {
            let refused = bridge
                .call("capture_panel", None, &json!({"panelId": panel}))
                .unwrap_err();
            assert!(refused.is_no_window(), "{panel}: {refused:?}");
            assert!(refused.message.contains("isn't attached to a project"), "{refused}");
        }
    });
    while !worker.is_finished() {
        cx.run_until_parked();
        std::thread::yield_now();
    }
    worker.join().unwrap();
}

#[test]
fn wave3c_mcp_services_control_plane_routing_and_atomic_rollback() {
    use pm_mcp::services::McpServices;
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Debug, Default, PartialEq)]
    struct MockLiveUi {
        tool: String,
        shape_variant: String,
        tool_defaults: Value,
        layout_preset: String,
        theme_mode: String,
        theme_tokens: Value,
        toolbar_hidden: bool,
        panel_header_timeline: bool,
        status_bar_visible: bool,
        timeline_chrome: Value,
        keymap_preset: String,
        bindings: Value,
        zoom: f64,
        pan: [f64; 2],
        channels: String,
        pps: f64,
        mode: String,
        snapping: bool,
        shy: bool,
        graph: bool,
        replaced_panels: std::collections::BTreeMap<String, String>,
    }

    struct MockServices {
        state: Arc<Mutex<MockLiveUi>>,
        calls: Arc<Mutex<Vec<String>>>,
        snapshots_captured: Arc<Mutex<usize>>,
        restores: Arc<Mutex<usize>>,
    }

    impl McpServices for MockServices {
        fn control_call(
            &self,
            _project: Option<&str>,
            op: &str,
            args: &Value,
        ) -> Option<pm_mcp::Result<Value>> {
            self.calls.lock().unwrap().push(op.to_string());
            let mut s = self.state.lock().unwrap();
            let res = match op {
                "tools.get" => json!({
                    "tool": s.tool,
                    "shapeVariant": s.shape_variant,
                    "defaults": s.tool_defaults,
                }),
                "tools.set" => {
                    s.tool = args["tool"].as_str().unwrap_or("select").to_string();
                    json!({ "tool": s.tool, "shapeVariant": s.shape_variant })
                }
                "tools.setDefaults" => {
                    s.tool_defaults = args.clone();
                    s.tool_defaults.clone()
                }
                "layout.get" => json!({ "preset": s.layout_preset }),
                "layout.set" => {
                    if let Some(id) = args.get("preset").or_else(|| args.get("id")).and_then(Value::as_str) {
                        s.layout_preset = id.to_string();
                    }
                    json!({ "preset": s.layout_preset })
                }
                "layout.closePanel" => {
                    let id = args["panelId"].as_str().unwrap_or_default();
                    if id.eq_ignore_ascii_case("settings") {
                        return Some(Err(pm_mcp::Error::invalid("settings cannot be closed")));
                    }
                    json!({ "closed": id })
                }
                "workspace.list" => json!([{ "id": "editing", "name": "Editing" }]),
                "workspace.get" => json!({ "id": s.layout_preset }),
                "workspace.activate" => {
                    s.layout_preset = args["id"].as_str().unwrap_or("editing").to_string();
                    json!({ "id": s.layout_preset })
                }
                "theme.get" => json!({ "mode": s.theme_mode, "tokens": s.theme_tokens }),
                "theme.setMode" => {
                    s.theme_mode = args["mode"].as_str().unwrap_or("dark").to_string();
                    json!({ "mode": s.theme_mode, "tokens": s.theme_tokens })
                }
                "theme.patch" => {
                    s.theme_tokens = args.get("tokens").cloned().unwrap_or_else(|| args.clone());
                    json!({ "mode": s.theme_mode, "tokens": s.theme_tokens })
                }
                "chrome.toolbar.get" | "chrome.toolbar.set" => {
                    let p = args.get("patch").unwrap_or(args);
                    if let Some(arr) = p.get("hidden").and_then(Value::as_array) {
                        s.toolbar_hidden = !arr.is_empty();
                    } else if let Some(h) = p.get("hidden").and_then(Value::as_bool) {
                        s.toolbar_hidden = h;
                    }
                    json!({ "hidden": s.toolbar_hidden })
                }
                "chrome.panelHeaders.get" | "chrome.panelHeaders.set" => {
                    if args.get("panelId").and_then(Value::as_str) == Some("settings") {
                        return Some(Err(pm_mcp::Error::invalid("settings panel header cannot be changed")));
                    }
                    let vis = args
                        .get("patch")
                        .and_then(|p| p.get("hidden"))
                        .and_then(Value::as_bool)
                        .map(|h| !h)
                        .or_else(|| args.get("visible").and_then(Value::as_bool));
                    if let Some(v) = vis {
                        s.panel_header_timeline = v;
                    }
                    json!({ "timeline": s.panel_header_timeline })
                }
                "chrome.statusBar.get" | "chrome.statusBar.set" => {
                    let p = args.get("patch").unwrap_or(args);
                    if let Some(v) = p.get("visible").and_then(Value::as_bool) {
                        s.status_bar_visible = v;
                    }
                    json!({ "visible": s.status_bar_visible })
                }
                "chrome.timeline.get" | "chrome.timeline.set" => {
                    let p = args.get("patch").unwrap_or(args);
                    if !p.as_object().is_some_and(|o| o.is_empty()) {
                        s.timeline_chrome = p.clone();
                    }
                    s.timeline_chrome.clone()
                }
                "keymap.get" => {
                    json!({ "preset": s.keymap_preset, "bindings": s.bindings })
                }
                "keymap.bind" => {
                    s.bindings = args.clone();
                    json!({ "preset": s.keymap_preset, "bindings": s.bindings })
                }
                "keymap.unbind" => {
                    s.bindings = json!({});
                    json!({ "preset": s.keymap_preset, "bindings": s.bindings })
                }
                "keymap.conflicts" => json!([]),
                "viewport.get" | "viewport.set" => {
                    let p = args.get("patch").unwrap_or(args);
                    if let Some(z) = p.get("zoom").and_then(Value::as_f64) {
                        s.zoom = z;
                    }
                    if let Some(ch) = p.get("channels").and_then(Value::as_str) {
                        s.channels = ch.to_string();
                    }
                    json!({ "zoom": s.zoom, "pan": s.pan, "channels": s.channels })
                }
                "timelineUi.get" | "timelineUi.set" => {
                    let p = args.get("patch").unwrap_or(args);
                    if let Some(p_val) = p.get("pps").and_then(Value::as_f64) {
                        s.pps = p_val;
                    }
                    if let Some(m) = p.get("mode").and_then(Value::as_str) {
                        s.mode = m.to_string();
                    }
                    if let Some(v) = p.get("snapping").and_then(Value::as_bool) {
                        s.snapping = v;
                    }
                    if let Some(v) = p.get("shy").and_then(Value::as_bool) {
                        s.shy = v;
                    }
                    if let Some(v) = p.get("graph").and_then(Value::as_bool) {
                        s.graph = v;
                    }
                    json!({
                        "pps": s.pps, "mode": s.mode, "snapping": s.snapping, "shy": s.shy, "graph": s.graph
                    })
                }
                "fonts.list" => json!(["Inter", "SF Pro"]),
                "fonts.measure" => json!({ "width": 42.0, "height": 18.0 }),
                "panels.slots" => json!([{ "id": "viewer", "kind": "builtin" }]),
                "panels.listRegistered" => json!([{ "id": "custom.panel", "name": "Custom Panel" }]),
                "panels.replace" => {
                    let b = args["builtinId"].as_str().unwrap_or_default().to_string();
                    if b.eq_ignore_ascii_case("settings") {
                        return Some(Err(pm_mcp::Error::invalid("settings cannot be replaced")));
                    }
                    let r = args["replacementId"].as_str().unwrap_or_default().to_string();
                    s.replaced_panels.insert(b, r);
                    json!({ "replaced": s.replaced_panels })
                }
                "panels.restore" => {
                    let b = args["builtinId"].as_str().unwrap_or_default();
                    s.replaced_panels.remove(b);
                    json!({ "restored": b })
                }
                _ => return None,
            };
            Some(Ok(res))
        }

        fn capture_ui_snapshot(&self, _project: Option<&str>) -> Option<pm_mcp::Result<Value>> {
            *self.snapshots_captured.lock().unwrap() += 1;
            let s = self.state.lock().unwrap();
            Some(Ok(json!({
                "tool": s.tool,
                "layoutPreset": s.layout_preset,
                "themeMode": s.theme_mode,
                "toolbarHidden": s.toolbar_hidden,
                "zoom": s.zoom,
                "channels": s.channels,
                "pps": s.pps,
                "mode": s.mode,
                "keymapPreset": s.keymap_preset,
            })))
        }

        fn restore_ui_snapshot(
            &self,
            _project: Option<&str>,
            snapshot: &Value,
        ) -> Option<pm_mcp::Result<()>> {
            *self.restores.lock().unwrap() += 1;
            let mut s = self.state.lock().unwrap();
            s.tool = snapshot["tool"].as_str().unwrap_or("select").to_string();
            s.layout_preset = snapshot["layoutPreset"].as_str().unwrap_or("editing").to_string();
            s.theme_mode = snapshot["themeMode"].as_str().unwrap_or("dark").to_string();
            s.toolbar_hidden = snapshot["toolbarHidden"].as_bool().unwrap_or(false);
            s.zoom = snapshot["zoom"].as_f64().unwrap_or(1.0);
            s.channels = snapshot["channels"].as_str().unwrap_or("rgba").to_string();
            s.pps = snapshot["pps"].as_f64().unwrap_or(100.0);
            s.mode = snapshot["mode"].as_str().unwrap_or("layers").to_string();
            s.keymap_preset = snapshot["keymapPreset"].as_str().unwrap_or("default").to_string();
            Some(Ok(()))
        }
    }

    let state = Arc::new(Mutex::new(MockLiveUi {
        tool: "select".into(),
        layout_preset: "editing".into(),
        theme_mode: "dark".into(),
        zoom: 1.0,
        channels: "rgba".into(),
        pps: 100.0,
        mode: "layers".into(),
        keymap_preset: "default".into(),
        ..Default::default()
    }));
    let calls = Arc::new(Mutex::new(Vec::new()));
    let snapshots_captured = Arc::new(Mutex::new(0usize));
    let restores = Arc::new(Mutex::new(0usize));

    let f = Fixture::new();
    {
        let mut auto = f.tools.automation.lock().unwrap();
        auto.services = Some(Arc::new(MockServices {
            state: state.clone(),
            calls: calls.clone(),
            snapshots_captured: snapshots_captured.clone(),
            restores: restores.clone(),
        }));
    }
    let mut c = f.connection();
    start(&mut c);

    // 1. Mutate every pm.* control domain inside run_script
    let ran = c
        .invoke(
            "run_script",
            json!({
                "script": r##"
                await pm.tools.set("pen");
                await pm.tools.setDefaults("shape", { cornerRadius: 12 });
                await pm.layout.set({ preset: "color" });
                await pm.workspace.activate("animation");
                await pm.theme.setMode("light");
                await pm.theme.patch({ accent: "#33aaee" });
                await pm.chrome.toolbar.set({ hidden: ["share"] });
                await pm.chrome.panelHeaders.set("timeline", { hidden: true });
                await pm.chrome.statusBar.set({ visible: false });
                await pm.chrome.timeline.set({ rowHeight: 32, clipRadius: 6 });
                await pm.keymap.get();
                await pm.keymap.bind({ command: "play", keys: "k" });
                await pm.viewport.set({ zoom: 2.5, channels: "alpha" });
                await pm.timelineUi.set({ pps: 180, mode: "tracks", snapping: true, shy: true, graph: true });
                await pm.fonts.list();
                await pm.fonts.measure({ text: "Hi", size: 14 });
                await pm.panels.slots();
                await pm.panels.listRegistered();
                await pm.panels.replace("inspector", "custom.panel");
            "##
            }),
        )
        .expect("all 10 control domains execute through live McpServices");
    assert_eq!(ran["isError"], false, "{ran}");

    {
        let s = state.lock().unwrap();
        assert_eq!(s.tool, "pen");
        assert_eq!(s.layout_preset, "animation");
        assert_eq!(s.theme_mode, "light");
        assert!(s.toolbar_hidden);
        assert_eq!(s.zoom, 2.5);
        assert_eq!(s.channels, "alpha");
        assert_eq!(s.pps, 180.0);
        assert_eq!(s.mode, "tracks");
        assert_eq!(s.replaced_panels.get("inspector").map(String::as_str), Some("custom.panel"));
    }

    // 2. Throw inside run_script after mutating live UI -> automatic atomic snapshot rollback
    let err = c
        .invoke(
            "run_script",
            json!({
                "script": r#"
                    await pm.tools.set("text");
                    await pm.theme.setMode("dark");
                    await pm.viewport.set({ zoom: 4.0, channels: "red" });
                    throw new Error("boom");
                "#
            }),
        )
        .unwrap();
    assert_eq!(err["isError"], true, "{err}");
    assert!(err["content"][0]["text"].as_str().unwrap_or_default().contains("boom"), "{err}");
    assert!(*snapshots_captured.lock().unwrap() >= 1);
    assert!(*restores.lock().unwrap() >= 1);
    {
        let s = state.lock().unwrap();
        assert_eq!(s.tool, "pen", "failed script must roll back live tool");
        assert_eq!(s.theme_mode, "light", "failed script must roll back live theme");
        assert_eq!(s.zoom, 2.5, "failed script must roll back live viewport zoom");
        assert_eq!(s.channels, "alpha", "failed script must roll back live viewport channels");
    }

    // 3. Settings protection propagates directly from live McpServices
    let settings_err = c
        .invoke(
            "run_script",
            json!({
                "script": r#"await pm.panels.replace("settings", "custom.panel");"#
            }),
        )
        .unwrap();
    assert_eq!(settings_err["isError"], true, "{settings_err}");
    assert!(settings_err["content"][0]["text"].as_str().unwrap_or_default().contains("settings"), "{settings_err}");

    // 4. Nested pm.change(...) that throws triggers change.rollback -> restores UI snapshot atomically
    let restores_before_subtx = *restores.lock().unwrap();
    let nested_ran = c
        .invoke(
            "run_script",
            json!({
                "script": r#"
                    await pm.tools.set("hand");
                    let caught = false;
                    try {
                        await pm.change("UI SubTx", async () => {
                            await pm.tools.set("zoom");
                            await pm.theme.setMode("dark");
                            await pm.viewport.set({ zoom: 8.0, channels: "blue" });
                            throw new Error("inner abort");
                        });
                    } catch (e) {
                        caught = String(e).includes("inner abort");
                    }
                    return { caught, toolAfter: (await pm.tools.get()).tool };
                "#
            }),
        )
        .unwrap();
    assert_eq!(nested_ran["isError"], false, "{nested_ran}");
    let nested_val: Value = serde_json::from_str(nested_ran["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(nested_val["value"]["caught"], true);
    assert_eq!(nested_val["value"]["toolAfter"], "hand");
    assert!(*restores.lock().unwrap() > restores_before_subtx);
    {
        let s = state.lock().unwrap();
        assert_eq!(s.tool, "hand", "outer tool change stays intact after inner pm.change rollback");
        assert_eq!(s.theme_mode, "light", "inner pm.change rollback restores theme");
        assert_eq!(s.zoom, 2.5, "inner pm.change rollback restores viewport zoom");
        assert_eq!(s.channels, "alpha", "inner pm.change rollback restores viewport channels");
    }

    // Ensure every major op routed to MpcServices::control_call
    let seen = calls.lock().unwrap();
    for expected in [
        "tools.set",
        "tools.setDefaults",
        "layout.set",
        "workspace.activate",
        "theme.setMode",
        "theme.patch",
        "chrome.toolbar.set",
        "chrome.panelHeaders.set",
        "chrome.statusBar.set",
        "chrome.timeline.set",
        "keymap.get",
        "keymap.bind",
        "viewport.set",
        "timelineUi.set",
        "fonts.list",
        "fonts.measure",
        "panels.slots",
        "panels.listRegistered",
        "panels.replace",
    ] {
        assert!(seen.iter().any(|op| op == expected), "missing routed op: {expected}");
    }
}

/// Table test exercising every shared control-plane operation across all three
/// host routes (extension `ext.*`, live MCP `panel_bridge`, headless MCP
/// `SessionControlPlane`) and recording both shared invariants and intentional
/// host-visible differences.
///
/// Unoptimised, the many values of this one function take a little over the
/// 2 MB of stack a test's thread has: it runs on a thread of its own.
#[test]
fn control_plane_three_host_parity_table() {
    std::thread::Builder::new()
        .stack_size(4 << 20)
        .spawn(|| {
            let mut cx = gpui::TestAppContext::single();
            three_host_parity_table(&mut cx);
            cx.run_until_parked();
            cx.quit();
        })
        .unwrap()
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
}

fn three_host_parity_table(cx: &mut gpui::TestAppContext) {
    use gpui::px;
    use pm_mcp::control_plane::{SessionControlPlane, dispatch_local_control};
    use pm_shell::view::Editor;

    cx.executor().allow_parking();

    fn make_editor(cx: &mut gpui::TestAppContext) -> gpui::Entity<Editor> {
        let (editor, vcx) = cx.add_window_view(|_, cx| {
            Editor::new(crate::v4_view_tests::tokens(), None, cx)
        });
        let mut vcx = vcx.clone();
        vcx.simulate_resize(gpui::size(px(1440.), px(900.)));
        vcx.simulate_events_in_frame(std::iter::empty::<gpui::MouseMoveEvent>());
        editor
    }

    let ext_editor = make_editor(cx);
    let live_editor = make_editor(cx);
    let mut headless = SessionControlPlane::default();

    let call_ext = |cx: &mut gpui::TestAppContext, op: &str, args: Value| -> std::result::Result<Value, String> {
        cx.update(|cx| crate::builtins::dispatch_ext_editor_control_plane(&ext_editor, op, &args, cx))
    };
    let call_live = |cx: &mut gpui::TestAppContext, op: &str, args: Value| -> std::result::Result<Value, String> {
        cx.update(|cx| {
            crate::panel_bridge::dispatch_live_editor_control_plane(&live_editor, op, &args, cx)
                .map_err(|e| e.to_string())
        })
    };
    let call_headless = |cp: &mut SessionControlPlane, op: &str, args: Value| -> std::result::Result<Value, String> {
        dispatch_local_control(cp, op, &args).map_err(|e| e.to_string())
    };

    // --- 1. layout.get & layout.set ---
    let ext_l = call_ext(cx, "ext.layout.get", json!({})).unwrap();
    let live_l = call_live(cx, "layout.get", json!({})).unwrap();
    let head_l = call_headless(&mut headless, "layout.get", json!({})).unwrap();
    assert!(ext_l.get("docks").is_some());
    assert!(ext_l.get("fullWidthBottom").is_none(), "ext returns raw layout_spec");
    assert!(live_l.get("fullWidthBottom").is_some(), "live returns enriched layout");
    assert!(head_l.get("fullWidthBottom").is_some(), "headless returns enriched layout");
    assert_eq!(live_l["docks"], head_l["docks"]);

    let ext_ls = call_ext(cx, "ext.layout.set", json!({ "spec": { "fullWidthBottom": true } })).unwrap();
    let live_ls = call_live(cx, "layout.set", json!({ "spec": { "fullWidthBottom": true } })).unwrap();
    let head_ls = call_headless(&mut headless, "layout.set", json!({ "spec": { "fullWidthBottom": true } })).unwrap();
    assert_eq!(ext_ls["full_width_bottom"], true);
    assert_eq!(live_ls["fullWidthBottom"], true);
    assert_eq!(head_ls["fullWidthBottom"], true);

    // --- 2. layout.movePanel, layout.tabWith, layout.setSizes ---
    assert!(call_ext(cx, "ext.layout.movePanel", json!({ "panelId": "assets", "dockId": "right" })).is_ok());
    assert!(call_live(cx, "layout.movePanel", json!({ "panelId": "assets", "target": "right" })).is_ok());
    assert!(call_headless(&mut headless, "layout.movePanel", json!({ "panelId": "assets", "target": "right" })).is_ok());
    // Protected settings guard across all three
    assert!(call_ext(cx, "ext.layout.movePanel", json!({ "panelId": "settings", "dockId": "right" })).is_err());
    assert!(call_live(cx, "layout.movePanel", json!({ "panelId": "settings", "target": "right" })).is_err());
    assert!(call_headless(&mut headless, "layout.movePanel", json!({ "panelId": "settings", "target": "right" })).is_err());

    assert!(call_ext(cx, "ext.layout.tabWith", json!({ "panelId": "assets", "targetId": "inspector" })).is_ok());
    assert!(call_live(cx, "layout.tabWith", json!({ "panelId": "assets", "targetId": "inspector" })).is_ok());
    assert!(call_headless(&mut headless, "layout.tabWith", json!({ "panelId": "assets", "targetId": "inspector" })).is_ok());

    assert!(call_ext(cx, "ext.layout.setSizes", json!({ "dockId": "right", "dockSize": 340 })).is_ok());
    assert!(call_live(cx, "layout.setSizes", json!({ "right": 340 })).is_ok());
    assert!(call_headless(&mut headless, "layout.setSizes", json!({ "right": 340 })).is_ok());

    // --- 3. layout.collapse, layout.maximize, layout.close, layout.open ---
    assert!(call_ext(cx, "ext.layout.collapse", json!({ "panelId": "timeline", "collapsed": true })).is_ok());
    assert!(call_live(cx, "layout.collapse", json!({ "panelId": "timeline", "collapsed": true })).is_ok());
    assert!(call_headless(&mut headless, "layout.collapse", json!({ "panelId": "timeline", "collapsed": true })).is_ok());
    assert!(call_ext(cx, "ext.layout.collapse", json!({ "panelId": "timeline", "collapsed": false })).is_ok());
    assert!(call_live(cx, "layout.collapse", json!({ "panelId": "timeline", "collapsed": false })).is_ok());
    assert!(call_headless(&mut headless, "layout.collapse", json!({ "panelId": "timeline", "collapsed": false })).is_ok());
    // Dock collapse works on live and headless
    assert!(call_live(cx, "layout.collapse", json!({ "id": "right", "collapsed": true })).is_ok());
    assert!(call_live(cx, "layout.collapse", json!({ "id": "right", "collapsed": false })).is_ok());
    assert!(call_headless(&mut headless, "layout.collapse", json!({ "id": "right", "collapsed": true })).is_ok());
    assert!(call_headless(&mut headless, "layout.collapse", json!({ "id": "right", "collapsed": false })).is_ok());

    let ext_max = call_ext(cx, "ext.layout.maximize", json!({ "panelId": "timeline" })).unwrap();
    let live_max = call_live(cx, "layout.maximize", json!({ "panelId": "timeline" })).unwrap();
    let head_max = call_headless(&mut headless, "layout.maximize", json!({ "panelId": "timeline" })).unwrap();
    assert_eq!(ext_max["maximized_panel"], "timeline");
    assert_eq!(live_max["maximizedPanel"], "timeline");
    assert_eq!(head_max["maximizedPanel"], "timeline");
    assert!(call_ext(cx, "ext.layout.maximize", json!({})).is_ok());
    assert!(call_live(cx, "layout.maximize", json!({})).is_ok());
    assert!(call_headless(&mut headless, "layout.maximize", json!({})).is_ok());

    assert!(call_ext(cx, "ext.layout.close", json!({ "panelId": "assets" })).is_ok());
    assert!(call_live(cx, "layout.close", json!({ "panelId": "assets" })).is_ok());
    assert!(call_headless(&mut headless, "layout.close", json!({ "panelId": "assets" })).is_ok());
    // Idempotency difference on closing already-closed panel: ext errors, live/headless succeed
    assert!(call_ext(cx, "ext.layout.close", json!({ "panelId": "assets" })).is_err());
    assert!(call_live(cx, "layout.close", json!({ "panelId": "assets" })).is_ok());
    assert!(call_headless(&mut headless, "layout.close", json!({ "panelId": "assets" })).is_ok());

    assert!(call_ext(cx, "ext.layout.open", json!({ "panelId": "assets" })).is_ok());
    assert!(call_live(cx, "layout.open", json!({ "panelId": "assets" })).is_ok());
    assert!(call_headless(&mut headless, "layout.open", json!({ "panelId": "assets" })).is_ok());

    // --- 4. layout.popout (host default rect & shape differences) & layout.dockFloating ---
    let ext_pop = call_ext(cx, "ext.layout.popout", json!({ "panelId": "assets" })).unwrap();
    let live_pop = call_live(cx, "layout.popout", json!({ "panelId": "assets" })).unwrap();
    let head_pop = call_headless(&mut headless, "layout.popout", json!({ "panelId": "assets" })).unwrap();
    assert!(ext_pop.get("id").is_none());
    assert_eq!((&ext_pop["x"], &ext_pop["y"], &ext_pop["width"], &ext_pop["height"]), (&json!(120.0), &json!(120.0), &json!(320.0), &json!(420.0)));
    assert_eq!(live_pop["id"], "assets");
    assert_eq!((&live_pop["x"], &live_pop["y"], &live_pop["width"], &live_pop["height"]), (&json!(120.0), &json!(120.0), &json!(340.0), &json!(480.0)));
    assert_eq!(head_pop["id"], "assets");
    assert_eq!((&head_pop["x"], &head_pop["y"], &head_pop["width"], &head_pop["height"]), (&json!(100.0), &json!(100.0), &json!(360.0), &json!(520.0)));

    // dockFloating requires dockId on ext, defaults to "right" on live & headless
    assert!(call_ext(cx, "ext.layout.dockFloating", json!({ "panelId": "assets" })).is_err());
    assert!(call_ext(cx, "ext.layout.dockFloating", json!({ "panelId": "assets", "dockId": "left" })).is_ok());
    assert!(call_live(cx, "layout.dockFloating", json!({ "panelId": "assets" })).is_ok());
    assert!(call_headless(&mut headless, "layout.dockFloating", json!({ "panelId": "assets" })).is_ok());

    // --- 5. workspace.* ---
    let ext_wl = call_ext(cx, "ext.workspace.list", json!({})).unwrap();
    let live_wl = call_live(cx, "workspace.list", json!({})).unwrap();
    let head_wl = call_headless(&mut headless, "workspace.list", json!({})).unwrap();
    assert!(ext_wl.get("activeWorkspaceId").is_some() && ext_wl["workspaces"].is_array());
    assert!(live_wl.is_array());
    assert!(head_wl.is_array());

    let ext_wg = call_ext(cx, "ext.workspace.get", json!({})).unwrap();
    let live_wg = call_live(cx, "workspace.get", json!({})).unwrap();
    let head_wg = call_headless(&mut headless, "workspace.get", json!({})).unwrap();
    assert!(ext_wg.is_object());
    assert_eq!(live_wg["active"], true);
    assert!(live_wg["layout"]["fullWidthBottom"].is_boolean());
    assert_eq!(head_wg["active"], true);
    assert!(head_wg["layout"]["fullWidthBottom"].is_boolean());

    let ext_wc = call_ext(cx, "ext.workspace.create", json!({ "name": "Table WS" })).unwrap();
    let live_wc = call_live(cx, "workspace.create", json!({ "name": "Table WS" })).unwrap();
    let head_wc = call_headless(&mut headless, "workspace.create", json!({ "name": "Table WS" })).unwrap();
    let ext_ws_id = ext_wc["id"].as_str().expect("ext create returns full record").to_owned();
    let live_ws_id = live_wc.as_str().expect("live create returns id string").to_owned();
    let head_ws_id = head_wc.as_str().expect("headless create returns id string").to_owned();

    assert!(call_ext(cx, "ext.workspace.activate", json!({ "id": ext_ws_id })).is_ok());
    assert!(call_live(cx, "workspace.activate", json!({ "id": live_ws_id })).is_ok());
    assert!(call_headless(&mut headless, "workspace.activate", json!({ "id": head_ws_id })).is_ok());

    assert!(call_ext(cx, "ext.workspace.rename", json!({ "id": ext_ws_id, "name": "Table WS 2" })).is_ok());
    assert!(call_live(cx, "workspace.rename", json!({ "id": live_ws_id, "newName": "Table WS 2" })).is_ok());
    assert!(call_headless(&mut headless, "workspace.rename", json!({ "id": head_ws_id, "newName": "Table WS 2" })).is_ok());

    let ext_dup = call_ext(cx, "ext.workspace.duplicate", json!({ "id": ext_ws_id, "name": "Dup" })).unwrap();
    let live_dup = call_live(cx, "workspace.duplicate", json!({ "id": live_ws_id, "name": "Dup" })).unwrap();
    let head_dup = call_headless(&mut headless, "workspace.duplicate", json!({ "id": head_ws_id, "name": "Dup" })).unwrap();
    let ext_dup_id = ext_dup["id"].as_str().unwrap().to_owned();
    let live_dup_id = live_dup.as_str().unwrap().to_owned();
    let head_dup_id = head_dup.as_str().unwrap().to_owned();

    let ext_exp = call_ext(cx, "ext.workspace.export", json!({ "id": ext_dup_id })).unwrap();
    let live_exp = call_live(cx, "workspace.export", json!({ "id": live_dup_id })).unwrap();
    let head_exp = call_headless(&mut headless, "workspace.export", json!({ "id": head_dup_id })).unwrap();
    assert!(ext_exp.is_object(), "ext export returns JSON object");
    assert!(live_exp.is_string(), "live export returns JSON string");
    assert!(head_exp.is_string(), "headless export returns JSON string");

    let ext_imp = call_ext(cx, "ext.workspace.import", json!({ "json": ext_exp })).unwrap();
    let live_imp = call_live(cx, "workspace.import", json!({ "json": live_exp })).unwrap();
    let head_imp = call_headless(&mut headless, "workspace.import", json!({ "json": head_exp })).unwrap();
    assert!(ext_imp["id"].is_string());
    assert!(live_imp.is_string());
    assert!(head_imp.is_string());

    let ext_del = call_ext(cx, "ext.workspace.delete", json!({ "id": ext_dup_id })).unwrap();
    let live_del = call_live(cx, "workspace.delete", json!({ "id": live_dup_id })).unwrap();
    let head_del = call_headless(&mut headless, "workspace.delete", json!({ "id": head_dup_id })).unwrap();
    assert_eq!(ext_del, json!({ "deleted": ext_dup_id }));
    assert_eq!(live_del, json!({ "deleted": true, "id": live_dup_id }));
    assert_eq!(head_del, json!({ "deleted": true, "id": head_dup_id }));

    // Preset selectors are available only to the extension host.
    for (op, args) in [
        ("workspace.applyPreset", json!({"id":"after-effects"})),
        ("workspace.activate", json!({"id":"fcpx"})),
        ("keymap.presets", json!({})),
        ("keymap.setPreset", json!({"id":"after-effects"})),
        ("keymap.set", json!({"keymap":{"preset":"premiere-pro","bindings":[]}})),
        ("controls.preset", json!({"name":"flat-square"})),
    ] {
        assert!(call_live(cx, op, args.clone()).is_err(), "{op}");
        assert!(call_headless(&mut headless, op, args).is_err(), "{op}");
    }

    assert!(call_ext(cx, "ext.workspace.reset", json!({ "id": "design" })).is_ok());
    assert!(call_live(cx, "workspace.reset", json!({ "id": "design" })).is_ok());
    assert!(call_headless(&mut headless, "workspace.reset", json!({ "id": "design" })).is_ok());

    // --- 6. theme.* ---
    let ext_tg = call_ext(cx, "ext.theme.get", json!({})).unwrap();
    let live_tg = call_live(cx, "theme.get", json!({})).unwrap();
    let head_tg = call_headless(&mut headless, "theme.get", json!({})).unwrap();
    assert!(ext_tg.get("tokens").is_some() && ext_tg.get("resolvedDark").is_none());
    assert!(live_tg.get("tokens").is_some() && live_tg.get("resolvedDark").is_some());
    assert!(head_tg.get("resolvedDark").is_some() && head_tg.get("schemaCount").is_some() && head_tg.get("tokens").is_none());

    let ext_tm = call_ext(cx, "ext.theme.setMode", json!({ "mode": "light" })).unwrap();
    let live_tm = call_live(cx, "theme.setMode", json!({ "mode": "light" })).unwrap();
    let head_tm = call_headless(&mut headless, "theme.setMode", json!({ "mode": "light" })).unwrap();
    assert_eq!(ext_tm["mode"], "light");
    assert_eq!(live_tm["mode"], "light");
    assert_eq!(head_tm["mode"], "light");

    let ext_tp = call_ext(cx, "ext.theme.patch", json!({ "tokens": { "colors.accent": "#2288ee" } })).unwrap();
    let live_tp = call_live(cx, "theme.patch", json!({ "tokens": { "colors.accent": "#2288ee" } })).unwrap();
    let head_tp = call_headless(&mut headless, "theme.patch", json!({ "tokens": { "colors.accent": "#2288ee" } })).unwrap();
    assert!(ext_tp.get("override").is_some() && ext_tp.get("tokens").is_some());
    assert_eq!(live_tp["dark"]["colors.accent"], "#2288EE");
    assert_eq!(head_tp["dark"]["colors.accent"], "#2288EE");

    let ext_css = call_ext(cx, "ext.theme.applyCss", json!({ "css": "/* t */" })).unwrap();
    let live_css = call_live(cx, "theme.applyCss", json!({ "css": "/* t */" })).unwrap();
    let head_css = call_headless(&mut headless, "theme.applyCss", json!({ "css": "/* t */" })).unwrap();
    assert_eq!(ext_css, json!({ "customCss": "/* t */" }));
    assert_eq!(live_css["customCss"], "/* t */");
    assert_eq!(head_css["customCss"], "/* t */");

    assert!(call_ext(cx, "ext.theme.reset", json!({})).is_ok());
    assert!(call_live(cx, "theme.reset", json!({})).is_ok());
    assert!(call_headless(&mut headless, "theme.reset", json!({})).is_ok());

    assert!(call_ext(cx, "ext.theme.schema", json!({})).unwrap().is_array());
    assert!(call_live(cx, "theme.schema", json!({})).unwrap().is_array());

    // --- 7. chrome.* ---
    // Give each host the same explicit order before patching visibility.
    let toolbar = json!({ "order": ["tools", "add", "title"] });
    call_ext(cx, "ext.chrome.toolbar.set", toolbar.clone()).unwrap();
    call_live(cx, "chrome.toolbar.set", toolbar.clone()).unwrap();
    call_headless(&mut headless, "chrome.toolbar.set", toolbar.clone()).unwrap();
    let ext_tb = call_ext(cx, "ext.chrome.toolbar.set", json!({ "hidden": ["share"] })).unwrap();
    let live_tb = call_live(cx, "chrome.toolbar.set", json!({ "hidden": ["share"] })).unwrap();
    let head_tb = call_headless(&mut headless, "chrome.toolbar.set", json!({ "hidden": ["share"] })).unwrap();
    assert_eq!(ext_tb["hidden"], json!(["share"]));
    assert_eq!(live_tb["hidden"], json!(["share"]));
    assert_eq!(head_tb["hidden"], json!(["share"]));
    // Protected settings cannot be hidden in toolbar on ext & live
    assert!(call_ext(cx, "ext.chrome.toolbar.set", json!({ "hidden": ["settings"] })).is_err());
    assert!(call_live(cx, "chrome.toolbar.set", json!({ "hidden": ["settings"] })).is_err());

    let ext_tbg = call_ext(cx, "ext.chrome.toolbar.get", json!({})).unwrap();
    let live_tbg = call_live(cx, "chrome.toolbar.get", json!({})).unwrap();
    let head_tbg = call_headless(&mut headless, "chrome.toolbar.get", json!({})).unwrap();
    // Extension toolbar.set replaces the override; live & headless merge into the existing override.
    assert_eq!(ext_tbg["hidden"], json!(["share"]));
    assert!(ext_tbg["order"].is_null());
    assert_eq!(live_tbg, head_tbg);
    assert_eq!(live_tbg["order"], toolbar["order"]);

    assert!(call_ext(cx, "ext.chrome.panelHeaders", json!({ "panelId": "timeline", "title": "Tracks" })).is_ok());
    let live_ph = call_live(cx, "chrome.panelHeaders.set", json!({ "panelId": "timeline", "title": "Tracks" })).unwrap();
    let head_ph = call_headless(&mut headless, "chrome.panelHeaders.set", json!({ "panelId": "timeline", "title": "Tracks" })).unwrap();
    assert_eq!(live_ph["timeline"]["title"], "Tracks");
    assert_eq!(head_ph["timeline"]["title"], "Tracks");
    assert!(call_ext(cx, "ext.chrome.panelHeaders", json!({ "clear": true, "panelId": "timeline" })).is_ok());
    assert!(call_live(cx, "chrome.panelHeaders.clear", json!({ "panelId": "timeline" })).is_ok());
    assert!(call_headless(&mut headless, "chrome.panelHeaders.clear", json!({ "panelId": "timeline" })).is_ok());

    let ext_sb = call_ext(cx, "ext.chrome.statusBar", json!({ "visible": false })).unwrap();
    let live_sb = call_live(cx, "chrome.statusBar.set", json!({ "visible": false })).unwrap();
    let head_sb = call_headless(&mut headless, "chrome.statusBar.set", json!({ "visible": false })).unwrap();
    assert_eq!(ext_sb["visible"], false);
    assert_eq!(live_sb["visible"], false);
    assert_eq!(head_sb["visible"], false);

    let live_str = call_live(cx, "chrome.strings.set", json!({ "strings": { "Timeline": "Sequence" } })).unwrap();
    let head_str = call_headless(&mut headless, "chrome.strings.set", json!({ "strings": { "Timeline": "Sequence" } })).unwrap();
    assert_eq!(live_str, head_str);
    assert_eq!(call_live(cx, "chrome.strings.clear", json!({})).unwrap(), json!({}));
    assert_eq!(call_headless(&mut headless, "chrome.strings.clear", json!({})).unwrap(), json!({}));

    let live_tl = call_live(cx, "chrome.timeline.set", json!({ "rowHeight": 34 })).unwrap();
    let head_tl = call_headless(&mut headless, "chrome.timeline.set", json!({ "rowHeight": 34 })).unwrap();
    assert_eq!(live_tl["rowHeight"], 34.0);
    assert_eq!(head_tl["rowHeight"], 34.0);

    // --- 8. keymap.* ---
    let ext_kg = call_ext(cx, "ext.keymap.get", json!({})).unwrap();
    let live_kg = call_live(cx, "keymap.get", json!({})).unwrap();
    let head_kg = call_headless(&mut headless, "keymap.get", json!({})).unwrap();
    assert!(ext_kg.get("conflicts").is_none());
    assert!(live_kg.get("conflicts").is_some());
    assert!(head_kg.get("conflicts").is_some());

    let ext_kp = call_ext(cx, "ext.keymap.presets", json!({})).unwrap();
    assert!(ext_kp["presets"].is_array() && ext_kp["presets"][0].get("label").is_some());

    assert!(call_ext(cx, "ext.keymap.setPreset", json!({ "presetId": "after-effects" })).is_ok());

    assert!(call_ext(cx, "ext.keymap.bind", json!({ "command": "toolText", "keys": ["cmd+shift+9"] })).is_ok());
    assert!(call_live(cx, "keymap.bind", json!({ "command": "toolText", "keys": ["cmd+shift+9"] })).is_ok());
    assert!(call_headless(&mut headless, "keymap.bind", json!({ "command": "toolText", "keys": ["cmd+shift+9"] })).is_ok());

    assert!(call_ext(cx, "ext.keymap.unbind", json!({ "command": "toolText", "keys": ["cmd+shift+9"] })).is_ok());
    assert!(call_live(cx, "keymap.unbind", json!({ "command": "toolText", "keys": ["cmd+shift+9"] })).is_ok());
    assert!(call_headless(&mut headless, "keymap.unbind", json!({ "command": "toolText", "keys": ["cmd+shift+9"] })).is_ok());

    assert!(call_ext(cx, "ext.keymap.conflicts", json!({})).unwrap()["conflicts"].is_array());
    assert!(call_live(cx, "keymap.conflicts", json!({})).unwrap().is_array());
    assert!(call_headless(&mut headless, "keymap.conflicts", json!({})).unwrap().is_array());

    // --- 9. controls.* ---
    let mut ext_ci = call_ext(cx, "ext.controls.inventory", json!({})).unwrap();
    let live_ci = call_live(cx, "controls.inventory", json!({})).unwrap();
    let head_ci = call_headless(&mut headless, "controls.inventory", json!({})).unwrap();
    assert!(ext_ci.as_object_mut().unwrap().remove("validPresets").is_some());
    assert_eq!(ext_ci, live_ci);
    assert_eq!(live_ci, head_ci);

    let style = json!({ "target": "toolbar.tools", "style": { "material": "flat", "radius": 4 } });
    assert_eq!(
        call_ext(cx, "ext.controls.set", style.clone()).unwrap(),
        call_live(cx, "controls.set", style.clone()).unwrap()
    );
    assert_eq!(
        call_live(cx, "controls.set", style.clone()).unwrap(),
        call_headless(&mut headless, "controls.set", style).unwrap()
    );
    assert_eq!(
        call_ext(cx, "ext.controls.get", json!({ "target": "toolbar.tools" })).unwrap(),
        call_headless(&mut headless, "controls.get", json!({ "target": "toolbar.tools" })).unwrap()
    );
    assert!(call_ext(cx, "ext.controls.setMany", json!({ "styles": { "toolbar.tools": { "radius": 6 } } })).is_ok());
    assert!(call_live(cx, "controls.setMany", json!({ "styles": { "toolbar.tools": { "radius": 6 } } })).is_ok());
    assert!(call_headless(&mut headless, "controls.setMany", json!({ "styles": { "toolbar.tools": { "radius": 6 } } })).is_ok());
    // Apply the extension-only presets after comparing the three hosts.
    let ext_ap = call_ext(cx, "ext.workspace.applyPreset", json!({ "presetId": "after-effects" })).unwrap();
    assert_eq!(ext_ap["preset"], "after-effects");
    assert!(ext_ap.get("workspaceId").is_some() && ext_ap.get("theme").is_none());
    assert!(call_ext(cx, "ext.controls.preset", json!({ "name": "flat-square" })).is_ok());
    let mount_args = json!({
        "target": "chrome.topBar",
        "spec": { "id": "test-btn", "kind": "button", "label": "Hi" },
        "mode": "replace"
    });
    assert!(call_ext(cx, "ext.controls.mount", mount_args.clone()).is_ok());
    assert!(call_live(cx, "controls.mount", mount_args.clone()).is_ok());
    assert!(call_headless(&mut headless, "controls.mount", mount_args).is_ok());
    assert!(call_ext(cx, "ext.controls.unmount", json!({ "target": "chrome.topBar" })).is_ok());
    assert!(call_live(cx, "controls.unmount", json!({ "target": "chrome.topBar" })).is_ok());
    assert!(call_headless(&mut headless, "controls.unmount", json!({ "target": "chrome.topBar" })).is_ok());
    assert!(call_ext(cx, "ext.controls.reset", json!({})).is_ok());
    assert!(call_live(cx, "controls.reset", json!({})).is_ok());
    assert!(call_headless(&mut headless, "controls.reset", json!({})).is_ok());

    // --- 10. tools.* (headless tool state + live canonicalization check) ---
    let head_ts = call_headless(&mut headless, "tools.set", json!({ "tool": "pen" })).unwrap();
    assert_eq!(head_ts["tool"], "pen");
    assert_eq!(crate::session::canonical_tool_name("toolPen"), "pen");
    assert_eq!(crate::session::canonical_tool_name("toolRazor"), "razor");
}

/// `pm.layers.bounds` measures what is drawn, a group by its members, in the
/// composition the script works in; a property reads by its path.
#[test]
fn scripts_measure_layers() {
    let f = Fixture::new();
    let _jobs =
        crate::mcp_services::connect_engine(&f.tools, Default::default(), Default::default())
            .unwrap();
    let mut c = f.connection();
    start(&mut c);
    let ran = c
        .invoke(
            "run_script",
            json!({"script": r#"const reel = await pm.compositions.add({ name: "Reel", width: 1080, height: 1920, duration: 8 });
return await pm.compositions.with(reel, async (pm) => {
  const plate = (y: number, rotation: number) => pm.layers.add("shape", { start: 4, duration: 2, content: { shape: "rect" }, properties: { "c.w": 300, "c.h": 100, "position.x": 540, "position.y": y, rotation } });
  const [flat, turned] = [await plate(400, 0), await plate(1200, 90)];
  const group = await pm.layers.agentGroup([flat, turned], "All");
  const y = await pm.properties.get(turned, "position.y");
  const pivot = (await pm.layers.get(group)).properties;
  return { boxes: await pm.layers.bounds([flat, turned, group]), gone: await pm.layers.bounds(flat, 1),
    y: y.value, same: (await pm.layers.get(turned)).properties["position.y"].value, pivot: [pivot["anchor.x"].value, pivot["anchor.y"].value] };
});"#}),
        )
        .unwrap();
    assert_eq!(ran["isError"], false, "{ran}");
    let out: Value = serde_json::from_str(ran["content"][0]["text"].as_str().unwrap()).unwrap();
    let v = &out["value"];
    let box_of = |l: i32, t: i32, r: i32, b: i32| json!({"left": l, "top": t, "right": r, "bottom": b, "width": r - l, "height": b - t});
    let same = |a: &Value, b: &Value| {
        a.as_object().unwrap().iter().all(|(k, v)| (v.as_f64().unwrap() - b[k].as_f64().unwrap()).abs() < 0.2)
    };
    assert!(same(&v["boxes"][0], &box_of(390, 350, 690, 450)), "{out}");
    assert!(same(&v["boxes"][1], &box_of(490, 1050, 590, 1350)), "{out}");
    assert!(same(&v["boxes"][2], &box_of(390, 350, 690, 1350)), "{out}");
    assert!(v["gone"].is_null(), "{out}");
    assert_eq!(v["y"], v["same"], "{out}");
    // The group was made with the playhead before any of it plays.
    assert!(v["pivot"][0].as_f64().unwrap() > 0. && v["pivot"][1].as_f64().unwrap() > 0., "{out}");
}
/// Every format an extension can ask for, drawn by the real engine and read
/// back: a part of the time, layers alone on nothing, a gif that keeps time.
/// Needs the app binary as the engine worker (PM_TIMELINE_ENGINE_WORKER).
#[test]
fn extension_exports_write_every_format() {
    use std::time::{Duration, Instant};
    let Some(worker) = std::env::var_os("PM_TIMELINE_ENGINE_WORKER") else { return };
    let f = Fixture::new();
    {
        let mut c = f.connection();
        start(&mut c);
        c.dispatch("apply_commands", &json!({"commands":[
            {"type":"set_composition","patch":{"width":160,"height":90,"fps":30,"duration":2,"background":"#0000ff"}},
            {"type":"add_layer","id":"left","layerType":"solid","name":"Left"},
            {"type":"add_layer","id":"right","layerType":"solid","name":"Right"},
        ]})).unwrap();
        for (id, x, color) in [("left", 0., "#ff0000"), ("right", 80., "#00ff00")] {
            c.dispatch("apply_commands", &json!({"commands":[
                {"type":"set_property","target":id,"path":"c.w","value":80},
                {"type":"set_property","target":id,"path":"c.h","value":90},
                {"type":"set_property","target":id,"path":"position.x","value":x},
                {"type":"set_property","target":id,"path":"position.y","value":0},
                {"type":"set_property","target":id,"path":"c.color","value":color},
            ]})).unwrap();
        }
        c.dispatch("finish_session", &json!({"commit":true})).unwrap();
    }
    let _jobs = crate::mcp_services::connect_engine_with_executable(
        &f.tools, Default::default(), Default::default(), worker.into(),
    ).unwrap();
    let folder = f._root.path().join("Desktop");
    std::fs::create_dir_all(&folder).unwrap();
    let document = f.host.kernel.published("test").unwrap().snapshot.doc_id;
    let exports = f.tools.exports.get().unwrap().clone();
    // An agent's call holds the tool host all the while: nothing here waits.
    let _call = f.tools.automation.lock().unwrap();
    let begin = |file: &str, options: Value| {
        let ask = pm_exports::Ask {
            project: "test".into(), document, options, path: Some(folder.join(file)), by: "Test".into(),
        };
        exports.start(ask).unwrap_or_else(|e| panic!("{file}: {e:?}"))["jobId"]
            .as_str().unwrap().to_owned()
    };
    // All started together: they line up.
    let part = json!({"start": 0.5, "end": 1.5});
    let with = |more: Value| {
        let mut options = part.clone();
        options.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        options
    };
    let ids: Vec<(&str, String)> = [
        ("Still.png", json!({"at": 1, "layers": ["left"], "alpha": true})),
        ("Loop.gif", with(json!({}))),
        ("Clear.gif", with(json!({"layers": ["right"], "alpha": true, "fps": 12}))),
        ("Frames", with(json!({"format": "png-sequence", "fps": 10}))),
        ("Film.mov", with(json!({"layers": ["left"], "alpha": true}))),
        ("Film.mp4", with(json!({"scale": "custom", "width": 320, "height": 180}))),
        ("Film.webm", part.clone()),
        ("Sound.wav", part.clone()),
        ("Sound.m4a", part.clone()),
        ("Film.pmv", json!({})),
    ].into_iter().map(|(file, options)| (file, begin(file, options))).collect();
    let deadline = Instant::now() + Duration::from_secs(120);
    let mut done = std::collections::HashMap::new();
    for (file, id) in ids {
        let result = loop {
            let status = exports.find(&id).unwrap().described().unwrap();
            match status["status"].as_str().unwrap() {
                "done" => break status,
                "queued" | "running" if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
                _ => panic!("{file}: {status}"),
            }
        };
        assert_eq!(result["path"], json!(folder.join(file)), "{result}");
        assert!(result["bytes"].as_u64().unwrap() > 0, "{result}");
        done.insert(file, result);
    }
    // One layer alone on nothing.
    let still = image::open(folder.join("Still.png")).unwrap().to_rgba8();
    assert_eq!((still.dimensions(), still.get_pixel(20, 45).0[3], still.get_pixel(120, 45).0[3]), ((160, 90), 255, 0));
    assert!(still.get_pixel(20, 45).0[0] > 200);
    // A second of 15 and 12 frames each keeps its second.
    for (file, frames, clear) in [("Loop.gif", 15, false), ("Clear.gif", 12, true)] {
        let mut options = gif::DecodeOptions::new();
        options.set_color_output(gif::ColorOutput::RGBA);
        let mut read = options.read_info(std::fs::File::open(folder.join(file)).unwrap()).unwrap();
        assert_eq!((read.width(), read.height()), (160, 90));
        let (mut count, mut time) = (0, 0);
        while let Some(frame) = read.read_next_frame().unwrap() {
            (count, time) = (count + 1, time + u32::from(frame.delay));
            let at = |x: usize| &frame.buffer[(45 * 160 + x) * 4..][..4];
            assert_eq!(at(20)[3] == 0, clear, "{file}");
            assert!(at(120)[3] == 255 && at(120)[1] > 200, "{file}: {:?}", at(120));
        }
        assert_eq!((count, time), (frames, 100), "{file}");
    }
    assert_eq!(done["Frames"]["files"], 10);
    assert_eq!((&done["Film.mp4"]["width"], &done["Film.mp4"]["seconds"]), (&json!(320), &json!(1.)));
    assert!(done["Film.mov"]["codec"].as_str().unwrap().contains("ProRes"));
    assert_eq!(done["Sound.wav"]["seconds"], 1.);
    // The project was only read.
    assert_eq!(f.host.kernel.published("test").unwrap().snapshot.doc_id, document);
}

/// An agent calling back to back never left the project free, so an import
/// asked for meanwhile never began. It asks for its turn: the calls running
/// end, the next ones wait, and the turn passes by itself if unused.
#[test]
fn an_import_gets_its_turn_between_an_agents_calls() {
    let f = Fixture::new();
    let running = f.host.try_shared_operation().unwrap();
    assert!(f.host.try_operation().is_none());
    f.host.request_turn(std::time::Duration::from_secs(60));
    assert!(f.host.try_shared_operation().is_none());
    drop(running);
    let import = f.host.try_operation().expect("its turn");
    drop(import);
    // Its turn is over once taken.
    drop(f.host.try_shared_operation().expect("the agent goes on"));
    f.host.request_turn(std::time::Duration::ZERO);
    assert!(f.host.try_shared_operation().is_some());
}
