use pm_mcp::{Automation, McpSession, catalog, transport::Rpc};
use serde_json::{Value, json};
use std::{
    io::Write,
    path::PathBuf,
    process::{Command, Stdio},
    sync::{Arc, Mutex},
};
struct Fixture {
    root: PathBuf,
    host: Arc<Mutex<Automation>>,
}
impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(pm_kernel::new_id("pm-mcp-test"));
        let host = Arc::new(Mutex::new(
            Automation::new(root.clone(), root.join("exports")).unwrap(),
        ));
        Self { root, host }
    }
    fn session(&self) -> McpSession {
        McpSession::new(self.host.clone())
    }
    fn create(&self) -> String {
        self.host
            .lock()
            .unwrap()
            .create_project(&json!({"name":"Synthetic MCP fixture"}))
            .unwrap()["projectId"]
            .as_str()
            .unwrap()
            .into()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
fn value(result: Value) -> Value {
    assert_eq!(result["isError"], false, "{result}");
    serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
}

fn start(s: &mut McpSession) {
    value(s.call("start_session", json!({"prompt":"Synthetic test"})));
}

#[test]
fn project_session_includes_hand_editing_guidance() {
    let fixture = Fixture::new();
    fixture.create();
    // Every session, whatever its access or context, gets every agent's
    // instructions word for word; what differs is its situation.
    for args in [
        json!({"prompt":"Make a 5 s title card"}),
        json!({"prompt":"Make a 5 s title card","includeExtensionStaging":true}),
        json!({"prompt":"Inspect the composition","access":"editor"}),
        json!({"prompt":"Set up the app","context":"app"}),
    ] {
        let opened = value(fixture.session().call("start_session", args));
        assert_eq!(opened["instructions"], pm_agents::AGENT_INSTRUCTIONS);
        assert!(pm_agents::AGENT_INSTRUCTIONS.contains("Leave the project ready for hand editing"));
    }
    let start_tool = catalog::spec("start_session").unwrap();
    assert!(
        start_tool["description"]
            .as_str()
            .unwrap()
            .contains("hand-editing guidance")
    );
}

#[test]
fn scripted_agent_commits_a_five_second_title_card_ready_for_hand_editing() {
    let fixture = Fixture::new();
    fixture.create();
    let mut rpc = Rpc::new(fixture.session());
    let initialized = rpc
        .handle(json!({
            "jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}
        }))
        .unwrap();
    assert_eq!(initialized["result"]["serverInfo"]["name"], "powermove");
    let mut id = 1;
    let mut tool = |name, arguments| {
        id += 1;
        let response = rpc
            .handle(json!({
                "jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":name,"arguments":arguments}
            }))
            .unwrap();
        assert!(response.get("error").is_none(), "{response}");
        value(response["result"].clone())
    };

    // A deterministic agent peer reads the brief and uses the real MCP tools.
    let session = tool("start_session", json!({"prompt":"Make a 5 s title card"}));
    let instructions = session["instructions"].as_str().unwrap();
    assert!(instructions.contains("Leave the project ready for hand editing"));
    tool("get_project_state", json!({"indexOnly":true}));
    tool(
        "apply_commands",
        json!({"commands":[
            {"type":"set_composition","patch":{"name":"Title card","duration":5}},
            {"type":"add_layer","id":"plate","name":"Title plate","layerType":"shape","duration":5,
                "content":{"shape":"rect","w":600,"h":140}},
            {"type":"add_layer","id":"title","name":"Title text","layerType":"text","duration":5,
                "content":{"text":"Opening title"}},
            {"type":"group_layers","targets":["plate","title"],"name":"Headline"},
            {"type":"add_marker","time":0,"name":"Title appears"}
        ]}),
    );
    tool("finish_session", json!({"commit":true}));
    tool(
        "start_session",
        json!({"prompt":"Verify the finished title card","access":"editor"}),
    );
    let state = tool("get_project_state", json!({}));
    assert_eq!(state["composition"]["duration"].as_f64(), Some(5.0));
    let layers = state["layers"].as_array().unwrap();
    assert_eq!(layers.len(), 3);
    let group = layers
        .iter()
        .find(|layer| layer["name"] == "Headline")
        .unwrap();
    assert_eq!(group["type"], "group");
    assert!(group["group"].is_null());
    for (name, kind) in [("Title plate", "shape"), ("Title text", "text")] {
        let layer = layers.iter().find(|layer| layer["name"] == name).unwrap();
        assert_eq!(layer["type"], kind);
        assert_eq!(layer["group"], group["id"]);
    }
    assert_eq!(state["markers"][0]["name"], "Title appears");
    tool("finish_session", json!({"commit":true}));
}

