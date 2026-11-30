//! History observes agent publication, Undo and fork start; it never writes
//! in an extension folder.
use super::*;
use pm_ext_history::Author;

struct Host {
    root: PathBuf,
}
impl ExtensionHost for Host {
    fn roots(&self) -> Vec<PathBuf> {
        vec![self.root.join("extensions")]
    }
    fn history(&self) -> PathBuf {
        self.root.join("agent-change-history")
    }
    fn builtins(&self) -> Option<PathBuf> {
        Some(self.root.join("builtins"))
    }
    fn manifest(&self, raw: &Value) -> std::result::Result<Value, String> {
        Ok(raw.clone())
    }
    fn check(&self, _: &Path, _: &Value) -> std::result::Result<(), String> {
        Ok(())
    }
    fn reload(&self, _: &[String]) {}
    fn api_pack(&self) -> Vec<(String, String)> {
        vec![]
    }
    fn recorder(&self) -> Option<pm_ext_history::History> {
        Some(pm_ext_history::History::new(&self.root))
    }
}
fn extension(dir: &Path, id: &str, body: &str) {
    fs::create_dir_all(dir.join(id)).unwrap();
    fs::write(
        dir.join(id).join("manifest.json"),
        json!({"id":id,"name":id,"version":"1.0.0","apiVersion":4,"entry":"index.tsx"}).to_string(),
    )
    .unwrap();
    fs::write(dir.join(id).join("index.tsx"), body).unwrap();
}

#[test]
fn an_agent_publication_and_its_undo_are_recorded_as_who_made_them() {
    let dir = tempfile::tempdir().unwrap();
    let host = Host {
        root: dir.path().to_owned(),
    };
    let live = dir.path().join("extensions");
    extension(&live, "kept", "v1");
    let stage = prepare(&host, &dir.path().join("stage"), "p", "run-1").unwrap();
    // A hand edit the keeper hasn't recorded yet.
    fs::write(live.join("kept/index.tsx"), "v1 by hand").unwrap();
    let stage = Stage {
        baseline: hashes(std::slice::from_ref(&live)).unwrap(),
        ..stage
    };
    fs::write(stage.staging.join("kept/index.tsx"), "v2").unwrap();
    let declared = [json!({"id":"kept","action":"updated","summary":"Faster rows"})];
    record_publication(&host, &declared, None, "Claude");
    let record = publish(&host, &stage, &declared).unwrap().unwrap();
    record_publication(&host, &declared, record["id"].as_str(), "Claude");
    let history = host.recorder().unwrap();
    let log = history.log("local~kept", 10).unwrap();
    let who: Vec<_> = log.iter().map(|v| v.author.as_str()).collect();
    assert_eq!(who, ["Claude via Powermove", "You"]);
    assert_eq!(log[0].trailer("Change-Set"), Some("run-1"));
    assert!(log[0].message.starts_with("Faster rows"));
    let undone = restore(&host, "p", "run-1").unwrap();
    record_restore(&host, &undone, &Author::person(None));
    let log = history.log("local~kept", 10).unwrap();
    assert_eq!(log[0].trailer("Restores"), Some("run-1"));
    assert_eq!(log[0].tree, log[2].tree);
}

#[test]
fn a_fork_starts_as_powermoves_version_and_a_removal_is_recorded() {
    let dir = tempfile::tempdir().unwrap();
    let host = Host {
        root: dir.path().to_owned(),
    };
    let builtin = dir.path().join("builtins/timeline");
    fs::create_dir_all(&builtin).unwrap();
    fs::write(
        builtin.join("manifest.json"),
        json!({"id":"timeline","name":"Timeline","version":"1.0.0","apiVersion":4,"entry":"index.tsx"}).to_string(),
    )
    .unwrap();
    fs::write(builtin.join("index.tsx"), "a\n").unwrap();
    let stage = prepare(&host, &dir.path().join("stage"), "p", "run-1").unwrap();
    fork(&host, "timeline", None, &stage.staging).unwrap();
    fs::write(stage.staging.join("timeline-fork/index.tsx"), "b\n").unwrap();
    let declared = [json!({"id":"timeline-fork","action":"created","summary":"Bold"})];
    record_publication(&host, &declared, None, "Codex");
    let record = publish(&host, &stage, &declared).unwrap().unwrap();
    record_publication(&host, &declared, record["id"].as_str(), "Codex");
    let history = host.recorder().unwrap();
    let log = history.log("local~timeline-fork", 10).unwrap();
    let who: Vec<_> = log.iter().map(|v| v.author.as_str()).collect();
    assert_eq!(who, ["Codex via Powermove", "Powermove"]);
    assert_eq!(log[1].message, "Started from the built-in timeline@1.0.0");
    let (start, now) = (
        history.files("local~timeline-fork", log[1].tree).unwrap(),
        history.files("local~timeline-fork", log[0].tree).unwrap(),
    );
    let changed: Vec<_> = now
        .keys()
        .filter(|k| start.get(*k) != now.get(*k))
        .collect();
    assert_eq!(changed, ["index.tsx"]);
    // Removed by the agent: recorded as gone.
    let stage = prepare(&host, &dir.path().join("stage"), "p", "run-2").unwrap();
    fs::remove_dir_all(stage.staging.join("timeline-fork")).unwrap();
    let declared = [json!({"id":"timeline-fork","action":"removed","summary":"Drop it"})];
    let record = publish(&host, &stage, &declared).unwrap().unwrap();
    record_publication(&host, &declared, record["id"].as_str(), "Codex");
    let head = history.head("local~timeline-fork").unwrap().unwrap();
    assert!(
        history
            .files("local~timeline-fork", head.tree)
            .unwrap()
            .is_empty()
    );
    assert_eq!(head.trailer("Action"), Some("removed"));
}
