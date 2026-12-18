use pm_mcp::{Automation, memory};
use serde_json::{Value, json};

fn entry(id: &str, kind: &str, updated: u32) -> Value {
    json!({"id":id,"kind":kind,"text":format!("Synthetic {kind}"),"author":"agent","createdAt":0,"updatedAt":updated})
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
fn legacy_note_redaction_is_recursive_preserves_other_fields_and_never_mutates_source() {
    let project = json!({"memoryEnabled":true,"memory":[{"text":"Private"}],"nativeMemoryArchive":[{"text":"Retired"}],"other":{"keep":true},"comps":{"child":{"memory":[{"text":"Child private"}],"other":7}}});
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
    assert_eq!(project, original);
}
