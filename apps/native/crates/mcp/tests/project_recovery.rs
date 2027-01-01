use pm_kernel::{
    KernelActor, KernelConfig,
    library::LibraryStore,
    locks::OpenDecision,
    persistence::DiskFormat,
    session::{SessionSource, ShellCall, ShellReply},
};
use pm_mcp::{Automation, McpSession, app_host::Host};
use serde_json::json;
use std::{
    path::Path,
    sync::{Arc, Mutex},
};

fn host(root: &Path, attached: bool) -> (Arc<Mutex<Automation>>, Option<KernelActor>) {
    if !attached {
        return (
            Arc::new(Mutex::new(
                Automation::new(root.into(), root.join("exports")).unwrap(),
            )),
            None,
        );
    }
    let actor = KernelActor::spawn(KernelConfig {
        journal_root: Some(root.join("journals")),
        backup_root: Some(root.join("backups")),
        ..Default::default()
    });
    assert!(matches!(
        actor
            .handle()
            .shell(ShellCall::AttachLibrary {
                profile: root.into(),
                format: DiskFormat::V1_2,
                electron_profile: None,
            })
            .wait()
            .unwrap()
            .unwrap(),
        ShellReply::Library(OpenDecision::Writable)
    ));
    let host = Host::new(actor.handle(), root.into());
    (
        Arc::new(Mutex::new(Automation::attached(host, root.join("exports")))),
        Some(actor),
    )
}
fn create_edited(session: &mut McpSession) -> String {
    let id = session
        .dispatch(
            "create_project",
            &json!({"name":"Synthetic recovery fixture"}),
        )
        .unwrap()["projectId"]
        .as_str()
        .unwrap()
        .to_owned();
    session
        .dispatch(
            "start_session",
            &json!({"prompt":"Synthetic recovery check"}),
        )
        .unwrap();
    session.dispatch("apply_commands", &json!({"commands":[{"type":"add_layer","id":"synthetic","layerType":"solid","name":"Synthetic"}]})).unwrap();
    // Match the reported order: export before finish_session groups the undo.
    session.dispatch("save_project", &json!({})).unwrap();
    session
        .dispatch("finish_session", &json!({"commit":true}))
        .unwrap();
    id
}
fn layer_count(session: &mut McpSession) -> u64 {
    session
        .dispatch(
            "start_session",
            &json!({"prompt":"Inspect recovered state"}),
        )
        .unwrap();
    let state = session
        .dispatch("get_project_state", &json!({"indexOnly":true}))
        .unwrap();
    session
        .dispatch("finish_session", &json!({"commit":true}))
        .unwrap();
    state["layerCount"].as_u64().unwrap()
}
fn stop(host: Arc<Mutex<Automation>>, actor: Option<KernelActor>, clean: bool) {
    if clean {
        host.lock().unwrap().close_headless().unwrap();
    }
    drop(host);
    if let Some(actor) = actor {
        actor.shutdown();
    }
}