fn add(s: &mut McpSession, id: &str) {
    value(s.call("apply_commands",json!({"commands":[{"type":"add_layer","id":id,"layerType":"solid","name":"Synthetic solid"}]})));
}
fn node(script: &str, input: Option<&Value>) -> Value {
    let mut command = Command::new("node");
    command.arg(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("scripts")
            .join(script),
    );
    if input.is_some() {
        command.stdin(Stdio::piped());
    }
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .expect("Node 26 required for frozen TS oracle");
    if let Some(input) = input {
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.to_string().as_bytes())
            .unwrap();
    }
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}
#[test]
fn all_schemas_equal_executed_tag_source() {
    let output = Command::new("node")
        .arg(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("scripts/tag-oracle.mjs"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let current = Command::new("node")
        .arg(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("scripts/main-oracle.mjs"))
        .output()
        .unwrap();
    assert!(
        current.status.success(),
        "{}",
        String::from_utf8_lossy(&current.stderr)
    );
    assert_eq!(catalog::tools().len(), 67);
    assert_eq!(
        catalog::legacy_catalog()["tools"].as_array().unwrap().len(),
        67
    );
    let mut names = std::collections::HashSet::new();
    for tool in catalog::tools() {
        assert!(names.insert(tool["name"].as_str().unwrap()));
        assert!(tool.get("outputSchema").is_none());
    }
}
/// What tools/list shows an agent: run_script, then `tools` that a script
/// can't replace, in catalog order.
fn agent_listing(tools: Vec<Value>) -> Value {
    let mut listed = vec![pm_mcp::script::spec()];
    listed.extend(
        tools
            .into_iter()
            .filter(|t| pm_mcp::script::AGENT_TOOLS.contains(&t["name"].as_str().unwrap_or(""))),
    );
    Value::Array(listed)
}
#[test]
fn captured_installed_stdio_pairs_replay_with_owner_3d_contract() {
    let f = Fixture::new();
    let mut rpc = Rpc::new(f.session());
    let fixture: Value =
        serde_json::from_str(include_str!("../fixtures/transport-installed.json")).unwrap();
    assert_eq!(fixture["projectToolsCaptured"], false);
    for pair in fixture["pairs"].as_array().unwrap() {
        assert_eq!(
            rpc.handle(pair["request"].clone()).unwrap(),
            if pair["request"]["method"] == "tools/list"
                && pair["response"]["result"]["tools"].is_array()
            {
                let mut expected = pair["response"].clone();
                let main: Value =
                    serde_json::from_str(include_str!("../fixtures/catalog-main-c7f46a056.json"))
                        .unwrap();
                assert_eq!(
                    expected["result"]["tools"],
                    catalog::legacy_catalog()["tools"]
                );
                let studio: Value =
                    serde_json::from_str(include_str!("../fixtures/studio3d-native-catalog.json"))
                        .unwrap();
                let mut tools = main["tools"].as_array().unwrap().clone();
                let projects: Value =
                    serde_json::from_str(include_str!("../fixtures/project-native-catalog.json"))
                        .unwrap();
                let media: Value =
                    serde_json::from_str(include_str!("../fixtures/media-native-catalog.json"))
                        .unwrap();
                // Live viewer guidance is a pinned delta over the frozen catalog.
                let viewer = include_bytes!("../fixtures/viewer-handles-native-catalog.json");
                assert_eq!(
                    pm_model::hash::sha256_hex(viewer),
                    "8a91a83136fe5583fdc864670e713f0233d1cf9025cc7a50357c0f58b68d6293"
                );
                let viewer: Value = serde_json::from_slice(viewer).unwrap();
                let speed: Value =
                    serde_json::from_str(include_str!("../fixtures/mcp-speed-catalog.json"))
                        .unwrap();
                let extensions: Value =
                    serde_json::from_str(include_str!("../fixtures/extension-session-native-catalog.json"))
                        .unwrap();
                for replacement in studio["tools"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .chain(projects["tools"].as_array().unwrap())
                    .chain(media["tools"].as_array().unwrap())
                    .chain(viewer["tools"].as_array().unwrap())
                    .chain(extensions["tools"].as_array().unwrap())
                {
                    *tools
                        .iter_mut()
                        .find(|t| t["name"] == replacement["name"])
                        .unwrap() = replacement.clone();
                }
                for tool in &mut tools {
                    if tool["name"] == "apply_commands" {
                        let description = tool["description"].as_str().unwrap();
                        tool["description"] = json!(format!(
                            "{description} add_composition {{id?, name?, width?, height?, fps?, duration?, background?}} adds an empty composition (the open one's settings fill what is left out); duplicate_composition {{target, id?}} copies one with its layers; neither opens it: pass its id as compositionId to edit or export it. Use add_marker only when requested or when a few sparse structural cues would help. edit_vector accepts target, action, pathId, animatorId, time (composition seconds) and patch. Vector actions are convertShape, addPath, append, prepend, editPoints, insert, delete, bend, cut, close, open, reverse, outlineStroke, key, setMorph, morphToLayer, morphToGeometry, setStyle, addAnimator, setAnimator, removeAnimator, reorderAnimator, setFollow, staggerChildren. Use zero-based contour and segment indices and stable point IDs. Use set_property or replace_keyframes for Path and animator channels."
                        ));
                    }
                    if tool["name"] == "render_frames" {
                        tool["inputSchema"]["properties"]["width"]["maximum"] = json!(8192);
                        // Colour reads instead of frames (w262).
                        tool["inputSchema"]["properties"]["measure"] = json!({
                            "type":"object","additionalProperties":false,
                            "properties":{"region":{"type":"array","minItems":4,"maxItems":4,"items":{"type":"number","minimum":0,"maximum":1}}},
                            "description":"Return colour measurements of each frame (luma and RGB statistics, white-balance cast, black and white levels, saturation, a waveform and vectorscope summary) instead of the frames; region [x0, y0, x1, y1] as fractions of the frame."
                        });
                    }
                    let overlay = &speed["overlays"][tool["name"].as_str().unwrap()];
                    if let Some(note) = overlay["note"].as_str() {
                        tool["description"] = json!(format!("{note}\n\n{}", tool["description"].as_str().unwrap()));
                    }
                    if let Some(properties) = overlay["properties"].as_object() {
                        tool["inputSchema"]["properties"].as_object_mut().unwrap().extend(properties.clone());
                    }
                    if catalog::COMPOSITION_TOOLS.contains(&tool["name"].as_str().unwrap()) {
                        tool["inputSchema"]["properties"]["compositionId"] = json!({"type":"string","minLength":1,"description":"Target composition ID from get_project_state.compositions. Omit for the open composition. Does not navigate the editor."});
                    }
                }
                // The native window tools follow the pinned catalog.
                tools.extend(catalog::native_tools().iter().cloned());
                // Agents are listed run_script and the tools a script can't
                // replace; the rest answer by name.
                expected["result"]["tools"] = agent_listing(tools);
                expected
            } else if pair["request"]["method"] == "initialize"
                && pair["response"]["result"].is_object()
            {
                // Every agent's instructions replace the captured catalog's.
                let mut expected = pair["response"].clone();
                expected["result"]["instructions"] = json!(pm_agents::AGENT_INSTRUCTIONS);
                expected
            } else {
                pair["response"].clone()
            }
        );
    }
}
#[test]
fn vector_point_keys_round_trip_through_apply_commands() {
    let f = Fixture::new();
    let id = f.create();
    let mut session = f.session();
    start(&mut session);
    value(session.call(
        "apply_commands",
        json!({"commands":[
            {"type":"add_layer","id":"vector","layerType":"shape","duration":2},
            {"type":"edit_vector","target":"vector","pathId":"path","action":"addPath"},
            {"type":"edit_vector","target":"vector","pathId":"path","action":"append",
             "patch":{"point":{"id":"first","x":10,"y":20}}},
            {"type":"edit_vector","target":"vector","pathId":"path","action":"append",
             "patch":{"point":{"id":"second","x":40,"y":60}}},
            {"type":"edit_vector","target":"vector","pathId":"path","action":"key","time":0.5}
        ]}),
    ));
    let project = f.host.lock().unwrap().read_document(&id).unwrap();
    let layer = project["layers"].as_array().unwrap().iter()
        .find(|layer| layer["id"] == "vector").unwrap();
    let path = &layer["d"]["paths"][0];
    assert_eq!(path["p"]["path"]["kf"].as_array().unwrap().len(), 1);
    let key = &path["p"]["path"]["kf"][0];
    assert_eq!(key["t"], 0.5);
    assert_eq!(key["v"]["contours"][0]["points"][0]["x"], 10.0);
    assert_eq!(key["v"]["contours"][0]["points"][1]["y"], 60.0);
}

#[test]
fn source_bodies_match_state_and_timeline_pages() {
    let f = Fixture::new();
    let id = f.create();
    let mut session = f.session();
    start(&mut session);
    add(&mut session, "L-fixture");
    for (tool, args) in [
        ("get_project_state", json!({})),
        ("get_project_state", json!({"indexOnly":true})),
        (
            "get_project_state",
            json!({"layerSearch":"SYNTHETIC","propertyLimit":2,"propertyOffset":1,"keyframeLimit":0}),
        ),
        ("get_project_state", json!({"layerOffset":5})),
        ("get_timeline", json!({})),
        ("get_timeline", json!({"offset":3,"limit":1})),
    ] {
        let host = f.host.lock().unwrap();
        let project = host.read_document(&id).unwrap();
        let selection = host.selection(&id).unwrap();
        drop(host);
        let mut expected = node(
            "source-pairs.mjs",
            Some(&json!({"project":project,"selection":selection,"tool":tool,"arguments":args})),
        );
        let mut actual = value(session.call(tool, args));
        if tool == "get_project_state" {
            // Additive: the compositions, and the project's own id and name.
            for added in ["compositions", "projectId", "projectName"] {
                actual.as_object_mut().unwrap().remove(added);
            }
            // v1 labelled the project's id and name as the composition's;
            // a read names the open composition.
            assert_eq!(actual["composition"]["id"], project["compId"]);
            assert_eq!(actual["composition"]["name"], project["compName"]);
            // The legacy reference still returns the retired agent notes index.
            assert!(actual.get("memory").is_none());
            expected.as_object_mut().unwrap().remove("memory");
            expected["composition"]["id"] = project["compId"].clone();
            expected["composition"]["name"] = project["compName"].clone();
            let operations = expected["availableOperations"].as_array_mut().unwrap();
            let index = operations
                .iter()
                .position(|operation| operation == "set_content")
                .unwrap();
            operations.insert(index + 1, json!("edit_vector"));
            operations.insert(index + 2, json!("edit_mask"));
            operations.insert(index + 3, json!("edit_timing"));
            let index = operations
                .iter()
                .position(|operation| operation == "set_composition")
                .unwrap();
            for (offset, added) in [
                "add_composition",
                "duplicate_composition",
                "rename_composition",
                "delete_composition",
            ]
            .iter()
            .enumerate()
            {
                operations.insert(index + 1 + offset, json!(added));
            }
        }
        assert_eq!(actual, expected, "{tool}");
    }
}
#[test]
fn guarded_session_commit_squashes_and_undo_works() {
    let f = Fixture::new();
    let id = f.create();
    let mut s = f.session();
    start(&mut s);
    add(&mut s, "L-one");
    value(s.call("apply_commands",json!({"label":"Set opacity","commands":[{"type":"set_property","target":"L-one","path":"opacity","value":42}]})));
    let finished = value(s.call("finish_session", json!({"commit":true})));
    assert_eq!(finished["changed"], true);
    assert!(finished["historyId"].is_string());
    let mut host = f.host.lock().unwrap();
    assert_eq!(host.store(&id).unwrap().history().len(), 1);
    host.kernel().unwrap().sync_all();
    let pm_kernel::journal::Recovery::Recovered(recovered) =
        host.kernel().unwrap().recover(&id, None, None)
    else {
        panic!("expected recoverable grouped history");
    };
    assert_eq!(recovered.history.len(), 1, "squash must reach the journal");
    host.undo(&id, pm_kernel::Origin::Agent, 777).unwrap();
    assert_eq!(host.read_document(&id).unwrap()["layers"], json!([]));
}
#[test]
fn rollback_is_guarded_and_undoable() {
    let f = Fixture::new();
    let id = f.create();
    let mut s = f.session();
    start(&mut s);
    add(&mut s, "L-one");
    value(s.call("rollback_changes", json!({})));
    assert_eq!(
        f.host.lock().unwrap().read_document(&id).unwrap()["layers"],
        json!([])
    );
    add(&mut s, "L-two");
    value(s.call("finish_session", json!({"commit":false})));
    assert_eq!(
        f.host.lock().unwrap().read_document(&id).unwrap()["layers"],
        json!([])
    );
}
#[test]
fn disconnect_rolls_back_and_removes_workspace() {
    let f = Fixture::new();
    let id = f.create();
    let mut s = f.session();
    let opened = value(s.call("start_session", json!({"prompt":"Synthetic"})));
    let path = PathBuf::from(opened["workspace"].as_str().unwrap());
    assert!(path.exists());
    add(&mut s, "L-one");
    s.close().unwrap();
    assert!(!path.exists());
    assert_eq!(
        f.host.lock().unwrap().read_document(&id).unwrap()["layers"],
        json!([])
    );
    // PM-507: the session says its close rolled the run's edits back, once.
    assert!(s.take_rolled_back());
    assert!(!s.take_rolled_back());
}
#[test]
fn a_kept_session_reports_no_rollback() {
    let f = Fixture::new();
    f.create();
    let mut s = f.session();
    start(&mut s);
    add(&mut s, "L-kept");
    let _ = s.call("finish_session", json!({"commit":true}));
    s.close().unwrap();
    assert!(!s.take_rolled_back());
}
#[test]
fn interleaved_edits_refuse_rollback_and_do_not_squash() {
    let f = Fixture::new();
    let id = f.create();
    let mut s = f.session();
    start(&mut s);
    add(&mut s, "L-agent");
    {
        let mut h = f.host.lock().unwrap();
        let revision = h.revision(&id).unwrap();
        h.apply_commands(
            &id,
            vec![
                pm_kernel::CompCommand::Set {
                    patch: Box::new(pm_kernel::commands::comps::CompPatch {
                        name: Some("Foreign work".into()),
                        ..Default::default()
                    }),
                }
                .into(),
            ],
            "Foreign edit",
            pm_kernel::Origin::Agent,
            revision,
            778,
        )
        .unwrap();
    }
    assert_eq!(
        diagnostic(&mut s, "rollback_changes", json!({}))["code"],
        "revision_conflict"
    );
    value(s.call("get_project_state", json!({"indexOnly":true})));
    assert_eq!(
        diagnostic(&mut s, "rollback_changes", json!({}))["code"],
        "revision_conflict"
    );
    let finish = value(s.call("finish_session", json!({"commit":true})));
    assert_eq!(finish["historyId"], Value::Null);
    let h = f.host.lock().unwrap();
    assert_eq!(h.store(&id).unwrap().history().len(), 2);
    assert_eq!(h.read_document(&id).unwrap()["name"], "Foreign work");
}
#[test]
fn batches_are_atomic_and_use_revision_guards() {
    let f = Fixture::new();
    let id = f.create();
    let mut s = f.session();
    start(&mut s);
    let revision = f.host.lock().unwrap().revision(&id).unwrap();
    diagnostic(
        &mut s,
        "apply_commands",
        json!({"commands":[{"type":"add_layer","id":"L-a","layerType":"solid"},{"type":"set_property","target":"missing","path":"opacity","value":0}]}),
    );
    let h = f.host.lock().unwrap();
    assert_eq!(h.revision(&id).unwrap(), revision);
    assert_eq!(h.read_document(&id).unwrap()["layers"], json!([]));
    drop(h);
    let mut h = f.host.lock().unwrap();
    assert!(
        h.apply_commands(
            &id,
            vec![],
            "stale",
            pm_kernel::Origin::Mcp,
            revision + 1,
            900
        )
        .is_err()
    );
}
#[test]
fn planning_and_app_context_access_is_enforced() {
    let f = Fixture::new();
    f.create();
    let mut s = f.session();
    let opened = value(s.call(
        "start_session",
        json!({"prompt":"Inspect","access":"editor"}),
    ));
    assert!(opened.get("workspace").is_none());
    assert_eq!(
        diagnostic(&mut s, "apply_commands", json!({"commands":["{}"]}))["code"],
        "invalid_arguments"
    );
    value(s.call("get_timeline", json!({})));
    value(s.call("finish_session", json!({"commit":false})));
    value(s.call("start_session", json!({"prompt":"App","context":"app"})));
    diagnostic(&mut s, "get_project_state", json!({}));
    assert_eq!(
        diagnostic(&mut s, "store_search", json!({"query":"test"}))["code"],
        "not_available_in_this_build"
    );
}
#[test]
fn selection_errors_never_change_selection() {
    let f = Fixture::new();
    f.create();
    let mut s = f.session();
    start(&mut s);
    add(&mut s, "L-a");
    diagnostic(
        &mut s,
        "select_layers",
        json!({"layerIds":["L-a","missing"]}),
    );
    assert_eq!(
        value(s.call("select_layers", json!({"layerIds":["L-a"]})))["selection"]["layers"],
        json!(["L-a"])
    );
}
#[test]
fn create_save_reopen_library_and_pmv() {
    let f = Fixture::new();
    let id = f.create();
    let mut s = f.session();
    start(&mut s);
    add(&mut s, "L-a");
    let saved = value(s.call("save_project", json!({})));
    let path = PathBuf::from(saved["path"].as_str().unwrap());
    assert!(path.exists());
    assert!(
        pm_kernel::locks::FileLock::acquire(&pm_kernel::locks::project_lock_path(&path)).is_ok(),
        "an independent export must not become the live document's lock"
    );
    value(s.call(
        "apply_commands",
        json!({"commands":[{"type":"set_layer","target":"L-a","patch":{"name":"Second save"}}]}),
    ));
    let second = value(s.call("save_project", json!({})));
    assert_ne!(second["path"], saved["path"]);
    let opened = pm_kernel::open_project(&path, pm_kernel::OpenOptions::default()).unwrap();
    let store = pm_kernel::DocumentStore::open(opened);
    assert_eq!(store.layers()[0].id, "L-a");
    assert_eq!(store.layers()[0].name, "Synthetic solid");
    let second = PathBuf::from(second["path"].as_str().unwrap());
    let opened = pm_kernel::open_project(&second, pm_kernel::OpenOptions::default()).unwrap();
    let store = pm_kernel::DocumentStore::open(opened);
    assert_eq!(store.layers()[0].name, "Second save");
    value(s.call("finish_session", json!({"commit":true})));
    f.host.lock().unwrap().save_library(&id).unwrap();
    let lib = pm_kernel::LibraryStore::open(&f.root);
    assert!(lib.load(&id).unwrap().is_some());
}

#[test]
fn restore_validates_then_remains_undoable() {
    let f = Fixture::new();
    let id = f.create();
    let mut s = f.session();
    start(&mut s);
    add(&mut s, "L-restore");
    let mut h = f.host.lock().unwrap();
    let revision = h.revision(&id).unwrap();
    assert!(
        h.restore(&id, json!({"layers":"invalid"}), revision, 900)
            .is_err()
    );
    assert_eq!(h.revision(&id).unwrap(), revision);
    drop(h);
    value(s.call("rollback_changes", json!({})));
    let mut h = f.host.lock().unwrap();
    assert!(h.store(&id).unwrap().layers().is_empty());
    assert!(matches!(
        h.store(&id)
            .unwrap()
            .changes_since(revision)
            .unwrap()
            .last()
            .unwrap()
            .cause,
        pm_kernel::document::ChangeCause::Restore { .. }
    ));
    h.kernel().unwrap().sync_all();
    let pm_kernel::journal::Recovery::Recovered(recovered) =
        h.kernel().unwrap().recover(&id, None, None)
    else {
        panic!("expected recoverable rollback");
    };
    assert_eq!(recovered.history.len(), 2);
    assert!(
        pm_model::canonical::realize_project(recovered.document.to_value().unwrap())
            .get("layers")
            .unwrap()
            .as_array()
            .unwrap()
            .is_empty()
    );
    h.undo(&id, pm_kernel::Origin::Agent, 901).unwrap();
    assert_eq!(h.store(&id).unwrap().layers()[0].id, "L-restore");
}

#[test]
fn durability_notice_does_not_hide_applied_changes_from_rollback() {
    let f = Fixture::new();
    let id = f.create();
    let journal = f
        .host
        .lock()
        .unwrap()
        .kernel()
        .unwrap()
        .journal_dir(&id)
        .unwrap();
    // Force the next rotation to fail without filling the disk or changing
    // permissions globally. The initial segment remains writable.
    let blocked = journal.join("journal-00000001.log");
    std::fs::create_dir(&blocked).unwrap();
    let mut s = f.session();
    start(&mut s);
    let mut last = Value::Null;
    for i in 0..50 {
        last = value(s.call(
            "apply_commands",
            json!({"commands":[{
                "type":"set_composition", "patch":{"name":format!("Synthetic revision {i}")}
            }]}),
        ));
    }
    assert!(last["notice"].as_str().unwrap().contains("NotDurable"));
    assert_eq!(
        f.host.lock().unwrap().read_document(&id).unwrap()["name"],
        "Synthetic revision 49"
    );
    std::fs::remove_dir(&blocked).unwrap();
    value(s.call("finish_session", json!({"commit":false})));
    assert_eq!(
        f.host.lock().unwrap().read_document(&id).unwrap()["name"],
        "Synthetic MCP fixture"
    );
}

#[test]
fn no_op_run_reports_no_document_changes() {
    let f = Fixture::new();
    let id = f.create();
    let mut s = f.session();
    start(&mut s);
    let revision = f.host.lock().unwrap().revision(&id).unwrap();
    value(s.call(
        "apply_commands",
        json!({"commands":[{"type":"set_composition","patch":{"name":"Synthetic MCP fixture"}}]}),
    ));
    assert_eq!(f.host.lock().unwrap().revision(&id).unwrap(), revision);
    assert_eq!(
        value(s.call("finish_session", json!({"commit":true})))["changed"],
        false
    );
}

#[test]
fn reopening_same_project_fences_the_old_run() {
    let f = Fixture::new();
    let id = f.create();
    let mut s = f.session();
    start(&mut s);
    add(&mut s, "L-preserved");
    {
        let mut host = f.host.lock().unwrap();
        host.create_project(&json!({"name":"Other synthetic project"}))
            .unwrap();
        host.open_project(&id).unwrap();
    }
    assert_eq!(
        diagnostic(&mut s, "get_project_state", json!({}))["code"],
        "invalid_arguments"
    );
    assert_eq!(
        diagnostic(&mut s, "finish_session", json!({"commit":false}))["code"],
        "invalid_arguments"
    );
    assert_eq!(
        f.host.lock().unwrap().store(&id).unwrap().layers()[0].id,
        "L-preserved"
    );
}

fn block_on<F: std::future::Future>(future: F) -> F::Output {
    use std::task::{Context, Poll, Wake, Waker};
    struct Unpark(std::thread::Thread);
    impl Wake for Unpark {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }
    let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
    let mut context = Context::from_waker(&waker);
    let mut future = std::pin::pin!(future);
    loop {
        if let Poll::Ready(value) = future.as_mut().poll(&mut context) {
            return value;
        }
        std::thread::park();
    }
}

#[test]
fn actor_save_handoff_keeps_session_generation_and_file_lock() {
    use pm_kernel::session::{SessionSource, ShellCall, ShellReply};
    let root = std::env::temp_dir().join(pm_kernel::new_id("pm-mcp-actor-save"));
    std::fs::create_dir_all(&root).unwrap();
    // Every copy of the app this user runs shares one lock folder; this
    // test's is its own, so nothing lands in the real one.
    let config = |name: &str| pm_kernel::KernelConfig {
        journal_root: Some(root.join(name).join("journals")),
        lock_root: Some(root.join("locks")),
        ..Default::default()
    };
    let attach = |kernel: &pm_kernel::KernelHandle, name: &str| {
        block_on(kernel.shell(ShellCall::AttachLibrary {
            profile: root.join(name),
            format: pm_kernel::persistence::DiskFormat::V1_2,
            electron_profile: None,
        }))
        .unwrap()
        .unwrap();
    };
    let actor = pm_kernel::KernelActor::spawn(config("agent"));
    let kernel = actor.handle();
    attach(&kernel, "agent");
    // Another copy of the app (another profile) opening the same file.
    let other = pm_kernel::KernelActor::spawn(config("other"));
    attach(&other.handle(), "other");
    let open_elsewhere = |path: &std::path::Path| {
        let ShellReply::Opened {
            session, decision, ..
        } = block_on(other.handle().shell(ShellCall::Open {
            id: "P-other".into(),
            source: SessionSource::File(path.into()),
            electron_profile: None,
        }))
        .unwrap()
        .unwrap()
        else {
            panic!("expected the other copy to open the file");
        };
        block_on(other.handle().shell(ShellCall::Close(session)))
            .unwrap()
            .unwrap();
        decision
    };
    let source = || {
        SessionSource::New(
            pm_model::json::parse(
                &json!({
                    "id":"P-actor", "compId":"C-actor", "compName":"Main", "comps":{},
                    "name":"Synthetic actor save", "w":200,"h":100,"fps":30,"dur":2,
                    "work":[0,2],"bg":"#000000","layers":[],"assets":{}
                })
                .to_string(),
            )
            .unwrap(),
        )
    };
    let ShellReply::Opened { session, .. } = block_on(kernel.shell(ShellCall::Open {
        id: "P-actor".into(),
        source: source(),
        electron_profile: None,
    }))
    .unwrap()
    .unwrap() else {
        panic!("expected open session");
    };
    let host = pm_mcp::ActorAutomation::new(kernel.clone());
    let path = root.join("actor.pmv");
    assert!(matches!(
        block_on(host.save_as(session.clone(), path.clone())).unwrap(),
        ShellReply::Saved {
            recovery_copy: None,
            ..
        }
    ));
    // The session the agent saved holds the file: another copy of the app
    // opens it only as a copy, before and after a save in place.
    assert_eq!(
        open_elsewhere(&path),
        pm_kernel::locks::OpenDecision::AsCopy(pm_kernel::locks::CopyReason::Locked)
    );
    assert!(matches!(
        block_on(host.save(session.clone())).unwrap(),
        ShellReply::Saved { .. }
    ));
    assert_eq!(
        open_elsewhere(&path),
        pm_kernel::locks::OpenDecision::AsCopy(pm_kernel::locks::CopyReason::Locked)
    );
    block_on(kernel.shell(ShellCall::Close(session.clone())))
        .unwrap()
        .unwrap();
    // Closed, the lock is released: the other copy may write it.
    assert_eq!(
        open_elsewhere(&path),
        pm_kernel::locks::OpenDecision::Writable
    );
    assert!(
        block_on(host.save(session)).is_err(),
        "stale session must not save"
    );
    actor.shutdown();
    other.shutdown();
    assert!(pm_kernel::open_project(&path, pm_kernel::OpenOptions::default()).is_ok());
    std::fs::remove_dir_all(root).unwrap();
}
#[test]
fn unknown_pending_and_malformed_arguments_are_structured() {
    let f = Fixture::new();
    f.create();
    let mut s = f.session();
    start(&mut s);
    assert_eq!(
        diagnostic(&mut s, "render_frames", json!({}))["code"],
        "not_available_in_this_build"
    );
    diagnostic(&mut s, "invented_tool", json!({}));
    diagnostic(&mut s, "get_timeline", json!({"limit":0}));
    diagnostic(&mut s, "get_timeline", json!({"extra":1}));
    diagnostic(&mut s, "select_layers", json!({"layerIds":["a","a"]}));
}
#[test]
fn automation_events_and_unwired_hooks_are_truthful() {
    let f = Fixture::new();
    let mut h = f.host.lock().unwrap();
    let events = h.subscribe();
    let id = h.create_project(&json!({"name":"Synthetic"})).unwrap()["projectId"]
        .as_str()
        .unwrap()
        .to_owned();
    let event = events.recv().unwrap();
    assert_eq!(event.project_id, id);
    assert!(event.revision > 0);
    assert!(h.surfaces.is_none());
    assert!(
        h.capture_frames(&pm_mcp::CaptureRequest {
            project_id: id.clone(),
            revision: h.revision(&id).unwrap(),
            times: vec![0.],
            width: 480
        })
        .is_err()
    );
}

#[test]
fn loopback_authentication_catalog_and_descriptor_lifetime() {
    use std::{
        io::{BufRead, BufReader},
        net::TcpStream,
        os::unix::fs::PermissionsExt,
    };
    let f = Fixture::new();
    let mut server = pm_mcp::transport::LoopbackServer::start(&f.root, f.host.clone()).unwrap();
    let file = server.descriptor_path().to_owned();
    let descriptor: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(
        std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let connect =
        || TcpStream::connect(("127.0.0.1", descriptor["port"].as_u64().unwrap() as u16)).unwrap();
    let mut bad = connect();
    writeln!(
        bad,
        "{}",
        json!({"id":1,"method":"connect","token":"wrong"})
    )
    .unwrap();
    let mut line = String::new();
    BufReader::new(bad).read_line(&mut line).unwrap();
    let response: Value = serde_json::from_str(&line).unwrap();
    assert!(response.get("error").is_some());
    let mut stream = connect();
    writeln!(
        stream,
        "{}",
        json!({"id":2,"method":"connect","token":descriptor["token"]})
    )
    .unwrap();
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    line.clear();
    reader.read_line(&mut line).unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&line).unwrap()["result"]["connected"],
        true
    );
    writeln!(stream, "{}", json!({"id":3,"method":"tools/list"})).unwrap();
    line.clear();
    reader.read_line(&mut line).unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&line).unwrap()["result"],
        agent_listing(catalog::served_tools())
    );
    drop(reader);
    drop(stream);
    server.shutdown();
    assert!(!file.exists());
}
#[test]
fn binary_proxy_edits_and_disconnect_rolls_back() {
    use std::io::{BufRead, BufReader};
    let f = Fixture::new();
    let id = f.create();
    let mut server = pm_mcp::transport::LoopbackServer::start(&f.root, f.host.clone()).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_powermove-mcp"))
        .args(["--powermove-mcp", "--profile"])
        .arg(&f.root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    let mut next = 0;
    {
        let mut rpc = |method: &str, params: Value| -> Value {
            next += 1;
            writeln!(
                stdin,
                "{}",
                json!({"jsonrpc":"2.0","id":next,"method":method,"params":params})
            )
            .unwrap();
            stdin.flush().unwrap();
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let result: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(result["id"], next);
            result["result"].clone()
        };
        rpc("initialize", json!({}));
        assert_eq!(
            rpc("tools/list", json!({}))["tools"],
            agent_listing(catalog::served_tools())
        );
        value(rpc(
            "tools/call",
            json!({"name":"start_session","arguments":{"prompt":"Synthetic proxy test"}}),
        ));
        value(rpc(
            "tools/call",
            json!({"name":"apply_commands","arguments":{"commands":[{"type":"add_layer","id":"L-proxy","layerType":"solid"}]}}),
        ));
    }
    assert_eq!(f.host.lock().unwrap().store(&id).unwrap().layers().len(), 1);
    drop(stdin);
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    server.shutdown();
    assert_eq!(f.host.lock().unwrap().store(&id).unwrap().layers().len(), 0);
}
#[test]
fn strip_operations_use_atomic_history_and_keep_input_order() {
    let f = Fixture::new();
    let id = f.create();
    let mut s = f.session();
    start(&mut s);
    value(s.call("apply_commands",json!({"commands":[{"type":"add_layer","id":"L-a","layerType":"solid","duration":1},{"type":"add_layer","id":"L-b","layerType":"solid","duration":2}]})));
    value(s.call(
        "edit_layer_strips",
        json!({"operation":"sequence","layerIds":["L-a","L-b"],"at":2,"gap":0.5}),
    ));
    let h = f.host.lock().unwrap();
    let p = h.read_document(&id).unwrap();
    let layers = p["layers"].as_array().unwrap();
    assert_eq!(layers.iter().find(|l| l["id"] == "L-a").unwrap()["from"], 2);
    assert_eq!(
        layers.iter().find(|l| l["id"] == "L-b").unwrap()["from"],
        3.5
    );
    drop(h);
    let before = f.host.lock().unwrap().revision(&id).unwrap();
    diagnostic(
        &mut s,
        "edit_layer_strips",
        json!({"operation":"move","layerIds":["L-a","L-b"],"at":9}),
    );
    assert_eq!(f.host.lock().unwrap().revision(&id).unwrap(), before);
    let copy = value(s.call(
        "edit_layer_strips",
        json!({"operation":"duplicate","layerIds":["L-a"],"delta":1}),
    ));
    assert_eq!(copy["strips"]["copies"][0]["sourceId"], "L-a");
    assert_eq!(f.host.lock().unwrap().store(&id).unwrap().layers().len(), 3);
    value(s.call("finish_session", json!({"commit":false})));
    assert!(
        f.host
            .lock()
            .unwrap()
            .store(&id)
            .unwrap()
            .layers()
            .is_empty()
    );
}
#[test]
fn library_navigation_and_trash_restore_are_durable_boundaries() {
    let f = Fixture::new();
    let first = f.create();
    let mut s = f.session();
    value(s.call(
        "start_session",
        json!({"prompt":"Library test","context":"app"}),
    ));
    let second = value(s.call(
        "manage_project",
        json!({"operation":"create","name":"Second synthetic"}),
    ))["projectId"]
        .as_str()
        .unwrap()
        .to_owned();
    value(s.call(
        "manage_project",
        json!({"operation":"trash","projectId":first}),
    ));
    let list = value(s.call("manage_project", json!({"operation":"list"})));
    assert_eq!(list["trash"][0]["id"], first);
    value(s.call(
        "manage_project",
        json!({"operation":"restore","projectId":first}),
    ));
    value(s.call(
        "manage_project",
        json!({"operation":"open","projectId":first}),
    ));
    assert_eq!(
        f.host.lock().unwrap().active.as_deref(),
        Some(first.as_str())
    );
    value(s.call("finish_session", json!({"commit":false})));
    assert!(
        pm_kernel::LibraryStore::open(&f.root)
            .load(&second)
            .unwrap()
            .is_some()
    );
}

#[test]
fn legacy_command_result_bodies_match_tag_source() {
    let f = Fixture::new();
    let id = f.create();
    let mut s = f.session();
    start(&mut s);
    add(&mut s, "L-a");
    let commands = json!([
        {"type":"set_layer","target":"L-a","patch":{"visible":false,"name":"Renamed fixture"}},
        {"type":"set_composition","patch":{"name":"Renamed composition","width":1280}},
        {"type":"add_marker","id":"marker-fixture","time":1.25,"name":"Cue"},
        {"type":"remove_marker","index":0},
        {"type":"create_section","section":{"id":"section-fixture","layers":[]}},
        {"type":"update_section","sectionId":"section-fixture","layers":[{"id":"Saved-layer","type":"solid"}],"at":1000,"version":{"id":"SV-fixture"}}
    ]);
    let project = f.host.lock().unwrap().read_document(&id).unwrap();
    let mut expected = node(
        "command-pairs.mjs",
        Some(&json!({"project":project,"commands":commands})),
    );
    for (index, result) in expected.as_array_mut().unwrap().iter_mut().enumerate() {
        result["index"] = json!(index);
        result["ok"] = json!(true);
    }
    let actual = value(s.call("apply_commands", json!({"commands":commands,"verbose":true})));
    assert_eq!(actual["results"], expected);
}
#[test]
fn registry_definitions_back_effect_and_transition_commands() {
    use pm_kernel::state::{Registration, StateOp, StateSnapshot, StateTransaction};
    let owner = pm_kernel::Writer {
        realm: 101,
        generation: 1,
    };
    let def = |id: &str| {
        Registration{project:None,token:format!("token-{id}"),owner,id:id.into(),definition:pm_model::json::parse(&json!({"id":id,"version":1,"label":"Synthetic definition","params":[{"k":"amount","type":"number","def":0.5}]}).to_string()).unwrap()}
    };
    let (state, _) = StateSnapshot::default()
        .stage(StateTransaction {
            expected_revision: None,
            ops: vec![
                StateOp::Register {
                    registry: "effects".into(),
                    entry: def("synthetic-fx"),
                },
                StateOp::Register {
                    registry: "transitions".into(),
                    entry: def("synthetic-transition"),
                },
            ],
        })
        .unwrap();
    let f = Fixture::new();
    let id = f.create();
    let mut s = f.session();
    start(&mut s);
    add(&mut s, "L-a");
    let p = f.host.lock().unwrap().read_document(&id).unwrap();
    let batch=pm_mcp::commands::plan_with_definitions(&p,&[],&[
        json!({"type":"add_effect","target":"L-a","effect":"synthetic-fx"}),
        json!({"type":"set_transition","layer":"L-a","edge":"in","transition":{"type":"synthetic-transition","dur":0.5}})
    ],0.,Some(&state)).unwrap();
    assert!(batch.results[0]["data"]["effectId"].is_string());
    assert_eq!(
        batch.results[1]["data"]["transition"],
        "synthetic-transition"
    );
    let mut h = f.host.lock().unwrap();
    let revision = h.revision(&id).unwrap();
    h.apply_commands(
        &id,
        batch.commands,
        "Synthetic definitions",
        pm_kernel::Origin::Agent,
        revision,
        904,
    )
    .unwrap();
    assert_eq!(
        h.read_document(&id).unwrap()["layers"][0]["fx"][0]["type"],
        "synthetic-fx"
    );
}

/// The built-in transitions are providers from the start, as v1's were: an
/// agent adds a crossfade with no extension installed.
#[test]
fn built_in_transitions_apply_without_an_extension() {
    let state = pm_kernel::state::StateSnapshot::seeded();
    for id in ["crossfade", "wipe", "slide", "zoom"] {
        assert!(state.provider("transitions", id).is_some(), "{id}");
    }
    let f = Fixture::new();
    let id = f.create();
    let mut s = f.session();
    start(&mut s);
    add(&mut s, "L-a");
    let p = f.host.lock().unwrap().read_document(&id).unwrap();
    let batch = pm_mcp::commands::plan_with_definitions(
        &p,
        &[],
        &[json!({"type":"set_transition","layer":"L-a","edge":"in",
            "transition":{"type":"crossfade","dur":0.5}})],
        0.,
        Some(&state),
    )
    .unwrap();
    let mut h = f.host.lock().unwrap();
    let revision = h.revision(&id).unwrap();
    h.apply_commands(
        &id,
        batch.commands,
        "Crossfade",
        pm_kernel::Origin::Agent,
        revision,
        905,
    )
    .unwrap();
    assert_eq!(
        h.read_document(&id).unwrap()["layers"][0]["transitionIn"]["type"],
        "crossfade"
    );
}

// Internal diagnostics retain codes/backing; MCP wire errors expose the tagged message.
fn diagnostic(session: &mut McpSession, name: &str, args: Value) -> Value {
    serde_json::to_value(
        session
            .dispatch(name, &args)
            .expect_err("expected tool refusal"),
    )
    .unwrap()
}

#[test]
fn transform_layers_runs_over_the_batch_selection() {
    let solid = |id: &str| {
        json!({"id":id,"type":"solid","name":id,"from":0,"dur":5,"on":true,"lock":false,
            "parent":null,"group":null,"fx":[],"masks":[],"d":{"w":10,"h":10,"color":"#FF0000"},
            "p":{"opacity":{"v":100,"kf":[]},"position.x":{"v":0,"kf":[]},"position.y":{"v":0,"kf":[]}}})
    };
    let project = json!({"id":"p","name":"p","compId":"root","w":100,"h":100,"fps":30,"dur":5,
        "assets":{},"comps":{},"layers":[solid("a"),solid("b")]});
    let edit = json!({"type":"transform_layers","transform":{"edits":[
        {"path":"properties.opacity","value":{"op":"multiply","args":[{"ref":"current"},0.5]}}
    ]}});
    let batch =
        pm_mcp::commands::plan(&project, &["b".to_owned()], std::slice::from_ref(&edit), 0.)
            .unwrap();
    assert_eq!(batch.commands.len(), 1);
    let mut store = pm_kernel::DocumentStore::new_untitled(
        pm_model::json::parse(&project.to_string()).unwrap(),
    );
    store
        .transact("Transform", pm_kernel::Origin::Agent, &batch.commands)
        .unwrap();
    let after = store.root().unwrap().to_value();
    let layers = after
        .get("comps")
        .and_then(|c| c.get("root"))
        .unwrap_or(&after)
        .get("layers")
        .unwrap()
        .as_array()
        .unwrap();
    let opacity = |l: &pm_model::Value| {
        let v = l
            .get("p")
            .unwrap()
            .get("opacity")
            .unwrap()
            .get("v")
            .unwrap();
        v.as_f64().unwrap()
    };
    assert_eq!(opacity(&layers[0]), 100., "not selected");
    assert_eq!(opacity(&layers[1]), 50.);
    assert!(pm_mcp::commands::plan(&project, &[], &[edit], 0.).is_err());
}

#[test]
fn the_agent_sets_the_project_output() {
    let f = Fixture::new();
    let id = f.create();
    let mut s = f.session();
    start(&mut s);
    let color = |f: &Fixture| f.host.lock().unwrap().read_document(&id).unwrap()["color"].clone();
    let applied = value(s.call(
        "apply_commands",
        json!({"commands":[{"type":"set_composition","patch":{"output":"hlg","masteringPeak":2000}}]}),
    ));
    assert_ne!(applied["results"][0]["ok"], json!(false), "{applied}");
    let read = color(&f);
    assert_eq!(
        (&read["mode"], &read["hdrTransfer"], &read["masteringPeak"]),
        (&json!("hdr"), &json!("hlg"), &json!(2000))
    );
    value(s.call(
        "apply_commands",
        json!({"commands":[{"type":"set_composition","patch":{"output":"sdr"}}]}),
    ));
    assert_eq!(color(&f)["mode"], json!("standard"));
    let refused = s.call(
        "apply_commands",
        json!({"commands":[{"type":"set_composition","patch":{"output":"aces"}}]}),
    );
    assert!(
        refused
            .to_string()
            .contains("output must be sdr, pq or hlg"),
        "{refused}"
    );
}

fn internal_editor(f: &Fixture) -> McpSession {
    f.host.lock().unwrap().agent_grants = Some(Arc::new(|token| {
        (token == "synthetic-editor-token").then(|| ("run-editor".into(), "editor".into()))
    }));
    let mut s = f.session();
    s.set_agent_run("synthetic-editor-token");
    let started = value(s.call("start_session", json!({"prompt":"Build"})));
    assert_eq!(started["access"], "editor");
    s
}
#[test]
fn internal_editor_receives_staging_workspace() {
    let f = Fixture::new();
    f.create();
    let mut s = internal_editor(&f);
    value(s.call("finish_session", json!({"commit":true})));
    let started = value(s.call(
        "start_session",
        json!({"prompt":"Build","includeExtensionStaging":true}),
    ));
    for key in [
        "workspace",
        "stagingDirectory",
        "apiPackDirectory",
        "artifactsDirectory",
    ] {
        assert!(
            std::path::Path::new(started[key].as_str().unwrap()).is_dir(),
            "{key}"
        );
    }
}
#[test]
fn internal_editor_can_select_layers() {
    let f = Fixture::new();
    f.create();
    let mut setup = f.session();
    start(&mut setup);
    add(&mut setup, "L-editor");
    value(setup.call("finish_session", json!({"commit":true})));
    let mut s = internal_editor(&f);
    assert_eq!(
        value(s.call("select_layers", json!({"layerIds":["L-editor"]})))["selection"]["layers"],
        json!(["L-editor"])
    );
}
#[test]
fn internal_editor_can_apply_commands() {
    let f = Fixture::new();
    let id = f.create();
    let mut s = internal_editor(&f);
    add(&mut s, "L-editor");
    assert_eq!(
        f.host.lock().unwrap().read_document(&id).unwrap()["layers"][0]["id"],
        "L-editor"
    );
}
#[test]
fn internal_editor_authority_cannot_be_forged_widened_or_used_after_revocation() {
    let f = Fixture::new();
    f.create();
    let mut s = internal_editor(&f);
    for name in [
        "Bash",
        "Read",
        "Write",
        "read_file",
        "write_file",
        "run_command",
        "import_media",
    ] {
        assert!(s.dispatch(name, &json!({})).is_err(), "{name}");
    }
    let denied = s.dispatch("list_commands", &json!({})).unwrap_err();
    assert!(
        denied.message.contains("Composition-only"),
        "internal editor refusal should name Composition-only, not inspection-only: {}",
        denied.message
    );
    assert!(
        !denied.message.contains("only inspect"),
        "{}",
        denied.message
    );
    value(s.call("finish_session", json!({"commit":true})));
    assert!(
        s.dispatch(
            "start_session",
            &json!({"prompt":"Build","access":"project"})
        )
        .is_err()
    );
    value(s.call("start_session", json!({"prompt":"Build"})));
    f.host.lock().unwrap().agent_grants = Some(Arc::new(|_| None));
    assert!(
        s.dispatch("select_layers", &json!({"layerIds":[]}))
            .is_err()
    );
    for result in [
        s.call("get_project_state", json!({})),
        s.call("finish_session", json!({"commit":true})),
    ] {
        assert_eq!(result["isError"], true);
        assert_eq!(
            result["content"][0]["text"],
            "This agent run is no longer active."
        );
    }
    let mut forged = f.session();
    forged.set_agent_run("run-editor");
    assert!(
        forged
            .dispatch("start_session", &json!({"prompt":"Build"}))
            .is_err()
    );
}

#[test]
fn internal_project_or_full_access_run_does_not_downgrade_when_passing_editor_access() {
    let f = Fixture::new();
    f.create();
    f.host.lock().unwrap().agent_grants = Some(Arc::new(|token| {
        (token == "synthetic-full-token").then(|| ("run-full".into(), "project".into()))
    }));
    let mut s = f.session();
    s.set_agent_run("synthetic-full-token");
    let started = value(s.call(
        "start_session",
        json!({"prompt":"Switch workspace theme","access":"editor"}),
    ));
    assert_eq!(started["access"], "project", "{started}");
    // Editor-wide tools must not be blocked as inspection-only or Composition-only:
    // a host with no window lists the commands a script runs.
    let listed = s.dispatch("list_commands", &json!({})).unwrap();
    assert!(
        listed["commands"]
            .as_array()
            .is_some_and(|c| c.iter().any(|c| c["command"] == "workArea.set")),
        "{listed}"
    );
    assert!(listed["note"].as_str().unwrap().contains("no window"), "{listed}");
    let found = s.dispatch("list_commands", &json!({"query": "cdl"})).unwrap();
    assert_eq!(found["commands"].as_array().unwrap().len(), 2, "{found}");
}

#[test]
#[test]
fn paired_cut_transition_add_and_remove_uses_v1_edge_objects() {
    let f = Fixture::new();
    let id = f.create();
    let mut session = f.session();
    start(&mut session);
    value(session.call(
        "apply_commands",
        json!({"commands":[
            {"type":"add_layer","id":"cut-a","layerType":"solid","from":0,"duration":2},
            {"type":"add_layer","id":"cut-b","layerType":"solid","from":2,"duration":2}
        ]}),
    ));
    let state = pm_kernel::state::StateSnapshot::seeded();
    for (index, transition) in [
        json!({"type":"crossfade","dur":0.5}),
        Value::Null,
        Value::Null,
    ]
    .into_iter()
    .enumerate()
    {
        let mut host = f.host.lock().unwrap();
        let project = host.read_document(&id).unwrap();
        let raw = json!({"type":"set_transition","layer":"cut-a","edge":"out","pairedWith":"cut-b","offset":-0.2,"transition":transition});
        catalog::validate("apply_commands", &json!({"commands":[raw.clone()]})).unwrap();
        let cleaned = pm_mcp::commands::clean_commands(&[raw]).unwrap();
        assert_eq!(
            cleaned[0]["pairedWith"], "cut-b",
            "MCP must not silently turn a pair into a standalone fade"
        );
        assert_eq!(cleaned[0]["offset"], -0.2);
        assert!(
            !catalog::legacy_catalog()["commandFields"]["set_transition"]
                .as_array()
                .unwrap()
                .iter()
                .any(|field| field == "pairedWith")
        );
        let batch =
            pm_mcp::commands::plan_with_definitions(&project, &[], &cleaned, 0., Some(&state))
                .unwrap();
        let revision = host.revision(&id).unwrap();
        host.apply_commands(
            &id,
            batch.commands,
            "Transition",
            pm_kernel::Origin::Mcp,
            revision,
            986 + index as u32,
        )
        .unwrap();
        if index == 2 {
            assert_eq!(
                host.revision(&id).unwrap(),
                revision,
                "repeated removal is a no-op"
            );
        }
        let project = host.read_document(&id).unwrap();
        let layers = project["layers"].as_array().unwrap();
        assert_eq!(layers.len(), 2);
        let a = layers.iter().find(|l| l["id"] == "cut-a").unwrap();
        let b = layers.iter().find(|l| l["id"] == "cut-b").unwrap();
        if index == 0 {
            assert_eq!(a["transitionOut"]["paired"], "cut-b");
            assert_eq!(b["transitionIn"]["paired"], "cut-a");
            assert_eq!(a["transitionOut"]["offset"], -0.2);
            assert_eq!(b["transitionIn"]["dur"], 0.5);
            let revision = host.revision(&id).unwrap();
            host.apply_commands(
                &id,
                vec![
                    pm_kernel::LayerCommand::Set {
                        layer_id: "cut-a".into(),
                        patch: pm_kernel::commands::layers::LayerPatch {
                            from: Some(0.5),
                            ..Default::default()
                        },
                    }
                    .into(),
                ],
                "Move Clip",
                pm_kernel::Origin::Mcp,
                revision,
                990,
            )
            .unwrap();
        } else {
            assert!(a["transitionOut"].is_null());
            assert!(b["transitionIn"].is_null());
        }
    }
}

#[test]
fn project_session_omits_extension_staging_by_default() {
    let f = Fixture::new();
    f.create();
    for args in [
        json!({"prompt":"Trim a clip"}),
        json!({"prompt":"Trim a clip","includeExtensionStaging":false}),
    ] {
        let started = value(f.session().call("start_session", args));
        for field in ["stagingDirectory", "apiPackDirectory", "extensionGuide"] {
            assert!(started.get(field).is_none(), "{field} should be absent");
        }
        assert!(
            !started["instructions"]
                .as_str()
                .unwrap()
                .contains("stagingDirectory")
        );
    }
}

#[test]
fn project_session_can_request_extension_staging() {
    let f = Fixture::new();
    f.create();
    let args = json!({"prompt":"Reuse an installed effect","includeExtensionStaging":true});
    let invalid = json!({"prompt":"Reuse an installed effect","includeExtensionStaging":"true"});
    assert!(catalog::validate("start_session", &invalid).is_err());
    assert!(f.session().dispatch("start_session", &invalid).is_err());
    catalog::validate("start_session", &args).unwrap();
    let mut session = f.session();
    let started = value(session.call("start_session", args));
    for field in ["stagingDirectory", "apiPackDirectory"] {
        assert!(
            std::path::Path::new(started[field].as_str().unwrap()).is_dir(),
            "{field}"
        );
    }
    assert!(started["extensionGuide"].is_string());
}

#[test]
fn fork_tool_description_explains_the_next_step() {
    let description = catalog::spec("fork_builtin_extension").unwrap()["description"]
        .as_str()
        .unwrap();
    assert!(!description.contains("extensions array"), "{description}");
    assert!(description.contains("publish_extensions"), "{description}");
}

/// An agent grades through MCP the way the Color panel does: Color Wheels,
/// Curves and the other grading effects add by id. An id that names no
/// effect (an Aero turn tried "curves" and "colorCorrection") is refused as
/// invalid, never "not available in this build", with the closest ids and
/// every id it may use.
#[test]
fn colour_effects_add_by_id_and_a_wrong_id_names_the_right_ones() {
    let f = Fixture::new();
    let id = f.create();
    let mut s = f.session();
    start(&mut s);
    add(&mut s, "clip");
    value(s.call(
        "apply_commands",
        json!({"commands":[
            {"type":"add_effect","target":"clip","effect":"colorWheels"},
            {"type":"add_effect","target":"clip","effect":"colorCurves"},
            {"type":"add_effect","target":"clip","effect":"levels"},
            {"type":"add_effect","target":"clip","effect":"exposure"},
            {"type":"add_effect","target":"clip","effect":"colorSpaceTransform"}
        ]}),
    ));
    let project = f.host.lock().unwrap().read_document(&id).unwrap();
    let layer = project["layers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|layer| layer["id"] == "clip")
        .unwrap();
    let kinds = layer["fx"]
        .as_array()
        .unwrap()
        .iter()
        .map(|fx| fx["type"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        kinds,
        [
            "colorWheels",
            "colorCurves",
            "levels",
            "exposure",
            "colorSpaceTransform"
        ]
    );
    for (wrong, close) in [("curves", "colorCurves"), ("colorCorrection", "color")] {
        let error = diagnostic(
            &mut s,
            "apply_commands",
            json!({"commands":[{"type":"add_effect","target":"clip","effect":wrong}]}),
        );
        assert_eq!(error["code"], "invalid_arguments", "{error}");
        let message = error["message"].as_str().unwrap();
        assert!(
            message.starts_with(&format!("Unknown effect \"{wrong}\". Did you mean ")),
            "{message}"
        );
        assert!(message.contains(&format!(" {close}")), "{message}");
        assert!(message.contains("colorWheels (Color Wheels)"), "{message}");
        assert!(message.contains("colorCurves (Color Curves)"), "{message}");
    }
    // The list get_workspace_state and Aero's project effects give (the
    // shell half of get_workspace_state isn't in a headless host).
    let effects = f.host.lock().unwrap().effects(Some(&id));
    let listed = effects
        .iter()
        .filter_map(|e| e["id"].as_str())
        .collect::<Vec<_>>();
    for id in ["colorWheels", "colorCurves", "levels", "applyColorLut"] {
        assert!(listed.contains(&id), "{id} in {listed:?}");
    }
}

/// `edit_timing` makes a timeline's clip edits (what extension timelines
/// and agent scripts write): move, trims, split, ripple, lift and tracks.
#[test]
fn edit_timing_makes_a_timelines_clip_edits() {
    let clip = |id: &str, from: f64| {
        json!({"id":id,"type":"video","name":id,"from":from,"dur":4,"on":true,"lock":false,
            "parent":null,"group":null,"fx":[],"masks":[],"d":{"asset":"m","trim":0,"speed":1},"p":{}})
    };
    let project = json!({"id":"p","name":"p","compId":"root","w":100,"h":100,"fps":30,"dur":20,
        "assets":{"m":{"id":"m","kind":"video","name":"m.mov","dur":30}},"comps":{},
        "layers":[clip("a",0.),clip("b",4.),clip("c",8.)]});
    let run = |edits: Value| {
        let edits = edits.as_array().unwrap().clone();
        let batch = pm_mcp::commands::plan(&project, &[], &edits, 0.).unwrap();
        let mut store = pm_kernel::DocumentStore::new_untitled(
            pm_model::json::parse(&project.to_string()).unwrap(),
        );
        store.transact("Edit", pm_kernel::Origin::Agent, &batch.commands).unwrap();
        let after = store.root().unwrap().to_value();
        let comp = after.get("comps").and_then(|c| c.get("root")).unwrap_or(&after);
        let layers = comp.get("layers").unwrap().as_array().unwrap().clone();
        layers
            .iter()
            .map(|l| {
                let s = |k: &str| l.get(k).and_then(pm_model::Value::as_f64).unwrap_or(-1.);
                (l.get("id").unwrap().as_str().unwrap().to_owned(), s("from"), s("dur"), s("track"))
            })
            .collect::<Vec<_>>()
    };
    let find = |all: &[(String, f64, f64, f64)], id: &str| {
        all.iter().find(|l| l.0 == id).cloned().unwrap_or_else(|| panic!("no {id}"))
    };
    let all = run(json!([{"type":"edit_timing","target":"c","action":"moveTo","time":12}]));
    assert_eq!(find(&all, "c").1, 12.);
    let all = run(json!([{"type":"edit_timing","targets":["a","b"],"action":"move","delta":1}]));
    assert_eq!((find(&all, "a").1, find(&all, "b").1), (1., 5.));
    let all = run(json!([{"type":"edit_timing","target":"b","action":"trimOut","time":6}]));
    assert_eq!(find(&all, "b").2, 2.);
    let all = run(json!([{"type":"edit_timing","target":"b","action":"split","time":6,"newId":"b2"}]));
    assert_eq!((find(&all, "b").2, find(&all, "b2").1), (2., 6.));
    let all = run(json!([{"type":"edit_timing","target":"a","action":"rippleTrim","edge":"out","time":2}]));
    assert_eq!((find(&all, "a").2, find(&all, "b").1), (2., 2.), "later clips follow a ripple");
    let all = run(json!([{"type":"edit_timing","targets":["c"],"action":"track","track":2}]));
    assert_eq!(find(&all, "c").3, 2.);
    let bad = json!({"type":"edit_timing","target":"a","action":"trimIn"});
    assert!(pm_mcp::commands::plan(&project, &[], &[bad], 0.).is_err(), "a trim needs its time");
}
