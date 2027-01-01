//! Synthetic, headless co-editing regressions.
use pm_mcp::{Automation, McpSession};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
fn ok(v: Value) -> Value {
    assert_eq!(v["isError"], false, "{v}");
    serde_json::from_str(v["content"][0]["text"].as_str().unwrap()).unwrap()
}
fn fixture() -> (
    std::path::PathBuf,
    Arc<Mutex<Automation>>,
    McpSession,
    String,
) {
    let root = std::env::temp_dir().join(pm_kernel::new_id("coedit"));
    let mut h = Automation::new(root.clone(), root.join("exports")).unwrap();
    let id = h
        .create_project(&json!({"name":"Synthetic coedit"}))
        .unwrap()["projectId"]
        .as_str()
        .unwrap()
        .to_owned();
    h.agent_grants = Some(Arc::new(|_| {
        Some(("synthetic-run".into(), "project".into()))
    }));
    let h = Arc::new(Mutex::new(h));
    let mut s = McpSession::new(h.clone());
    s.set_agent_run("synthetic-grant");
    ok(s.call("start_session", json!({"prompt":"Synthetic coedit"})));
    (root, h, s, id)
}
#[test]
fn agents_can_edit_hand_adjusted_music_and_timing() {
    let project = json!({
        "id":"p","name":"Music","fps":30,"dur":12,"w":640,"h":360,
        "assets":{"music":{"kind":"audio","dur":16}},
        "layers":[{
            "id":"bed","name":"Music","type":"audio","from":0,"dur":8,
            "locked_intent":{"c.gain":{"by":"human"},"timing":true},
            "d":{"asset":"music","trim":{"v":0,"kf":[]},"gain":{"v":1,"kf":[]}}
        }]
    });
    for args in [
        json!({"operation":"audio","layerId":"bed","gain":0.25}),
        json!({"operation":"move","layerId":"bed","from":0.2}),
    ] {
        let edit = pm_mcp::video::plan(&project, "p", &args, None).unwrap();
        assert!(matches!(edit.body, pm_kernel::WriteBody::Ops(ops) if !ops.is_empty()));
    }
    pm_mcp::strips::plan(
        &project,
        &json!({"operation":"move","layerIds":["bed"],"delta":1}),
        0.,
    ).unwrap();
}

