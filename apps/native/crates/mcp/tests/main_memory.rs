use pm_mcp::{Automation, McpSession, memory};
use serde_json::{Value, json};
use std::{
    io::Write,
    path::PathBuf,
    process::{Command, Stdio},
    sync::{Arc, Mutex},
};
fn oracle(input: Value) -> Value {
    let mut child = Command::new("node")
        .arg(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("scripts/memory-pairs.mjs"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.to_string().as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}
fn normalized(value: Value) -> Value {
    serde_json::from_str(&pm_model::json::to_canonical_string(
        &pm_model::json::parse(&value.to_string()).unwrap(),
    ))
    .unwrap()
}
fn entry(id: &str, kind: &str, updated: u32) -> Value {
    json!({"id":id,"kind":kind,"text":format!("Synthetic {kind}"),"author":"agent","createdAt":0,"updatedAt":updated})
}
#[test]
fn native_memory_index_and_list_match_current_main() {
    let entries = json!([entry("goal","goal",1),entry("rule","constraint",2),entry("open","open",3),entry("decision","decision",4),{"id":"empty","kind":"goal","text":" "},{"id":"bad","kind":"unknown","text":"Invalid"},null,entry("goal","decision",6)]);
    let sanitized =
        oracle(json!({"operation":"sanitize","entries":entries,"now":1000}))["result"].clone();
    let notes = pm_model::json::parse(&sanitized.to_string()).unwrap();
    assert_eq!(
        memory::index(&sanitized),
        oracle(json!({"operation":"index","entries":sanitized}))["result"]
    );
    for args in [
        json!({}),
        json!({"kind":"open"}),
        json!({"limit":0}),
        json!({"limit":1}),
        json!({"kind":"decision","limit":1000}),
    ] {
        let expected = oracle(json!({"operation":"list","entries":sanitized,"arguments":args}));
        let listed = pm_mcp::memory_admission::list(Some(&notes), &args);
        assert_eq!(
            normalized(
                serde_json::from_str(&pm_model::json::to_canonical_string(&listed)).unwrap()
            )["memory"],
            expected["result"]
        );
    }
}
#[test]
fn every_memory_write_operation_and_validation_precedence_matches_main() {
    let mut entries = vec![
        entry("goal", "goal", 1),
        entry("constraint", "constraint", 2),
        entry("open", "open", 3),
    ];
    for args in [
        json!({"operation":"add","kind":"goal","text":"Updated goal","resolved":true}),
        json!({"operation":"add","kind":"decision","text":"Decision","why":"Reason"}),
        json!({"operation":"update","id":"open","text":"Open edited","why":"Reason","resolved":true}),
        json!({"operation":"update","id":"open","why":"","resolved":false}),
        json!({"operation":"remove","id":"constraint"}),
    ] {
        let expected = oracle(
            json!({"operation":"apply","entries":entries,"arguments":args,"now":1000,"id":"new"}),
        );
        let plan = memory::apply(&entries, &args, 1000.0, "new", "agent").unwrap();
        assert_eq!(
            normalized(json!({"entries":plan.entries,"entry":plan.entry})),
            expected["result"]
        );
        entries = plan.entries;
    }
    for args in [
        json!({"operation":"remove","id":"missing"}),
        json!({"operation":"update","id":"missing"}),
        json!({"operation":"update","id":"open","kind":"goal"}),
        json!({"operation":"add","kind":"bad","text":""}),
        json!({"operation":"add","kind":"decision","text":" "}),
        json!({"operation":"update","id":"open","text":" "}),
    ] {
        let expected = oracle(
            json!({"operation":"apply","entries":entries,"arguments":args,"now":1000,"id":"new"}),
        );
        // Native memory keeps facts too (PMV-7): main's kinds, plus fact.
        let expected = expected["error"]
            .as_str()
            .unwrap()
            .replace("constraint, decision", "constraint, fact, decision");
        assert_eq!(
            memory::apply(&entries, &args, 1000.0, "new", "agent")
                .err()
                .unwrap()
                .message,
            expected
        );
    }
    let fact = json!({"operation":"add","kind":"fact","text":" IMG_6476 0:02-0:05: the power bank changes hands ","why":"The story's beat"});
    let plan = memory::apply(&entries, &fact, 1000.0, "fact-1", "agent").unwrap();
    assert_eq!(
        plan.entry,
        json!({"id":"fact-1","kind":"fact","text":"IMG_6476 0:02-0:05: the power bank changes hands","author":"agent","createdAt":1000.0,"updatedAt":1000.0,"why":"The story's beat"})
    );
    assert_eq!(plan.entries.len(), entries.len() + 1);
}
#[test]
fn over_capacity_notes_retire_finished_history_before_standing_guidance() {
    let mut entries = (0..99)
        .map(|i| entry(&format!("e{i}"), "decision", i))
        .collect::<Vec<_>>();
    entries[0]["kind"] = json!("constraint");
    entries[80]["resolved"] = json!(true);
    entries.push(entry("goal", "goal", 100));
    let args = json!({"operation":"add","kind":"feedback","text":"Synthetic feedback"});
    let plan = memory::apply(&entries, &args, 1000.0, "new", "agent").unwrap();
    let expected = oracle(
        json!({"operation":"apply","entries":entries,"arguments":args,"now":1000,"id":"new"}),
    );
    assert_eq!(
        normalized(json!({"entries":plan.entries,"entry":plan.entry})),
        expected["result"]
    );
    assert_eq!(plan.retired, vec![entries[80].clone()]);
    assert_eq!(entries.len(), 100, "planning never mutates authored input");
}
#[test]
fn disabled_memory_refuses_before_operation_and_never_exposes_notes() {
    let root = std::env::temp_dir().join(pm_kernel::new_id("main-memory-disabled"));
    std::fs::create_dir_all(&root).unwrap();
    let root = root.canonicalize().unwrap();
    {
        let mut host = Automation::new(root.join("profile"), root.join("exports")).unwrap();
        let project = json!({"id":"memory-fixture","name":"Synthetic","w":320,"h":180,"layers":[],"memoryEnabled":false,"memory":[entry("private","goal",1)]});
        let file = root.join("source.pmv");
        std::fs::write(&file, project.to_string()).unwrap();
        host.open_file("memory-fixture", file).unwrap();
        let shared = Arc::new(Mutex::new(host));
        let mut session = McpSession::new(shared.clone());
        let started = session
            .dispatch("start_session", &json!({"prompt":"Memory disabled"}))
            .unwrap();
        let inputs: Value = serde_json::from_slice(
            &std::fs::read(
                PathBuf::from(started["workspace"].as_str().unwrap())
                    .join("inputs/powermove-project.json"),
            )
            .unwrap(),
        )
        .unwrap();
        assert!(
            inputs.get("memory").is_none(),
            "disabled notes must not leak through generated agent input files"
        );
        let state = session.dispatch("get_project_state", &json!({})).unwrap();
        assert_eq!(state["memory"], json!({"enabled":false}));
        for args in [
            json!({"operation":"list"}),
            json!({"operation":"bad"}),
            json!({"operation":"add","kind":"bad"}),
        ] {
            assert_eq!(
                session
                    .dispatch("project_memory", &args)
                    .unwrap_err()
                    .message,
                memory::DISABLED
            )
        }
        assert_eq!(
            shared
                .lock()
                .unwrap()
                .read_document("memory-fixture")
                .unwrap()["memory"][0]["id"],
            "private"
        );
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn composition_restore_keeps_current_memory_and_agent_access_setting() {
    let root = std::env::temp_dir().join(pm_kernel::new_id("memory-restore"));
    std::fs::create_dir_all(&root).unwrap();
    let root = root.canonicalize().unwrap();
    {
        let mut host = Automation::new(root.join("profile"), root.join("exports")).unwrap();
        let notes = json!([entry("retained", "decision", 5)]);
        let project = json!({"id":"memory-restore","name":"Current","w":320,"h":180,"layers":[],"memory":notes,"memoryEnabled":true});
        let path = root.join("source.pmv");
        std::fs::write(&path, project.to_string()).unwrap();
        host.open_file("memory-restore", path).unwrap();
        let mut snapshot = host.read_document("memory-restore").unwrap();
        snapshot["name"] = json!("Restored composition");
        snapshot["memory"] = json!([]);
        snapshot["memoryEnabled"] = json!(false);
        let revision = host.revision("memory-restore").unwrap();
        host.restore("memory-restore", snapshot, revision, 55)
            .unwrap();
        let after = host.read_document("memory-restore").unwrap();
        assert_eq!(after["memory"], notes);
        assert_eq!(after["memoryEnabled"], true);
        assert_eq!(after["name"], "Restored composition");
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn disabled_note_redaction_is_recursive_preserves_other_fields_and_never_mutates_source() {
    let project = json!({"memoryEnabled":false,"memory":[{"text":"Private"}],"nativeMemoryArchive":[{"text":"Retired"}],"other":{"keep":true},"comps":{"child":{"memory":[{"text":"Child private"}],"other":7}}});
    let original = project.clone();
    let generated = memory::agent_snapshot(&project);
    assert!(generated.get("memory").is_none());
    assert!(generated.get("nativeMemoryArchive").is_none());
    assert!(generated["comps"]["child"].get("memory").is_none());
    assert!(generated["comps"]["child"].get("comps").is_none());
    assert_eq!(generated["other"], project["other"]);
    assert_eq!(generated["comps"]["child"]["other"], 7);
    assert_eq!(project, original);
}

#[test]
fn actual_session_memory_crud_survives_composition_rollback_and_profile_reopen() {
    let root = std::env::temp_dir().join(pm_kernel::new_id("memory-durable-session"));
    std::fs::create_dir_all(&root).unwrap();
    let root = root.canonicalize().unwrap();
    let profile = root.join("profile");
    let exports = root.join("exports");
    let id;
    let expected;
    {
        let mut host = Automation::new(profile.clone(), exports.clone()).unwrap();
        id = host
            .create_project(
                &json!({"name":"Synthetic notes","width":320,"height":180,"duration":2,"fps":30}),
            )
            .unwrap()["projectId"]
            .as_str()
            .unwrap()
            .to_owned();
        let shared = Arc::new(Mutex::new(host));
        let mut session = McpSession::new(shared.clone());
        session
            .dispatch(
                "start_session",
                &json!({"prompt":"Synthetic memory retention"}),
            )
            .unwrap();
        session
            .dispatch(
                "apply_commands",
                &json!({"commands":[{"type":"add_layer","id":"temporary","layerType":"shape"}]}),
            )
            .unwrap();
        let revision = shared.lock().unwrap().revision(&id).unwrap();
        let before_history = shared
            .lock()
            .unwrap()
            .store(&id)
            .unwrap()
            .history()
            .snapshot()
            .to_saved();
        let first=session.dispatch("project_memory",&json!({"operation":"add","kind":"decision","text":"Keep the authored intent","why":"Synthetic reason"})).unwrap();
        let note = first["entry"]["id"].clone();
        assert_eq!(shared.lock().unwrap().revision(&id).unwrap(), revision);
        assert_eq!(
            shared
                .lock()
                .unwrap()
                .store(&id)
                .unwrap()
                .history()
                .snapshot()
                .to_saved(),
            before_history
        );
        let edited = session
            .dispatch(
                "project_memory",
                &json!({"operation":"update","id":note,"text":"Revised intent","resolved":true}),
            )
            .unwrap();
        assert_eq!(edited["entry"]["text"], "Revised intent");
        assert_eq!(edited["entry"]["resolved"], true);
        let goal = session
            .dispatch(
                "project_memory",
                &json!({"operation":"add","kind":"goal","text":"Synthetic goal"}),
            )
            .unwrap();
        session
            .dispatch("project_memory", &json!({"operation":"remove","id":note}))
            .unwrap();
        let listed = session
            .dispatch("project_memory", &json!({"operation":"list"}))
            .unwrap();
        assert_eq!(listed["total"], 1);
        assert_eq!(listed["memory"][0]["id"], goal["entry"]["id"]);
        session.dispatch("rollback_changes", &json!({})).unwrap();
        let value = shared.lock().unwrap().read_document(&id).unwrap();
        assert!(value["layers"].as_array().unwrap().is_empty());
        assert_eq!(value["memory"], listed["memory"]);
        assert_eq!(value["nativeMemoryArchive"][0]["text"], "Revised intent");
        expected = value["memory"].clone();
        session
            .dispatch("finish_session", &json!({"commit":true}))
            .unwrap();
        shared.lock().unwrap().save_library(&id).unwrap();
    }
    {
        let mut reopened = Automation::new(profile, exports).unwrap();
        reopened.open_project(&id).unwrap();
        let value = reopened.read_document(&id).unwrap();
        assert_eq!(value["memory"], expected);
        assert_eq!(value["nativeMemoryArchive"][0]["text"], "Revised intent");
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn disabled_utf16_notes_are_refused_before_json_projection_and_archives_stay_out_of_inputs() {
    let project=pm_model::json::parse(r#"{"id":"P","memoryEnabled":false,"memory":[{"text":"\udfff"}],"nativeMemoryArchive":[{"text":"\ud800"}],"future":"\ud800","comps":{"child":{"memory":[{"text":"\udfff"}],"nativeMemoryArchive":[{"text":"Retired"}]}}}"#).unwrap();
    let original = project.clone();
    let generated = memory::agent_snapshot_model(&project);
    assert!(generated.get("memory").is_none());
    assert!(generated.get("nativeMemoryArchive").is_none());
    let child = generated.get("comps").unwrap().get("child").unwrap();
    assert!(child.get("memory").is_none());
    assert!(child.get("nativeMemoryArchive").is_none());
    assert_eq!(generated.get("future"), project.get("future"));
    let root = pm_model::Node::from_value(project.clone(), 0);
    let error = match pm_mcp::memory_admission::prepare(&root, &json!({"operation":"list"})) {
        Err(error) => error,
        Ok(_) => panic!("Disabled notes must be refused"),
    };
    assert_eq!(error.message, memory::DISABLED);
    assert_eq!(project, original);
}

#[test]
fn memory_wire_preserves_javascript_slice_surrogate_through_update_list_and_reopen() {
    let root = std::env::temp_dir().join(pm_kernel::new_id("memory-wire"));
    std::fs::create_dir_all(&root).unwrap();
    let profile = root.join("profile");
    let exports = root.join("exports");
    let mut host = Automation::new(profile.clone(), exports.clone()).unwrap();
    let id = host
        .create_project(&json!({"name":"Synthetic","width":320,"height":180,"duration":2,"fps":30}))
        .unwrap()["projectId"]
        .as_str()
        .unwrap()
        .to_owned();
    let shared = Arc::new(Mutex::new(host));
    let mut session = McpSession::new(shared.clone());
    session
        .dispatch(
            "start_session",
            &json!({"prompt":"Synthetic UTF-16 memory"}),
        )
        .unwrap();
    let decode = |wire: Value| {
        // The outer transport remains ordinary Unicode JSON; its text is JSON
        // encoded with JavaScript's full UTF-16 string semantics.
        let wire: Value = serde_json::from_str(&wire.to_string()).unwrap();
        assert_eq!(wire["isError"], false, "{wire}");
        pm_model::json::parse(wire["content"][0]["text"].as_str().unwrap()).unwrap()
    };
    let added = decode(session.call(
        "project_memory",
        json!({"operation":"add","kind":"decision","text":format!("{}😀", "a".repeat(599))}),
    ));
    let entry = added.get("entry").unwrap();
    let expected = pm_model::JsString::from_utf16_units(&[vec![97; 599], vec![0xd83d]].concat());
    assert_eq!(entry.get("text").unwrap().as_js_string(), Some(&expected));
    let note = entry.get("id").unwrap().as_str().unwrap();
    let updated = decode(session.call(
        "project_memory",
        json!({"operation":"update","id":note,"resolved":true}),
    ));
    assert_eq!(updated.get("entry").unwrap().get("text"), entry.get("text"));
    let listed = decode(session.call("project_memory", json!({"operation":"list"})));
    assert_eq!(
        listed.get("memory").unwrap().as_array().unwrap()[0],
        *updated.get("entry").unwrap()
    );
    session
        .dispatch("finish_session", &json!({"commit":true}))
        .unwrap();
    shared.lock().unwrap().save_library(&id).unwrap();
    drop(session);
    drop(shared);
    let mut reopened = Automation::new(profile, exports).unwrap();
    reopened.open_project(&id).unwrap();
    let shared = Arc::new(Mutex::new(reopened));
    let mut session = McpSession::new(shared);
    session
        .dispatch("start_session", &json!({"prompt":"Synthetic reopen"}))
        .unwrap();
    assert_eq!(
        decode(session.call("project_memory", json!({"operation":"list"}))),
        listed
    );
    assert_eq!(
        decode(session.call("project_memory", json!({"operation":"remove","id":note})))
            .get("total"),
        Some(&pm_model::Value::Number(0.0))
    );
    drop(session);
    std::fs::remove_dir_all(root).unwrap();
}