#[test]
fn clean_headless_save_and_close_reopen_without_recovery() {
    for attached in [false, true] {
        let root = std::env::temp_dir().join(pm_kernel::new_id("clean-mcp-reopen"));
        let (automation, actor) = host(&root, attached);
        let mut session = McpSession::new(automation.clone());
        let id = create_edited(&mut session);
        drop(session);
        stop(automation, actor, true);
        let (automation, actor) = host(&root, attached);
        let mut session = McpSession::new(automation.clone());
        let opened = session
            .dispatch("open_project", &json!({"projectId":id}))
            .unwrap();
        assert_eq!(opened["projectId"], id);
        assert_ne!(opened["recoveryRequired"], true, "{opened}");
        assert_eq!(layer_count(&mut session), 1);
        drop(session);
        stop(automation, actor, true);
        std::fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn mcp_recovery_can_be_accepted_or_declined_with_a_project_bound_ticket() {
    for attached in [false, true] {
        for decision in ["recover", "discard", "open_as_copy"] {
            let root = std::env::temp_dir().join(pm_kernel::new_id("mcp-recovery-choice"));
            let (automation, actor) = host(&root, attached);
            let mut session = McpSession::new(automation.clone());
            let id = create_edited(&mut session);
            drop(session);
            // Simulate interrupted host shutdown: durable edits, no clean close.
            stop(automation, actor, false);
            let (automation, actor) = host(&root, attached);
            let mut session = McpSession::new(automation.clone());
            let required = session
                .dispatch("open_project", &json!({"projectId":id}))
                .unwrap();
            assert_eq!(required["recoveryRequired"], true, "{required}");
            let ticket = &required["ticket"];
            let listed = session.dispatch("list_projects", &json!({})).unwrap();
            assert_eq!(listed["pendingRecoveries"][0]["ticket"], *ticket);
            for (project, choice) in [
                ("another-project", decision),
                (id.as_str(), "open_saved_version"),
            ] {
                assert!(session.dispatch("open_project", &json!({"projectId":project,"recovery":{"ticket":ticket,"decision":choice}})).is_err());
            }
            let args = json!({"projectId":id,"recovery":{"ticket":ticket,"decision":decision}});
            let opened = session.dispatch("open_project", &args).unwrap();
            assert_eq!(opened["projectId"], id);
            assert_ne!(opened["recoveryRequired"], true);
            assert!(
                session.dispatch("open_project", &args).is_err(),
                "ticket cannot be reused"
            );
            assert_eq!(layer_count(&mut session), u64::from(decision != "discard"));
            drop(session);
            stop(automation, actor, true);
            std::fs::remove_dir_all(root).unwrap();
        }
    }
}

/// The eval and pm-run shape: each agent turn is a new connection that opens
/// the project, edits, saves and finishes. Every save writes a project file,
/// including after a turn left work to recover.
#[test]
fn each_connection_saves_the_project_it_opened() {
    for attached in [true, false] {
        let root = std::env::temp_dir().join(pm_kernel::new_id("mcp-turn-saves"));
        let (automation, actor) = host(&root, attached);
        let mut session = McpSession::new(automation.clone());
        let id = create_edited(&mut session);
        drop(session);
        // A host that went down mid-session: the next open recovers the work,
        // and the recovered project carries a path while it stays a library
        // project (w221: every save after that failed with a Storage error).
        stop(automation, actor, false);
        let (automation, actor) = host(&root, attached);
        let mut recovered = false;
        for turn in 0..4 {
            let mut session = McpSession::new(automation.clone());
            let opened = session
                .dispatch("open_project", &json!({"projectId":id}))
                .unwrap();
            if opened["recoveryRequired"] == true {
                recovered = true;
                let args = json!({"projectId":id,"recovery":{"ticket":opened["ticket"],"decision":"recover"}});
                session.dispatch("open_project", &args).unwrap();
            }
            session
                .dispatch(
                    "start_session",
                    &json!({"prompt":"turn","access":"project"}),
                )
                .unwrap();
            session.dispatch("apply_commands", &json!({"commands":[{"type":"add_layer","id":format!("turn{turn}"),"layerType":"solid","name":"Turn"}]})).unwrap();
            let saved = session.dispatch("save_project", &json!({}));
            let saved = saved.unwrap_or_else(|e| panic!("turn {turn}: {e:?}"));
            let path = std::path::PathBuf::from(saved["path"].as_str().unwrap());
            assert!(path.is_file(), "turn {turn}: {saved}");
            session
                .dispatch("finish_session", &json!({"commit":true}))
                .unwrap();
            drop(session);
        }
        assert!(recovered, "the unclean stop left work to recover");
        stop(automation, actor, true);
        std::fs::remove_dir_all(root).unwrap();
    }
}

/// An unclean stop, then one turn that recovers and edits but never saves:
/// the host's clean close puts that work in the library. A recovered project
/// carries its source's path, and the close used to defer it as a working
/// file's, so every later open asked for recovery again (w223).
#[test]
fn a_recovered_project_closes_into_the_library_without_asking_again() {
    for attached in [false, true] {
        let root = std::env::temp_dir().join(pm_kernel::new_id("mcp-recovered-close"));
        let (automation, actor) = host(&root, attached);
        let mut session = McpSession::new(automation.clone());
        let id = create_edited(&mut session);
        drop(session);
        stop(automation, actor, false);
        let (automation, actor) = host(&root, attached);
        let mut session = McpSession::new(automation.clone());
        let offer = session
            .dispatch("open_project", &json!({"projectId":id}))
            .unwrap();
        assert_eq!(offer["recoveryRequired"], true, "{offer}");
        // The offer says what Recover brings back and from when.
        let work = &offer["recovery"]["work"];
        assert!(work["changes"].as_u64().unwrap() > 0, "{offer}");
        assert!(work["until"].as_str().unwrap().ends_with('Z'), "{offer}");
        assert!(
            offer["recovery"]["summary"]
                .as_str()
                .unwrap()
                .contains("never saved"),
            "{offer}"
        );
        let args =
            json!({"projectId":id,"recovery":{"ticket":offer["ticket"],"decision":"recover"}});
        session.dispatch("open_project", &args).unwrap();
        session
            .dispatch(
                "start_session",
                &json!({"prompt":"turn","access":"project"}),
            )
            .unwrap();
        session.dispatch("apply_commands", &json!({"commands":[{"type":"add_layer","id":"unsaved","layerType":"solid","name":"Unsaved"}]})).unwrap();
        session
            .dispatch("finish_session", &json!({"commit":true}))
            .unwrap();
        drop(session);
        stop(automation, actor, true);
        let (automation, actor) = host(&root, attached);
        let mut session = McpSession::new(automation.clone());
        let opened = session
            .dispatch("open_project", &json!({"projectId":id}))
            .unwrap();
        assert_ne!(
            opened["recoveryRequired"], true,
            "attached={attached}: {opened}"
        );
        assert_eq!(layer_count(&mut session), 2);
        drop(session);
        stop(automation, actor, true);
        std::fs::remove_dir_all(root).unwrap();
    }
}

/// A host stopped between the offer and the decision: the ticket the agent
/// holds is gone with it. The decision answers the new host's offer.
#[test]
fn a_recovery_decision_outlives_the_host_that_offered_it() {
    for attached in [false, true] {
        let root = std::env::temp_dir().join(pm_kernel::new_id("mcp-stale-ticket"));
        let (automation, actor) = host(&root, attached);
        let mut session = McpSession::new(automation.clone());
        let id = create_edited(&mut session);
        drop(session);
        stop(automation, actor, false);
        let (automation, actor) = host(&root, attached);
        let mut session = McpSession::new(automation.clone());
        let offer = session
            .dispatch("open_project", &json!({"projectId":id}))
            .unwrap();
        assert_eq!(offer["recoveryRequired"], true, "{offer}");
        drop(session);
        stop(automation, actor, false);
        let (automation, actor) = host(&root, attached);
        let mut session = McpSession::new(automation.clone());
        let args =
            json!({"projectId":id,"recovery":{"ticket":offer["ticket"],"decision":"recover"}});
        let opened = session.dispatch("open_project", &args).unwrap();
        assert_eq!(opened["projectId"], id, "{opened}");
        assert_ne!(opened["recoveryRequired"], true, "{opened}");
        assert_eq!(layer_count(&mut session), 1);
        drop(session);
        stop(automation, actor, true);
        std::fs::remove_dir_all(root).unwrap();
    }
}

/// An agent's connection lost in the middle of a script (its harness killed
/// it): the script's edit is rolled back, the host keeps serving, the next
/// connection opens the project without a recovery question, and so does the
/// next host after a clean stop.
#[test]
fn a_connection_lost_mid_script_rolls_back_and_leaves_nothing_to_recover() {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixStream;
    for attached in [false, true] {
        let root = std::env::temp_dir().join(pm_kernel::new_id("mcp-lost-mid-script"));
        let (automation, actor) = host(&root, attached);
        let mut session = McpSession::new(automation.clone());
        let id = create_edited(&mut session);
        drop(session);
        let shared = automation.clone();
        let mut server = pm_mcp::transport::LoopbackServer::start_unix_with(&root, move || {
            McpSession::new(shared.clone())
        })
        .unwrap();
        let descriptor: serde_json::Value =
            serde_json::from_slice(&std::fs::read(root.join("mcp/connection.json")).unwrap())
                .unwrap();
        let socket = root
            .join("mcp")
            .join(descriptor["socket"].as_str().unwrap());
        let mut stream = UnixStream::connect(&socket).unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut call = |stream: &mut UnixStream, request: serde_json::Value, answer: bool| {
            writeln!(stream, "{request}").unwrap();
            stream.flush().unwrap();
            if !answer {
                return serde_json::Value::Null;
            }
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            serde_json::from_str::<serde_json::Value>(&line).unwrap()
        };
        let token = descriptor["token"].clone();
        call(
            &mut stream,
            json!({"id":0,"method":"connect","token":token}),
            true,
        );
        let tool = |n: u64, name: &str, arguments: serde_json::Value| json!({"id":n,"method":"tools/call","name":name,"arguments":arguments});
        call(
            &mut stream,
            tool(1, "open_project", json!({"projectId":id})),
            true,
        );
        call(
            &mut stream,
            tool(
                2,
                "start_session",
                json!({"prompt":"lost","access":"project"}),
            ),
            true,
        );
        let script = "await pm.layers.add('solid', { name: 'Half done' });\n\
                      const end = Date.now() + 8000; while (Date.now() < end) {}\n\
                      return 'done';";
        call(
            &mut stream,
            tool(
                3,
                "run_script",
                json!({"script":script,"timeoutSeconds":30}),
            ),
            false,
        );
        std::thread::sleep(std::time::Duration::from_millis(300));
        // The agent's process is gone: its socket closes mid-script.
        stream.shutdown(std::net::Shutdown::Both).unwrap();
        drop(stream);
        // The script runs to its end on the host, then finds no one to answer.
        std::thread::sleep(std::time::Duration::from_millis(3000));
        let mut next = pm_mcp::transport::Bridge::open(&root, None).unwrap();
        use pm_mcp::transport::ToolConnection;
        let opened = next
            .invoke("open_project", json!({"projectId":id}))
            .unwrap();
        let text = opened["content"][0]["text"].as_str().unwrap_or_default();
        assert!(!text.contains("recoveryRequired"), "{opened}");
        next.invoke("start_session", json!({"prompt":"look","access":"project"}))
            .unwrap();
        let state = next
            .invoke("get_project_state", json!({"indexOnly":true}))
            .unwrap();
        let state: serde_json::Value =
            serde_json::from_str(state["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(
            state["layerCount"], 1,
            "the lost script's edit was kept: {state}"
        );
        next.invoke("finish_session", json!({"commit":true}))
            .unwrap();
        next.disconnect().unwrap();
        server.shutdown();
        stop(automation, actor, true);
        let (automation, actor) = host(&root, attached);
        let mut session = McpSession::new(automation.clone());
        let reopened = session
            .dispatch("open_project", &json!({"projectId":id}))
            .unwrap();
        assert_ne!(reopened["recoveryRequired"], true, "{reopened}");
        assert_eq!(layer_count(&mut session), 1);
        drop(session);
        stop(automation, actor, true);
        std::fs::remove_dir_all(root).unwrap();
    }
}

/// The profile as a crash would leave it now: its files, without the locks a
/// dead process no longer holds.
fn crashed_copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name();
        if entry.file_type().unwrap().is_dir() {
            crashed_copy(&entry.path(), &to.join(name));
        } else if !name.to_string_lossy().contains(".lock") {
            std::fs::copy(entry.path(), to.join(name)).unwrap();
        }
    }
}
/// Whether Home leaves a project out as a new one never saved; None when the
/// library has no row for it.
fn hidden_from_home(root: &Path, id: &str) -> Option<bool> {
    let store = LibraryStore::open(&root.join("store"));
    let marked = |v: &pm_model::json::Value| v.get("unsavedNew").and_then(|v| v.as_bool()) == Some(true);
    let rows = store.read("projects").unwrap()?;
    let row = rows
        .as_array()?
        .iter()
        .find(|row| row.get("id").and_then(|v| v.as_str()) == Some(id))?;
    let meta = store.read(&format!("projectMeta.{id}")).unwrap()?;
    assert_eq!(marked(row), marked(&meta), "the row and its project agree");
    Some(marked(row))
}

#[test]
fn a_created_project_is_kept_as_soon_as_the_reply_arrives() {
    for attached in [false, true] {
        let root = std::env::temp_dir().join(pm_kernel::new_id("created-mcp-kept"));
        let crashed = std::env::temp_dir().join(pm_kernel::new_id("created-mcp-crashed"));
        let (automation, actor) = host(&root, attached);
        let mut session = McpSession::new(automation.clone());
        let id = session
            .dispatch("create_project", &json!({"name":"Synthetic empty"}))
            .unwrap()["projectId"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_eq!(hidden_from_home(&root, &id), Some(false));
        crashed_copy(&root, &crashed);
        drop(session);
        stop(automation, actor, true);
        // Closed untouched, or lost to a crash right after the reply.
        for root in [root, crashed] {
            assert_eq!(hidden_from_home(&root, &id), Some(false));
            let (automation, actor) = host(&root, attached);
            let mut session = McpSession::new(automation.clone());
            let opened = session
                .dispatch("open_project", &json!({"projectId":id}))
                .unwrap();
            assert_eq!(opened["projectId"], id);
            assert_ne!(opened["recoveryRequired"], true, "{opened}");
            assert_eq!(layer_count(&mut session), 0);
            drop(session);
            stop(automation, actor, true);
            std::fs::remove_dir_all(root).unwrap();
        }
    }
}

#[test]
fn a_new_project_made_by_hand_stays_out_of_home_until_it_is_saved() {
    let root = std::env::temp_dir().join(pm_kernel::new_id("new-by-hand"));
    let (automation, actor) = host(&root, true);
    let kernel = actor.as_ref().unwrap().handle();
    let project = pm_model::json::parse(
        r##"{"id":"P","name":"By hand","compId":"C","compName":"Main","w":640,"h":360,"fps":30,"dur":5,"bg":"#000000","assets":{},"comps":{},"layers":[]}"##,
    )
    .unwrap();
    let ShellReply::Opened { session, .. } = kernel
        .shell(ShellCall::Open {
            id: "P".into(),
            source: SessionSource::New(project),
            electron_profile: None,
        })
        .wait()
        .unwrap()
        .unwrap()
    else {
        panic!("the new project did not open")
    };
    assert_eq!(hidden_from_home(&root, "P"), Some(true));
    kernel.shell(ShellCall::Save(session)).wait().unwrap().unwrap();
    assert_eq!(hidden_from_home(&root, "P"), Some(false));
    stop(automation, actor, true);
    std::fs::remove_dir_all(root).unwrap();
}