#[test]
fn agent_selection_and_creates_never_change_interface_selection() {
    let (root, h, mut s, id) = fixture();
    ok(s.call(
        "apply_commands",
        json!({"commands":[{"type":"add_layer","id":"a","layerType":"shape","name":"A"}]}),
    ));
    assert!(
        h.lock()
            .unwrap()
            .view(&id)
            .unwrap()
            .selection
            .layers()
            .is_empty()
    );
    let result = ok(s.call("select_layers", json!({"layerIds":["a"]})));
    assert_eq!(result["scope"], "agent");
    assert!(
        h.lock()
            .unwrap()
            .view(&id)
            .unwrap()
            .selection
            .layers()
            .is_empty()
    );
    ok(s.call("apply_commands",json!({"commands":[{"type":"set_property","target":"$selection","path":"opacity","value":40}]})));
    s.finish(true).unwrap();
    drop(s);
    drop(h);
    std::fs::remove_dir_all(root).unwrap();
}
#[test]
fn session_stays_bound_when_front_project_changes() {
    let (root, h, actor, mut s, id) = attached_fixture_windows(&[1, 2]);
    let app = h.lock().unwrap().coedit_host().unwrap();
    let first = app.claim_placed(1).unwrap();
    assert_eq!(first.project, id);
    let document = actor.handle().published(&id).unwrap().snapshot.doc_id;
    let other = h
        .lock()
        .unwrap()
        .create_project(&json!({"name":"Other"}))
        .unwrap()["projectId"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_ne!(id, other);
    let second = app.claim_placed(2).unwrap();
    assert_eq!(second.project, other);
    app.activate_window(2);
    assert_eq!(app.current().unwrap().project, other);
    assert_eq!(app.window_session(1).unwrap(), first);
    assert_eq!(app.window_session(2).unwrap(), second);
    assert_eq!(
        actor.handle().published(&id).unwrap().snapshot.doc_id,
        document
    );
    ok(s.call(
        "apply_commands",
        json!({"commands":[{"type":"add_layer","id":"bound","layerType":"shape","name":"Bound"}]}),
    ));
    assert_eq!(
        h.lock().unwrap().read_document(&id).unwrap()["layers"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        h.lock().unwrap().read_document(&other).unwrap()["layers"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
    assert_eq!(app.current().unwrap().project, other);
    assert_eq!(app.window_session(1).unwrap(), first);
    assert_eq!(app.window_session(2).unwrap(), second);
    s.finish(true).unwrap();
    drop(s);
    drop(h);
    drop(app);
    drop(actor);
    std::fs::remove_dir_all(root).unwrap();
}
#[test]
fn presence_is_project_bound_and_never_stalls_a_writer() {
    let (root, h, mut s, id) = fixture();
    let rx = h.lock().unwrap().subscribe_presence();
    for i in 0..12 {
        ok(s.call("apply_commands",json!({"commands":[{"type":"add_layer","id":format!("a{i}"),"layerType":"shape","name":"Synthetic"}]})));
    }
    let events = rx.try_iter().collect::<Vec<_>>();
    assert_eq!(events.len(), 6);
    assert!(events.iter().all(|e| e.project == id));
    s.finish(true).unwrap();
    drop(s);
    drop(h);
    std::fs::remove_dir_all(root).unwrap();
}
#[test]
fn a_deleted_agent_target_returns_target_removed() {
    let (root, h, mut s, id) = fixture();
    ok(s.call(
        "apply_commands",
        json!({"commands":[{"type":"add_layer","id":"gone","layerType":"shape","name":"Gone"}]}),
    ));
    {
        let mut h = h.lock().unwrap();
        let revision = h.revision(&id).unwrap();
        h.apply_commands(
            &id,
            vec![
                pm_kernel::LayerCommand::Delete {
                    layer_ids: vec!["gone".into()],
                }
                .into(),
            ],
            "User delete",
            pm_kernel::Origin::Mcp,
            revision,
            7,
        )
        .unwrap();
    }
    let result = s.call(
        "apply_commands",
        json!({"commands":[{"type":"set_property","target":"gone","path":"opacity","value":30}]}),
    );
    assert_eq!(result["isError"], true);
    let error: Value =
        serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(error["error"], "target_removed", "{error}");
    assert_eq!(error["status"], "dropped");
    assert!(error["reason"].as_str().unwrap().contains("deleted"));
    // Interleaved delete is preserved on disconnect.
    let _ = s.finish(true);
    drop(s);
    drop(h);
    std::fs::remove_dir_all(root).unwrap();
}

fn attached_fixture() -> (
    std::path::PathBuf,
    Arc<Mutex<Automation>>,
    pm_kernel::KernelActor,
    McpSession,
    String,
) {
    let (root, host, actor, mut session, id) = attached_fixture_windows(&[]);
    ok(session.call(
        "apply_commands",
        json!({"commands":[{"type":"add_layer","id":"L","layerType":"shape","name":"Synthetic"}]}),
    ));
    (root, host, actor, session, id)
}

fn attached_fixture_windows(
    windows: &[u64],
) -> (
    std::path::PathBuf,
    Arc<Mutex<Automation>>,
    pm_kernel::KernelActor,
    McpSession,
    String,
) {
    use pm_kernel::{
        KernelActor, KernelConfig,
        locks::OpenDecision,
        persistence::DiskFormat,
        session::{ShellCall, ShellReply},
    };
    let root = std::env::temp_dir().join(pm_kernel::new_id("coedit-attached"));
    std::fs::create_dir_all(&root).unwrap();
    let actor = KernelActor::spawn(KernelConfig::default());
    assert!(matches!(
        actor
            .handle()
            .shell(ShellCall::AttachLibrary {
                profile: root.clone(),
                format: DiskFormat::V1_2,
                electron_profile: None
            })
            .wait()
            .unwrap()
            .unwrap(),
        ShellReply::Library(OpenDecision::Writable)
    ));
    let app = pm_mcp::app_host::Host::new(actor.handle(), root.clone());
    for window in windows {
        let _changed = app.attach_window(*window);
    }
    let mut host = Automation::attached(app, root.join("exports"));
    let id = host
        .create_project(&json!({"name":"Synthetic held write"}))
        .unwrap()["projectId"]
        .as_str()
        .unwrap()
        .to_owned();
    host.agent_grants = Some(Arc::new(|_| {
        Some(("synthetic-run".into(), "project".into()))
    }));
    let host = Arc::new(Mutex::new(host));
    let mut session = McpSession::new(host.clone());
    session.set_agent_run("synthetic-grant");
    ok(session.call("start_session", json!({"prompt":"Synthetic hold"})));
    (root, host, actor, session, id)
}
#[test]
fn a_live_interface_lease_holds_an_agent_write_then_lands_after_release() {
    for cancel in [false, true] {
        use pm_kernel::{Caller, GestureCall, Reply, Request};
        let (root, host, actor, mut session, id) = attached_fixture();
        let kernel = actor.handle();
        let ack = kernel
            .call(
                &id,
                Request::new(
                    Caller::native(),
                    GestureCall::Begin {
                        label: "User drag".into(),
                    },
                ),
            )
            .wait()
            .unwrap()
            .unwrap();
        let Reply::Gesture(gesture) = ack.reply else {
            panic!("expected gesture");
        };
        if cancel {
            kernel
                .call(
                    &id,
                    Request::new(
                        Caller::native(),
                        GestureCall::Step {
                            gesture,
                            replace: false,
                            body: vec![pm_kernel::Command::SetStaticOpacity {
                                layer_id: "L".into(),
                                value: 17.,
                            }]
                            .into(),
                        },
                    ),
                )
                .wait()
                .unwrap()
                .unwrap();
        }
        let release = kernel.clone();
        let project = id.clone();
        let thread = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(100));
            release
                .call(
                    &project,
                    Request::new(
                        Caller::native(),
                        if cancel {
                            GestureCall::Cancel { gesture }
                        } else {
                            GestureCall::Commit { gesture }
                        },
                    ),
                )
                .wait()
                .unwrap()
                .unwrap();
        });
        let result = session
        .dispatch(
            "apply_commands",
            &json!({"commands":[{"type":"set_property","target":"L","path":"opacity","value":40}]}),
        )
        .unwrap();
        thread.join().unwrap();
        assert_eq!(result["status"], "applied", "{result}");
        session.finish(true).unwrap();
        assert_eq!(
            host.lock().unwrap().read_document(&id).unwrap()["layers"][0]["p"]["opacity"]["v"],
            40
        );
        drop(session);
        drop(host);
        drop(actor);
        std::fs::remove_dir_all(root).unwrap();
    }
}
#[test]
fn typing_holds_after_four_seconds_then_the_agent_edit_lands() {
    use pm_kernel::{Call, Caller, Command, Request, WriteBody};
    let (root, host, actor, mut session, id) = attached_fixture();
    pm_mcp::coedit::touch_field(&id, "synthetic-opacity", true);
    let result = session
        .dispatch(
            "apply_commands",
            &json!({"commands":[{"type":"set_property","target":"L","path":"opacity","value":40}]}),
        )
        .unwrap();
    assert_eq!(result["status"], "held", "{result}");
    let started = std::time::Instant::now();
    let pending = session
        .dispatch("finish_session", &json!({"commit":true}))
        .unwrap();
    assert_eq!(pending["status"], "held", "{pending}");
    assert!(started.elapsed() < std::time::Duration::from_secs(6));
    actor
        .handle()
        .call(
            &id,
            Request::new(
                Caller::native(),
                Call::Transact {
                    label: Some("User value".into()),
                    body: WriteBody::Commands(vec![Command::SetStaticOpacity {
                        layer_id: "L".into(),
                        value: 33.,
                    }]),
                    expected_revision: None,
                },
            ),
        )
        .wait()
        .unwrap()
        .unwrap();
    pm_mcp::coedit::touch_field(&id, "synthetic-opacity", false);
    let result = session
        .dispatch("finish_session", &json!({"commit":true}))
        .unwrap();
    assert_eq!(result["coeditNote"]["status"], "applied", "{result}");
    assert_eq!(
        host.lock().unwrap().read_document(&id).unwrap()["layers"][0]["p"]["opacity"]["v"],
        40
    );
    drop(session);
    drop(host);
    drop(actor);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn agent_evaluation_time_is_private_and_reported_consistently() {
    let (root, host, mut session, id) = fixture();
    let original = host.lock().unwrap().playhead(&id);
    let result = session
        .dispatch(
            "run_command",
            &json!({"command":"transport.seek","args":[1.25]}),
        )
        .unwrap();
    assert_eq!(result["scope"], "agent");
    assert_eq!(host.lock().unwrap().playhead(&id), original);
    let result = session
        .dispatch("get_project_state", &json!({"indexOnly":true}))
        .unwrap();
    assert_eq!(result["composition"]["playhead"], 1.25);
    session.finish(true).unwrap();
    drop(session);
    drop(host);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn deleting_an_attached_target_reports_target_removed() {
    use pm_kernel::{Call, Caller, LayerCommand, Request};
    let (root, host, actor, mut session, id) = attached_fixture();
    actor
        .handle()
        .call(
            &id,
            Request::new(
                Caller::native(),
                Call::Transact {
                    label: Some("User delete".into()),
                    expected_revision: None,
                    body: vec![
                        LayerCommand::Delete {
                            layer_ids: vec!["L".into()],
                        }
                        .into(),
                    ]
                    .into(),
                },
            ),
        )
        .wait()
        .unwrap()
        .unwrap();
    let error = session
        .dispatch(
            "apply_commands",
            &json!({"commands":[{"type":"set_property","target":"L","path":"opacity","value":40}]}),
        )
        .unwrap_err();
    assert_eq!(error.code, "target_removed");
    session.finish(true).unwrap();
    drop(session);
    drop(host);
    drop(actor);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn coedit_paused_worker_observes_panel_stop_without_a_resume() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;
    let (root, host, actor, mut session, id) = attached_fixture();
    let app = host.lock().unwrap().coedit_host().unwrap();
    assert!(app.toggle_pause(&id));
    let running = Arc::new(AtomicBool::new(true));
    let worker_running = running.clone();
    let worker_app = app.clone();
    let project = id.clone();
    let (started, ready) = std::sync::mpsc::channel();
    let (send, result) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        let mut announced = false;
        let admitted = worker_app.wait_if_paused(&project, || {
            if !announced {
                started.send(()).unwrap();
                announced = true;
            }
            worker_running.load(Ordering::Acquire)
        });
        send.send(admitted).unwrap();
    });
    ready.recv_timeout(Duration::from_secs(1)).unwrap();
    assert!(result.try_recv().is_err());
    running.store(false, Ordering::Release);
    assert!(!result.recv_timeout(Duration::from_secs(1)).unwrap());
    worker.join().unwrap();
    app.resume_project(&id);
    assert!(app.wait_if_paused(&id, || true));
    session.finish(true).unwrap();
    drop(session);
    drop(host);
    drop(app);
    drop(actor);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn stopping_a_bound_run_drops_its_held_write_without_waiting_for_blur() {
    let (root, host, actor, mut session, id) = attached_fixture();
    pm_mcp::coedit::touch_field(&id, "synthetic-stop", true);
    let result = session
        .dispatch(
            "apply_commands",
            &json!({"commands":[{"type":"set_property","target":"L","path":"opacity","value":40}]}),
        )
        .unwrap();
    assert_eq!(result["status"], "held");
    let started = std::time::Instant::now();
    session.close().unwrap();
    assert!(started.elapsed() < std::time::Duration::from_secs(2));
    assert_ne!(
        host.lock().unwrap().read_document(&id).unwrap()["layers"][0]["p"]["opacity"]["v"],
        40
    );
    pm_mcp::coedit::touch_field(&id, "synthetic-stop", false);
    drop(session);
    drop(host);
    drop(actor);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn non_open_composition_commits_independently_of_user_commit_or_cancel() {
    use pm_kernel::{Call, Caller, Command, CompCommand, GestureCall, HistoryCall, Reply, Request};
    for cancel in [false, true] {
        let (root, host, actor, mut session, id) = attached_fixture();
        session.finish(true).unwrap();
        let app = {
            let mut host = host.lock().unwrap();
            host.agent_grants = Some(Arc::new(|_| {
                Some(("separate-composition-run".into(), "project".into()))
            }));
            host.coedit_host().unwrap()
        };
        app.begin_builtin_turn(&id, "separate-composition-run");
        let kernel = actor.handle();
        kernel
            .call(
                &id,
                Request::new(
                    Caller::native(),
                    Call::Transact {
                        label: Some("User precomp".into()),
                        expected_revision: None,
                        body: vec![
                            CompCommand::Create {
                                comp_id: "pre".into(),
                                settings: Default::default(),
                            }
                            .into(),
                        ]
                        .into(),
                    },
                ),
            )
            .wait()
            .unwrap()
            .unwrap();
        ok(session.call("start_session", json!({"prompt":"Edit other composition"})));
        let before = kernel.published(&id).unwrap();
        let Reply::Gesture(gesture) = kernel
            .call(
                &id,
                Request::new(
                    Caller::native(),
                    GestureCall::Begin {
                        label: "User drag".into(),
                    },
                ),
            )
            .wait()
            .unwrap()
            .unwrap()
            .reply
        else {
            panic!()
        };
        kernel
            .call(
                &id,
                Request::new(
                    Caller::native(),
                    GestureCall::Step {
                        gesture,
                        replace: false,
                        body: vec![Command::SetStaticOpacity {
                            layer_id: "L".into(),
                            value: 17.,
                        }]
                        .into(),
                    },
                ),
            )
            .wait()
            .unwrap()
            .unwrap();
        let started = std::time::Instant::now();
        let result=session.dispatch("apply_commands",&json!({"compositionId":"pre","commands":[{"type":"add_layer","id":"remote","layerType":"shape"}]})).unwrap();
        assert_ne!(result["status"], "held", "{result}");
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
        let during = kernel.published(&id).unwrap();
        assert!(during.entry.is_some());
        assert_eq!(during.snapshot.open_comp(), before.snapshot.open_comp());
        assert_eq!(during.selection, before.selection);
        assert_eq!(
            host.lock().unwrap().read_document(&id).unwrap()["comps"]["pre"]["layers"][0]["id"],
            "remote"
        );
        // Finishing may defer history grouping, but never waits for this drag.
        session.finish(true).unwrap();
        app.finish_builtin_turn(&id, during.snapshot.doc_id);
        let turn = app.latest_turn(&id, during.snapshot.doc_id).unwrap();
        let writers = turn.writers.into_iter().map(|(writer, _)| writer).collect();
        kernel
            .call(
                &id,
                Request::new(
                    Caller::native(),
                    if cancel {
                        GestureCall::Cancel { gesture }
                    } else {
                        GestureCall::Commit { gesture }
                    },
                ),
            )
            .wait()
            .unwrap()
            .unwrap();
        let project = host.lock().unwrap().read_document(&id).unwrap();
        assert_eq!(
            project["layers"][0]["p"]["opacity"]["v"],
            if cancel { 100 } else { 17 }
        );
        assert_eq!(project["comps"]["pre"]["layers"][0]["id"], "remote");
        let reply = kernel
            .call(
                &id,
                Request::new(
                    Caller::native(),
                    HistoryCall::UndoWriters {
                        writers,
                        keep_mine: false,
                        label: "Undo Agent".into(),
                    },
                ),
            )
            .wait()
            .unwrap()
            .unwrap()
            .reply;
        assert!(
            matches!(reply, Reply::Applied { changed: true, .. }),
            "{reply:?}"
        );
        let project = host.lock().unwrap().read_document(&id).unwrap();
        assert_eq!(
            project["layers"][0]["p"]["opacity"]["v"],
            if cancel { 100 } else { 17 }
        );
        assert_eq!(
            project["comps"]["pre"]["layers"].as_array().unwrap().len(),
            0
        );
        drop(session);
        drop(host);
        drop(app);
        drop(actor);
        std::fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn pause_keeps_the_turn_past_tool_ack_timeout_and_legacy_mcp_bypasses_it() {
    use std::time::Duration;
    let (root, host, actor, mut session, id) = attached_fixture();
    let app = host.lock().unwrap().coedit_host().unwrap();
    assert!(app.toggle_pause(&id));
    let mut legacy = McpSession::new(host.clone());
    ok(legacy.call("start_session", json!({"prompt":"Legacy client"})));
    let started = std::time::Instant::now();
    legacy.wait_for_pause().unwrap();
    assert!(started.elapsed() < Duration::from_millis(200));
    let gate = app.clone();
    let project = id.clone();
    let (send, result) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        send.send(gate.wait_if_paused(&project, || true)).unwrap();
    });
    // Pause is intentional; the four-second tool acknowledgement timeout
    // must not release it or end the provider turn.
    assert!(matches!(
        result.recv_timeout(Duration::from_millis(4200)),
        Err(std::sync::mpsc::RecvTimeoutError::Timeout)
    ));
    app.resume_project(&id);
    assert!(result.recv_timeout(Duration::from_secs(1)).unwrap());
    worker.join().unwrap();
    legacy.finish(true).unwrap();
    session.finish(true).unwrap();
    drop(legacy);
    drop(session);
    drop(host);
    drop(app);
    drop(actor);
    std::fs::remove_dir_all(root).unwrap();
}

fn ui_call(
    actor: &pm_kernel::KernelActor,
    id: &str,
    call: impl Into<pm_kernel::Call>,
) -> pm_kernel::Reply {
    let ack = actor
        .handle()
        .call(
            id,
            pm_kernel::Request::new(pm_kernel::Caller::native(), call),
        )
        .wait()
        .unwrap()
        .unwrap();
    assert!(
        !matches!(ack.reply, pm_kernel::Reply::Throw(_)),
        "{:?}",
        ack.reply
    );
    ack.reply
}
fn user_opacity(actor: &pm_kernel::KernelActor, id: &str, value: f64) {
    ui_call(
        actor,
        id,
        pm_kernel::Call::Transact {
            label: Some("User opacity".into()),
            expected_revision: None,
            body: vec![pm_kernel::Command::SetStaticOpacity {
                layer_id: "L".into(),
                value,
            }]
            .into(),
        },
    );
}

#[test]
fn agent_edits_after_a_remote_write_a_cancelled_drag_and_a_composition_switch() {
    use pm_kernel::{Call, CompCommand, GestureCall, Reply};
    let (root, host, actor, mut session, id) = attached_fixture();
    session.finish(true).unwrap();
    ui_call(
        &actor,
        &id,
        Call::Transact {
            label: None,
            expected_revision: None,
            body: vec![
                CompCommand::Create {
                    comp_id: "pre".into(),
                    settings: Default::default(),
                }
                .into(),
            ]
            .into(),
        },
    );
    let document = actor.handle().published(&id).unwrap().snapshot.doc_id;
    let original = actor
        .handle()
        .published(&id)
        .unwrap()
        .snapshot
        .render_comp();
    ok(session.call("start_session", json!({"prompt":"Edit the original composition"})));
    user_opacity(&actor, &id, 33.);
    let Reply::Gesture(gesture) = ui_call(
        &actor,
        &id,
        GestureCall::Begin {
            label: "User drag".into(),
        },
    ) else {
        panic!()
    };
    ui_call(
        &actor,
        &id,
        GestureCall::Step {
            gesture,
            replace: false,
            body: vec![pm_kernel::Command::SetStaticOpacity {
                layer_id: "L".into(),
                value: 17.,
            }]
            .into(),
        },
    );
    let remote = session.dispatch("apply_commands", &json!({"compositionId":"pre","commands":[{"type":"add_layer","id":"remote","layerType":"shape"}]})).unwrap();
    assert_ne!(remote["status"], "held", "{remote}");
    ui_call(&actor, &id, GestureCall::Cancel { gesture });
    ui_call(
        &actor,
        &id,
        Call::OpenComposition {
            comp_id: "pre".into(),
            document,
        },
    );
    // Default targeting stays bound to the run's original composition.
    let result = session
        .dispatch(
            "apply_commands",
            &json!({"commands":[{"type":"set_property","target":"L","path":"opacity","value":40}]}),
        )
        .unwrap();
    assert!(result.get("error").is_none(), "{result}");
    assert_eq!(
        actor
            .handle()
            .published(&id)
            .unwrap()
            .snapshot
            .render_comp(),
        "pre"
    );
    let state = ok(session.call("get_project_state", json!({"compositionId":original})));
    let layer = state["layers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["id"] == "L")
        .unwrap();
    let opacity = layer["properties"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["path"] == "opacity")
        .unwrap();
    assert_eq!(opacity["value"], 40);
    session.finish(true).unwrap();
    drop(session);
    drop(host);
    drop(actor);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn cancelled_provisional_edit_does_not_claim_ownership() {
    use pm_kernel::{GestureCall, Reply};
    let (root, host, actor, mut session, id) = attached_fixture();
    let Reply::Gesture(gesture) = ui_call(
        &actor,
        &id,
        GestureCall::Begin {
            label: "Cancelled drag".into(),
        },
    ) else {
        panic!()
    };
    ui_call(
        &actor,
        &id,
        GestureCall::Step {
            gesture,
            replace: false,
            body: vec![pm_kernel::Command::SetStaticOpacity {
                layer_id: "L".into(),
                value: 17.,
            }]
            .into(),
        },
    );
    ui_call(&actor, &id, GestureCall::Cancel { gesture });
    let result = session
        .dispatch(
            "apply_commands",
            &json!({"commands":[{"type":"set_property","target":"L","path":"opacity","value":40}]}),
        )
        .unwrap();
    assert_ne!(result["status"], "dropped", "{result}");
    assert_eq!(
        host.lock().unwrap().read_document(&id).unwrap()["layers"][0]["p"]["opacity"]["v"],
        40
    );
    session.finish(true).unwrap();
    drop(session);
    drop(host);
    drop(actor);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn key_presence_uses_composition_time_and_includes_auto_keyframes() {
    let (root, host, mut session, id) = fixture();
    ok(session.call("apply_commands", json!({"commands":[{"type":"add_layer","id":"offset","layerType":"shape","from":2,"duration":4}]})));
    let events = host.lock().unwrap().subscribe_presence();
    ok(session.call("apply_commands", json!({"commands":[{"type":"set_property","target":"offset","path":"opacity","mode":"keyframe","time":3,"value":40}]})));
    let first = events
        .try_iter()
        .find(|e| e.kind == pm_mcp::presence::Kind::Key)
        .unwrap();
    assert_eq!(first.times, vec![3.]);
    ok(session.call("apply_commands", json!({"commands":[{"type":"set_property","target":"offset","path":"opacity","time":3.5,"value":60}]})));
    let second = events
        .try_iter()
        .find(|e| e.kind == pm_mcp::presence::Kind::Key)
        .unwrap();
    assert_eq!(second.times, vec![3.5]);
    session.finish(true).unwrap();
    drop(session);
    drop(host);
    std::fs::remove_dir_all(root).unwrap();
    let _ = id;
}

#[test]
fn remote_layer_seen_in_state_or_selection_reports_target_removed() {
    use pm_kernel::{Call, CompCommand, LayerCommand};
    for select in [false, true] {
        let (root, host, actor, mut session, id) = attached_fixture();
        session.finish(true).unwrap();
        ui_call(
            &actor,
            &id,
            Call::Transact {
                label: None,
                expected_revision: None,
                body: vec![
                    CompCommand::Create {
                        comp_id: "pre".into(),
                        settings: Default::default(),
                    }
                    .into(),
                ]
                .into(),
            },
        );
        ok(session.call("start_session", json!({"prompt":"Setup remote layer"})));
        ok(session.call("apply_commands",json!({"compositionId":"pre","commands":[{"type":"add_layer","id":"existing","layerType":"shape"}]})));
        session.finish(true).unwrap();
        ok(session.call("start_session", json!({"prompt":"Observe remote layer"})));
        if select {
            ok(session.call(
                "select_layers",
                json!({"compositionId":"pre","layerIds":["existing"]}),
            ));
        } else {
            ok(session.call("get_project_state", json!({"compositionId":"pre"})));
        }
        let document = actor.handle().published(&id).unwrap().snapshot.doc_id;
        ui_call(
            &actor,
            &id,
            Call::OpenComposition {
                comp_id: "pre".into(),
                document,
            },
        );
        ui_call(
            &actor,
            &id,
            Call::Transact {
                label: Some("User delete".into()),
                expected_revision: None,
                body: vec![
                    LayerCommand::Delete {
                        layer_ids: vec!["existing".into()],
                    }
                    .into(),
                ]
                .into(),
            },
        );
        let result=session.call("apply_commands",json!({"compositionId":"pre","commands":[{"type":"set_property","target":"existing","path":"opacity","value":30}]}));
        assert_eq!(result["isError"], true, "{result}");
        let error: Value =
            serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(error["error"], "target_removed", "{error}");
        assert_eq!(error["status"], "dropped");
        assert!(error["reason"].as_str().unwrap().contains("deleted"));
        session.finish(true).unwrap();
        drop(session);
        drop(host);
        drop(actor);
        std::fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn manual_edits_allow_a_waiting_batch_and_a_followup_without_steering() {
    use pm_kernel::{Call, Caller, Command, Request};
    let (root, host, actor, mut session, id) = attached_fixture();
    let initial =
        host.lock().unwrap().read_document(&id).unwrap()["layers"][0]["p"]["opacity"]["v"]
            .as_f64()
            .unwrap();
    pm_mcp::coedit::touch_field(&id, "roundtrip-opacity", true);
    let kernel = actor.handle();
    let project = id.clone();
    let user = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(100));
        for value in [17., initial] {
            let ack = kernel
                .call(
                    &project,
                    Request::new(
                        Caller::native(),
                        Call::Transact {
                            label: Some("User value".into()),
                            expected_revision: None,
                            body: vec![Command::SetStaticOpacity {
                                layer_id: "L".into(),
                                value,
                            }]
                            .into(),
                        },
                    ),
                )
                .wait()
                .unwrap()
                .unwrap();
            assert!(
                !matches!(ack.reply, pm_kernel::Reply::Throw(_)),
                "{:?}",
                ack.reply
            );
        }
        pm_mcp::coedit::touch_field(&project, "roundtrip-opacity", false);
    });
    let args =
        json!({"commands":[{"type":"set_property","target":"L","path":"opacity","value":40}]});
    let result = session.dispatch("apply_commands", &args).unwrap();
    user.join().unwrap();
    assert_eq!(result["status"], "applied", "{result}");
    let opacity = || host.lock().unwrap().read_document(&id).unwrap()["layers"][0]["p"]["opacity"]["v"].as_f64().unwrap();
    assert_eq!(opacity(), 40.);
    let mut next = args;
    next["commands"][0]["value"] = json!(50);
    session.dispatch("apply_commands", &next).unwrap();
    assert_eq!(opacity(), 50.);
    session.finish(true).unwrap();
    drop(session);
    drop(host);
    drop(actor);
    std::fs::remove_dir_all(root).unwrap();
}
/// A held write that lands over a value the person changed while it waited
/// says so, to the agent and to the window, and Undo puts the person's value
/// back.
#[test]
fn a_held_write_over_the_persons_change_is_told_and_can_be_undone() {
    use pm_kernel::{Call, Caller, Command, Request, WriteBody};
    let (root, host, actor, mut session, id) = attached_fixture();
    let app = host.lock().unwrap().coedit_host().unwrap();
    pm_mcp::coedit::touch_field(&id, "overwrite-opacity", true);
    let kernel = actor.handle();
    let project = id.clone();
    let user = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(100));
        let ack = kernel
            .call(
                &project,
                Request::new(
                    Caller::native(),
                    Call::Transact {
                        label: Some("User value".into()),
                        expected_revision: None,
                        body: vec![Command::SetStaticOpacity {
                            layer_id: "L".into(),
                            value: 17.,
                        }]
                        .into(),
                    },
                ),
            )
            .wait()
            .unwrap()
            .unwrap();
        assert!(!matches!(ack.reply, pm_kernel::Reply::Throw(_)), "{:?}", ack.reply);
        pm_mcp::coedit::touch_field(&project, "overwrite-opacity", false);
    });
    let args =
        json!({"commands":[{"type":"set_property","target":"L","path":"opacity","value":40}]});
    let result = session.dispatch("apply_commands", &args).unwrap();
    user.join().unwrap();
    assert_eq!(result["status"], "applied", "{result}");
    assert_eq!(result["overwrote"][0]["layer"], "Synthetic", "{result}");
    assert_eq!(result["overwrote"][0]["property"], "opacity", "{result}");
    let opacity = || host.lock().unwrap().read_document(&id).unwrap()["layers"][0]["p"]["opacity"]["v"].as_f64().unwrap();
    assert_eq!(opacity(), 40.);

    let overwrites = app.take_overwrites(&id);
    assert_eq!(overwrites.len(), 1);
    assert!(app.take_overwrites(&id).is_empty(), "taken once");
    assert_eq!(
        pm_mcp::overwrite::Overwrite::message(&overwrites),
        "An agent replaced your change to “Synthetic”."
    );
    // Undo, as the toast sends it.
    let publication = actor.handle().published(&id).unwrap();
    let ops = pm_mcp::overwrite::Overwrite::restore(&overwrites, &publication.snapshot);
    assert_eq!(ops.len(), 1, "{ops:?}");
    let ack = actor
        .handle()
        .call_blocking(
            &id,
            Request::new(
                Caller::native(),
                Call::Transact {
                    label: Some("Undo Agent Change".into()),
                    body: WriteBody::Ops(ops),
                    expected_revision: Some(publication.revision()),
                },
            )
            .with_document(publication.snapshot.doc_id),
        )
        .unwrap();
    assert!(!matches!(ack.reply, pm_kernel::Reply::Throw(_)), "{:?}", ack.reply);
    assert_eq!(opacity(), 17.);
    // Once the person's value is back, there is nothing left to restore.
    let now = actor.handle().published(&id).unwrap();
    assert!(pm_mcp::overwrite::Overwrite::restore(&overwrites, &now.snapshot).is_empty());

    session.finish(true).unwrap();
    drop(session);
    drop(host);
    drop(actor);
    std::fs::remove_dir_all(root).unwrap();
}

/// Layers are told apart by identity: one an agent adds replaces nothing, and
/// Undo finds the person's layer after others are added above it or removed.
#[test]
fn an_overwrite_follows_its_layer_not_its_position() {
    use pm_kernel::{Call, Caller, Command, Origin, Request, WriteBody};
    use pm_mcp::overwrite::Overwrite;
    let (root, host, actor, mut session, id) = attached_fixture();
    session.finish(true).unwrap();
    let kernel = actor.handle();
    let write = |caller: Caller, body: WriteBody| {
        let ack = kernel
            .call_blocking(
                &id,
                Request::new(
                    caller,
                    Call::Transact { label: None, expected_revision: None, body },
                ),
            )
            .unwrap();
        assert!(!matches!(ack.reply, pm_kernel::Reply::Throw(_)), "{:?}", ack.reply);
        kernel.published(&id).unwrap()
    };
    let person = Caller::native();
    let comp = kernel.published(&id).unwrap().snapshot.open_comp().unwrap();
    let list = || vec!["comps".into(), comp.as_str().into(), "layers".into()];
    let layers = || {
        let p = kernel.published(&id).unwrap();
        let comps = p.snapshot.root().unwrap().get("comps").unwrap();
        comps.get(&comp).unwrap().get("layers").unwrap().to_value()
    };
    let agent = Caller::realm(9_999, 1, Origin::Mcp);
    let opacity = |layer: &str, value: f64| -> WriteBody {
        vec![Command::SetStaticOpacity { layer_id: layer.into(), value }].into()
    };
    let copy = |new: &str| -> WriteBody {
        let mut layer = layers().as_array().unwrap()[0].clone();
        layer.as_object_mut().unwrap().insert("id", pm_model::Value::from(new));
        layer.as_object_mut().unwrap().insert("name", pm_model::Value::from(new));
        WriteBody::Ops(vec![pm_model::Op::Insert {
            path: list(),
            index: 0,
            value: layer,
        }])
    };
    let remove = |layer: &str| {
        WriteBody::Ops(vec![pm_model::Op::Delete {
            path: list(),
            id: layer.into(),
        }])
    };
    let between = |before: &pm_kernel::Published, now: &pm_kernel::Published, after: &pm_kernel::Published| {
        Overwrite::between(&id, "Claude", &before.snapshot, &now.snapshot, &after.snapshot, &now.changes)
    };

    // The person changes a layer; the agent only adds another.
    let before = kernel.published(&id).unwrap();
    let current = write(person, opacity("L", 17.));
    let after = write(agent, copy("title"));
    assert!(between(&before, &current, &after).is_none(), "adding a layer replaces nothing");

    // The person changes L, then adds a layer above it: L moved while the
    // agent waited, and it is still L the agent replaced.
    let before = after;
    write(person, opacity("L", 21.));
    let current = write(person, copy("above"));
    let after = write(agent, opacity("L", 40.));
    let overwrite = between(&before, &current, &after).expect("L was replaced");
    assert_eq!(overwrite.layers, ["Synthetic"]);

    // Every layer above it goes and one with the agent's value takes L's old
    // place: only L is put back.
    write(person, opacity("title", 40.));
    write(person, remove("above"));
    write(person, copy("first"));
    let now = write(person, copy("second"));
    write(
        person,
        WriteBody::Ops(Overwrite::restore(std::slice::from_ref(&overwrite), &now.snapshot)),
    );
    let doc = layers();
    let value = |layer: &str| {
        doc.as_array().unwrap().iter()
            .find(|l| l.get("id").unwrap().as_str() == Some(layer)).unwrap()
            .get("p").unwrap().get("opacity").unwrap().get("v").unwrap().as_f64().unwrap()
    };
    assert_eq!(value("L"), 21.);
    assert_eq!(value("title"), 40.);

    drop(session);
    drop(host);
    drop(actor);
    std::fs::remove_dir_all(root).unwrap();
}

/// Another agent's write that lands while this one waits is not the
/// person's change: nothing is reported.
#[test]
fn a_held_write_over_another_agents_change_is_not_reported() {
    use pm_kernel::{Call, Caller, Command, Origin, Request};
    let (root, host, actor, mut session, id) = attached_fixture();
    let app = host.lock().unwrap().coedit_host().unwrap();
    pm_mcp::coedit::touch_field(&id, "other-agent-opacity", true);
    let kernel = actor.handle();
    let project = id.clone();
    let other = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(100));
        let ack = kernel
            .call(
                &project,
                Request::new(
                    Caller::realm(9_999, 1, Origin::Mcp),
                    Call::Transact {
                        label: Some("Other agent".into()),
                        expected_revision: None,
                        body: vec![Command::SetStaticOpacity {
                            layer_id: "L".into(),
                            value: 23.,
                        }]
                        .into(),
                    },
                ),
            )
            .wait()
            .unwrap()
            .unwrap();
        assert!(!matches!(ack.reply, pm_kernel::Reply::Throw(_)), "{:?}", ack.reply);
        pm_mcp::coedit::touch_field(&project, "other-agent-opacity", false);
    });
    let args =
        json!({"commands":[{"type":"set_property","target":"L","path":"opacity","value":40}]});
    let result = session.dispatch("apply_commands", &args).unwrap();
    other.join().unwrap();
    assert_eq!(result["status"], "applied", "{result}");
    assert!(result.get("overwrote").is_none(), "{result}");
    assert!(app.take_overwrites(&id).is_empty());
    session.finish(true).unwrap();
    drop(session);
    drop(host);
    drop(actor);
    std::fs::remove_dir_all(root).unwrap();
}
/// PM-718, the acceptance case: during an in-app agent run (its turn open,
/// its MCP session not yet finished) the person's Undo, sent as the editor
/// sends ⌘Z, takes back the agent's edits so far as one step first; the
/// person's own step stays on the stack and is the next Undo; every Undo
/// goes back and every Redo forward, never an Undo that redoes.
#[test]
fn undo_during_an_open_agent_turn_takes_back_the_agents_edits_first() {
    use pm_kernel::{Call, Caller, Command, HistoryCall, Reply, Request, WriteBody};
    let (root, host, actor, mut s, id) = attached_fixture();
    let kernel = actor.handle();
    let read = |key: &str| {
        let document = host.lock().unwrap().read_document(&id).unwrap();
        let layer = document["layers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|l| l["id"] == "L")
            .cloned()
            .unwrap();
        layer["p"][key]["v"].clone()
    };
    let person = |call: Call| {
        kernel
            .call_blocking(&id, Request::new(Caller::native(), call))
            .unwrap()
            .reply
    };
    let undo = || {
        person(Call::History(HistoryCall::EditorUndo {
            seal_left_open: true,
        }))
    };
    let redo = || person(Call::History(HistoryCall::Redo));

    // The person types a value (one step of theirs) while the run goes on.
    let typed = person(Call::Transact {
        label: Some("Opacity".into()),
        body: WriteBody::Commands(vec![Command::SetStaticOpacity {
            layer_id: "L".into(),
            value: 7.0,
        }]),
        expected_revision: None,
    });
    assert!(matches!(typed, Reply::Applied { .. }), "{typed:?}");
    // The run moves the layer in two tool calls; its session stays open.
    for x in [1200, 1300] {
        ok(s.call(
            "apply_commands",
            json!({"commands":[{"type":"set_property","target":"L","path":"position.x","value":x}]}),
        ));
    }
    assert_eq!(read("position.x"), json!(1300));

    let first = undo();
    assert!(
        matches!(first, Reply::Bool(true)),
        "{first:?}: opacity {}, x {}",
        read("opacity"),
        read("position.x")
    );
    assert_eq!(read("opacity"), json!(7), "the person's step stays");
    assert_ne!(
        read("position.x"),
        json!(1300),
        "the agent's move is undone"
    );
    assert_ne!(
        read("position.x"),
        json!(1200),
        "both of its calls, as one step"
    );
    assert!(matches!(undo(), Reply::Bool(true)));
    assert_eq!(read("opacity"), json!(100), "then the person's step");
    assert!(matches!(redo(), Reply::Bool(true)));
    assert_eq!(read("opacity"), json!(7));
    assert_ne!(read("position.x"), json!(1300));
    assert!(matches!(redo(), Reply::Bool(true)));
    assert_eq!(read("position.x"), json!(1300), "the agent's move, whole");
    assert!(matches!(redo(), Reply::Bool(false)));

    // The run ends: its steps become one; Undo takes it back whole, then
    // the person's step, and nothing turns into a Redo.
    s.finish(true).unwrap();
    assert!(matches!(undo(), Reply::Bool(true)));
    assert_eq!(read("opacity"), json!(7));
    assert_ne!(read("position.x"), json!(1300));
    assert!(matches!(undo(), Reply::Bool(true)));
    assert_eq!(read("opacity"), json!(100));
    drop(s);
    drop(host);
    drop(actor);
    std::fs::remove_dir_all(root).unwrap();
}

/// A scripted write the person's drag holds is dropped when the script's
/// time runs out: it never lands after the script.
#[test]
fn a_held_scripted_write_never_lands_after_the_script() {
    use pm_kernel::{Caller, GestureCall, Reply, Request};
    let (root, host, actor, mut session, id) = attached_fixture();
    let kernel = actor.handle();
    let ack = kernel
        .call(
            &id,
            Request::new(
                Caller::native(),
                GestureCall::Begin {
                    label: "User drag".into(),
                },
            ),
        )
        .wait()
        .unwrap()
        .unwrap();
    let Reply::Gesture(gesture) = ack.reply else {
        panic!("expected gesture");
    };
    let ran = session.call(
        "run_script",
        json!({"script":"await pm.properties.set(pm.ids.layer('L'), 'opacity', 40);","timeoutSeconds":1}),
    );
    // The script is over; now the person lets go.
    kernel
        .call(
            &id,
            Request::new(Caller::native(), GestureCall::Commit { gesture }),
        )
        .wait()
        .unwrap()
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(600));
    let opacity =
        host.lock().unwrap().read_document(&id).unwrap()["layers"][0]["p"]["opacity"]["v"].clone();
    assert_ne!(opacity, 40, "a held write landed after the script: {ran}");
    session.finish(true).unwrap();
    drop(session);
    drop(host);
    drop(actor);
    std::fs::remove_dir_all(root).unwrap();
}

/// Pause holds each of a script's calls, as it holds a direct call.
#[test]
fn pause_holds_a_scripts_calls() {
    use std::time::Duration;
    let (root, host, actor, session, id) = attached_fixture();
    let app = host.lock().unwrap().coedit_host().unwrap();
    assert!(app.toggle_pause(&id));
    let worker = std::thread::spawn(move || {
        let mut session = session;
        let ran = session.call(
            "run_script",
            json!({"script":"return (await pm.project.state()).layerCount","timeoutSeconds":20}),
        );
        (session, ran)
    });
    std::thread::sleep(Duration::from_millis(800));
    assert!(!worker.is_finished(), "a paused run's script went on");
    app.resume_project(&id);
    let (mut session, ran) = worker.join().unwrap();
    assert_eq!(ran["isError"], false, "{ran}");
    session.finish(true).unwrap();
    drop(session);
    drop(host);
    drop(app);
    drop(actor);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn scripts_can_edit_both_the_same_and_another_layer_after_manual_changes() {
    let (root, host, actor, mut session, id) = attached_fixture();
    let app = host.lock().unwrap().coedit_host().unwrap();
    let kernel = app.kernel.clone();
    // Add a second layer via the agent so the project has layers L and Second.
    let added = session.call(
        "run_script",
        json!({"script":"await pm.layers.add('solid', { name: 'Second', start: 0, duration: 2 });\nreturn (await pm.layers.list()).map((l) => l.id);"}),
    );
    assert_eq!(added["isError"], false, "{added}");
    let out: Value = serde_json::from_str(added["content"][0]["text"].as_str().unwrap()).unwrap();
    let ids = out["value"].as_array().unwrap();
    let other_id = ids
        .iter()
        .filter_map(Value::as_str)
        .find(|s| *s != "L")
        .unwrap()
        .to_owned();
    // Person edits layer L's opacity.
    kernel
        .call(
            &id,
            pm_kernel::Request::new(
                pm_kernel::Caller::native(),
                pm_kernel::Call::Transact {
                    label: Some("User opacity".into()),
                    body: pm_kernel::WriteBody::Commands(vec![
                        pm_kernel::Command::SetStaticOpacity {
                            layer_id: "L".into(),
                            value: 55.0,
                        },
                    ]),
                    expected_revision: None,
                },
            ),
        )
        .wait()
        .unwrap()
        .unwrap();
    // Moving the OTHER layer via edit_layer_strips succeeds.
    let moved = session.call(
        "run_script",
        json!({"script": format!("await pm.timeline.move(pm.ids.layer({other_id:?}), {{ delta: 1 }});\nreturn (await pm.layers.get(pm.ids.layer({other_id:?}))).start;")}),
    );
    assert_eq!(moved["isError"], false, "{moved}");
    let moved_out: Value =
        serde_json::from_str(moved["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(moved_out["value"], 1.0, "{moved_out}");
    let changed = session.call(
        "run_script",
        json!({"script":"await pm.properties.set(pm.ids.layer('L'), 'opacity', 90);"}),
    );
    assert_eq!(changed["isError"], false, "{changed}");
    let doc = host.lock().unwrap().read_document(&id).unwrap();
    let layer = doc["layers"].as_array().unwrap().iter().find(|l| l["id"] == "L").unwrap();
    assert_eq!(layer["p"]["opacity"]["v"].as_f64(), Some(90.));
    session.finish(true).unwrap();
    drop(session);
    drop(host);
    drop(app);
    drop(actor);
    std::fs::remove_dir_all(root).unwrap();
}

/// Sol #2: a write paused before dispatch must check the script's deadline and
/// refuse instead of landing after Resume when the timeout already expired.
#[test]
fn a_paused_script_write_past_deadline_never_lands_after_resume() {
    use std::time::Duration;
    let (root, host, actor, mut session, id) = attached_fixture();
    let app = host.lock().unwrap().coedit_host().unwrap();
    let before = host
        .lock()
        .unwrap()
        .view(&id)
        .unwrap()
        .snapshot
        .layers(None)
        .len();
    assert!(app.toggle_pause(&id));
    let worker = std::thread::spawn(move || {
        let ran = session.call(
            "run_script",
            json!({"script":"await pm.layers.add('solid', { name: 'Late' });","timeoutSeconds":1}),
        );
        (session, ran)
    });
    // Wait past the 1s script deadline while paused, then resume.
    std::thread::sleep(Duration::from_millis(1400));
    app.resume_project(&id);
    let (mut session, ran) = worker.join().unwrap();
    assert_eq!(ran["isError"], true, "{ran}");
    let after = host
        .lock()
        .unwrap()
        .view(&id)
        .unwrap()
        .snapshot
        .layers(None)
        .len();
    assert_eq!(
        after, before,
        "paused write landed after script deadline expired: {ran}"
    );
    session.finish(true).unwrap();
    drop(session);
    drop(host);
    drop(app);
    drop(actor);
    std::fs::remove_dir_all(root).unwrap();
}

/// A composition the agent made is its own to change: it was reported as a
/// target the user had deleted, and the agent stopped to ask.
#[test]
fn a_composition_an_agent_made_is_not_a_deleted_target() {
    let (_root, _h, mut s, _id) = fixture();
    let script = |s: &mut McpSession, text: &str| ok(s.call("run_script", json!({ "script": text })));
    let made = script(
        &mut s,
        "return await pm.compositions.variant({ name: 'Reel', width: 1080, height: 1920 });",
    );
    let named = script(
        &mut s,
        "const c = (await pm.compositions.list()).find((c) => c.name === 'Reel')!;\n\
         await pm.compositions.with(c.id, (pm) => pm.compositions.set({ name: 'Reel, vertical' }));\n\
         return (await pm.compositions.list()).map((c) => c.name);",
    );
    assert_eq!(named["ok"], true, "{made}\n{named}");
    assert!(named["value"].to_string().contains("Reel, vertical"), "{named}");
    assert!(!named.to_string().contains("deleted"), "{named}");
    // And shown in the editor, as part of the script's one Undo step.
    let shown = script(
        &mut s,
        "const c = (await pm.compositions.list()).find((c) => c.name === 'Reel, vertical')!;\n\
         await pm.compositions.open(c.id);\n\
         return (await pm.compositions.list()).find((c) => c.open)?.name;",
    );
    assert_eq!(shown["value"], "Reel, vertical", "{shown}");
}

/// Imports by naming the revision it was given, as the app's importer does.
struct Importer;
impl pm_mcp::services::MediaImporter for Importer {
    fn import(
        &self,
        r: &pm_mcp::services::MediaImport,
    ) -> pm_mcp::Result<pm_mcp::services::ImportedMedia> {
        Ok(pm_mcp::services::ImportedMedia {
            status: "already_available",
            asset: "still".into(),
            name: "still.png".into(),
            kind: "image".into(),
            width: Some(64.),
            height: Some(64.),
            duration: None,
            has_audio: false,
            fingerprint: "print".into(),
            revision: r.frozen.revision,
            note: None,
            layer: None,
            svg_report: None,
        })
    }
}
/// The person edits while a run works: its next media edit goes through, as
/// its other edits do, with nothing read in between. Deleting still asks it to
/// look first.
#[test]
fn media_edits_go_on_after_the_persons_own() {
    let (root, host, actor, mut session, id) = attached_fixture();
    host.lock().unwrap().media_importer = Some(Arc::new(Importer));
    user_opacity(&actor, &id, 55.);
    let imported = ok(session.call("import_media", json!({"path":"/synthetic/still.png"})));
    assert_eq!(imported["assetId"], "still");
    user_opacity(&actor, &id, 60.);
    let folder = ok(session.call("manage_media", json!({"operation":"create_folder","name":"Shots"})));
    assert!(folder["folderId"].is_string(), "{folder}");
    user_opacity(&actor, &id, 65.);
    let refused = session.call("manage_media", json!({"operation":"delete","assetIds":["still"]}));
    assert_eq!(refused["isError"], true, "{refused}");
    assert!(refused.to_string().contains("The project changed"), "{refused}");
    let doc = host.lock().unwrap().read_document(&id).unwrap();
    assert_eq!(doc["layers"][0]["p"]["opacity"]["v"].as_f64(), Some(65.), "the person's edit stays");
    session.finish(true).unwrap();
    drop(session);
    drop(host);
    drop(actor);
    std::fs::remove_dir_all(root).unwrap();
}

/// An expression that can't work is an error, not a change that did nothing.
#[test]
fn a_failing_expression_is_refused_and_leaves_no_trace() {
    let (root, host, actor, mut session, id) = attached_fixture();
    let run = |session: &mut McpSession, script: &str| -> Value {
        let reply = session.call("run_script", json!({"script": script}));
        serde_json::from_str(reply["content"][0]["text"].as_str().unwrap()).unwrap()
    };
    let opacity = |host: &Arc<Mutex<Automation>>| {
        host.lock().unwrap().read_document(&id).unwrap()["layers"][0]["p"]["opacity"].clone()
    };
    let before = opacity(&host);
    for (source, why) in [
        // A name nothing answers to, with the ones that do.
        ("thisComp.layer('L').opacity", "sample(layerId"),
        // Known names, no number: it would keep the old value on every frame.
        ("layer.nothing * 2", "keep its old value"),
        ("sample('gone', 'opacity', t) + 1", "keep its old value"),
    ] {
        let out = run(&mut session, &format!("await pm.properties.expression(pm.ids.layer('L'), 'opacity', {source:?});"));
        assert_eq!(out["ok"], false, "{source}: {out}");
        assert!(out.to_string().contains(why), "{source}: {out}");
        assert_eq!(opacity(&host), before, "{source} rolled back");
    }
    let keyed = run(&mut session, "await pm.edit([{ type: 'replace_keyframes', target: pm.ids.layer('L'), path: 'opacity', keyframes: [{ time: 0, value: 1 }], expression: 'nope + 1' }]);");
    assert!(keyed["ok"] == false && keyed.to_string().contains("nope"), "{keyed}");
    let good = run(&mut session, "const l = pm.ids.layer('L'); await pm.properties.expression(l, 'opacity', 'value * 0.5 + 0 * sample(\"L\", \"position.x\", t)'); return await pm.properties.get(l, 'opacity');");
    assert_eq!(good["ok"], true, "{good}");
    assert!(good["value"]["expression"].is_string() && good["value"].get("error").is_none(), "{good}");
    session.finish(true).unwrap();
    drop(session);
    drop(host);
    drop(actor);
    std::fs::remove_dir_all(root).unwrap();
}
