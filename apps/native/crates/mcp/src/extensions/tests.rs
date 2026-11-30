use super::*;
use std::sync::Mutex as StdMutex;

struct Host {
    roots: Vec<PathBuf>,
    profile: PathBuf,
    builtins: PathBuf,
    reloads: StdMutex<Vec<Vec<String>>>,
}
impl ExtensionHost for Host {
    fn roots(&self) -> Vec<PathBuf> {
        self.roots.clone()
    }
    fn history(&self) -> History {
        History::new(&self.profile)
    }
    fn builtins(&self) -> Option<PathBuf> {
        Some(self.builtins.clone())
    }
    fn manifest(&self, raw: &Value) -> std::result::Result<Value, String> {
        if raw["id"].as_str().is_none_or(|id| !extension_id(id)) {
            return Err("invalid \"id\" (a-z, 0-9, -; 2–64 chars)".into());
        }
        Ok(raw.clone())
    }
    fn check(&self, dir: &Path, manifest: &Value) -> std::result::Result<(), String> {
        let entry = manifest["entry"].as_str().unwrap_or("index.ts");
        let source = fs::read_to_string(dir.join(entry)).map_err(|_| format!("missing {entry}"))?;
        if source.contains("syntax error") {
            return Err("Unexpected token".into());
        }
        Ok(())
    }
    fn reload(&self, ids: &[String]) {
        self.reloads.lock().unwrap().push(ids.to_vec());
    }
    fn api_pack(&self) -> Vec<(String, String)> {
        vec![]
    }
}
struct Dir(PathBuf);
impl Dir {
    fn path(&self) -> &Path {
        &self.0
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
struct Fixture {
    dir: Dir,
    host: Host,
}
impl Fixture {
    fn new() -> Self {
        let dir = Dir(std::env::temp_dir().join(pm_kernel::new_id("pm-mcp-extensions")));
        let root = dir.path();
        let host = Host {
            roots: vec![root.join("shipped-app"), root.join("live")],
            profile: root.join("profile"),
            builtins: root.join("builtins"),
            reloads: StdMutex::default(),
        };
        Self { dir, host }
    }
    fn stage(&self, run: &str) -> Stage {
        prepare(
            &self.host,
            &self.dir.path().join("stage"),
            "project-a",
            run,
            "Claude",
        )
        .unwrap()
    }
    fn live(&self) -> PathBuf {
        self.host.roots[1].clone()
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
fn person() -> Author {
    Author::person(None)
}
fn change(id: &str, action: &str) -> Value {
    json!({"id":id,"action":action,"summary":"synthetic"})
}

#[test]
fn publication_promotes_exactly_the_declared_changes_and_undo_restores_them() {
    let f = Fixture::new();
    extension(&f.live(), "kept", "export const v = 1;");
    let stage = f.stage("run-1");
    assert_eq!(stage.baseline.keys().collect::<Vec<_>>(), ["kept"]);
    extension(&stage.staging, "panel-a", "export function view() {}");
    fs::write(stage.staging.join("kept/index.tsx"), "export const v = 2;").unwrap();

    let error = publish(&f.host, &stage, &[change("panel-a", "created")]).unwrap_err();
    assert!(error.message.starts_with("The agent change report did not match its staged files. Nothing was applied. Actual staged extension changes: [{\"id\":\"kept\",\"action\":\"updated\"},{\"id\":\"panel-a\",\"action\":\"created\"}]"), "{}", error.message);
    assert!(
        error.message.contains("publish_extensions"),
        "{}",
        error.message
    );
    let error = publish(
        &f.host,
        &stage,
        &[change("panel-a", "updated"), change("kept", "updated")],
    )
    .unwrap_err();
    assert!(
        error
            .message
            .starts_with("The agent reported panel-a as updated, but it was created."),
        "{}",
        error.message
    );
    assert!(!f.live().join("panel-a").exists());

    let record = publish(
        &f.host,
        &stage,
        &[change("panel-a", "created"), change("kept", "updated")],
    )
    .unwrap()
    .unwrap();
    assert_eq!(record["id"], "run-1");
    assert_eq!(
        fs::read_to_string(f.live().join("kept/index.tsx")).unwrap(),
        "export const v = 2;"
    );
    assert!(f.live().join("panel-a/index.tsx").exists());
    assert_eq!(
        *f.host.reloads.lock().unwrap(),
        [vec!["kept".to_owned(), "panel-a".to_owned()]]
    );
    // Each extension's history holds the agent's version on top of the
    // person's, so it answers "what did the agent change?".
    let history = f.host.history();
    let kept = history.log("local~kept", 10).unwrap();
    assert_eq!(kept.len(), 2);
    assert_eq!(kept[0].author, "Claude via Powermove");
    assert_eq!(kept[0].trailer("Change-Set"), Some("run-1"));
    assert_eq!(kept[0].trailer("Action"), Some("updated"));
    assert_eq!(kept[1].author, "You");
    let added = history.head("local~panel-a").unwrap().unwrap();
    assert_eq!(added.author, "Claude via Powermove");
    assert_eq!(added.trailer("Folder"), Some("new"));

    // A second run publishes on top; only the newest can be undone first.
    let next = f.stage("run-2");
    fs::remove_dir_all(next.staging.join("panel-a")).unwrap();
    publish(&f.host, &next, &[change("panel-a", "removed")]).unwrap();
    assert!(!f.live().join("panel-a").exists());
    let error = restore(&f.host, "run-1", &person()).unwrap_err();
    assert_eq!(
        error.message,
        "Newer extension changes exist. Restore newer change sets first."
    );
    restore(&f.host, "run-2", &person()).unwrap();
    assert!(f.live().join("panel-a/index.tsx").exists());
    restore(&f.host, "run-1", &person()).unwrap();
    assert!(!f.live().join("panel-a").exists());
    assert_eq!(
        fs::read_to_string(f.live().join("kept/index.tsx")).unwrap(),
        "export const v = 1;"
    );
    assert_eq!(
        restore(&f.host, "run-1", &person()).unwrap_err().message,
        "This extension change was already undone."
    );
    let kept = history.log("local~kept", 10).unwrap();
    assert_eq!(kept[0].author, "You");
    assert_eq!(kept[0].trailer("Restores"), Some("run-1"));
    assert_eq!(kept[0].tree, kept[2].tree);
    // Undo never deletes: the removed folders wait in the archive.
    assert!(f.live().join(".archive").is_dir());
}

#[test]
fn validation_failures_and_conflicts_publish_nothing() {
    let f = Fixture::new();
    extension(&f.live(), "kept", "export const v = 1;");
    let stage = f.stage("run-1");
    extension(&stage.staging, "broken", "syntax error");
    let error = publish(&f.host, &stage, &[change("broken", "created")]).unwrap_err();
    assert_eq!(
        error.message,
        "broken failed compilation: Unexpected token. Repair its staged source. Nothing was published."
    );
    fs::write(stage.staging.join("broken/manifest.json"), "{").unwrap();
    let error = publish(&f.host, &stage, &[change("broken", "created")]).unwrap_err();
    assert_eq!(
        error.message,
        "broken: provide a valid manifest.json in the current staging directory. Nothing was published."
    );
    fs::remove_dir_all(stage.staging.join("broken")).unwrap();

    let key = format!("sk-{}", "Q7w".repeat(8));
    extension(&stage.staging, "leaky", &format!("const k = \"{key}\";"));
    let error = publish(&f.host, &stage, &[change("leaky", "created")]).unwrap_err();
    assert_eq!(
        error.message,
        "leaky/index.tsx:1 looks like an OpenAI API key. Declare it in manifest vars and read api.vars. Nothing was published."
    );
    fs::remove_dir_all(stage.staging.join("leaky")).unwrap();

    fs::write(stage.staging.join("kept/index.tsx"), "export const v = 2;").unwrap();
    fs::write(f.live().join("kept/index.tsx"), "export const v = 3;").unwrap();
    let error = publish(&f.host, &stage, &[change("kept", "updated")]).unwrap_err();
    assert!(
        error
            .message
            .starts_with("Newer changes exist in these extensions: kept."),
        "{}",
        error.message
    );
    assert_eq!(
        fs::read_to_string(f.live().join("kept/index.tsx")).unwrap(),
        "export const v = 3;"
    );
    assert!(f.host.reloads.lock().unwrap().is_empty());
    // Snapshots are app-owned scratch and never outlive a call.
    let scratch = f.host.history().root().join(".publishing");
    assert!(fs::read_dir(scratch).unwrap().next().is_none());
}

#[test]
fn an_update_shadows_the_shipped_app_folder_and_undo_brings_it_back() {
    let f = Fixture::new();
    extension(&f.host.roots[0], "old-tool", "export const v = 'electron';");
    let stage = f.stage("run-1");
    fs::write(
        stage.staging.join("old-tool/index.tsx"),
        "export const v = 'native';",
    )
    .unwrap();
    publish(&f.host, &stage, &[change("old-tool", "updated")]).unwrap();
    assert_eq!(
        fs::read_to_string(f.live().join("old-tool/index.tsx")).unwrap(),
        "export const v = 'native';"
    );
    restore(&f.host, "run-1", &person()).unwrap();
    assert!(!f.live().join("old-tool").exists());
    assert!(f.host.roots[0].join("old-tool").exists());
    let stage = f.stage("run-2");
    fs::remove_dir_all(stage.staging.join("old-tool")).unwrap();
    let error = publish(&f.host, &stage, &[change("old-tool", "removed")]).unwrap_err();
    assert!(
        error.message.contains("cannot be removed here"),
        "{}",
        error.message
    );
}

#[test]
fn an_interrupted_promotion_rolls_back_before_the_next_stage() {
    let f = Fixture::new();
    let kept = f.live().join("kept");
    extension(&f.live(), "kept", "export const v = 1;");
    fs::create_dir_all(kept.join("node_modules/dep")).unwrap();
    fs::write(kept.join("node_modules/dep/index.js"), "dep").unwrap();
    let history = f.host.history();
    history
        .record("local~kept", &kept, &person(), "Started")
        .unwrap();
    let before = history.head("local~kept").unwrap().unwrap().id;
    // The app quit after `kept` took its new files and `added` appeared, and
    // after kept's new version was recorded, but before the journal went.
    extension(&f.live(), "kept", "export const v = 2;");
    fs::write(kept.join("extra.ts"), "new").unwrap();
    let next = history
        .record("local~kept", &kept, &Author::agent("Claude"), "x")
        .unwrap()
        .unwrap();
    let next_tree = history.head("local~kept").unwrap().unwrap().tree;
    assert_ne!(next, before);
    extension(&f.live(), "added", "export const v = 1;");
    let added = history
        .store(
            "local~added",
            &f.live().join("added"),
            &pm_ext_history::read_folder(&f.live().join("added")).unwrap(),
        )
        .unwrap();
    fs::write(
        history.root().join(JOURNAL),
        json!([
            {"id":"kept","key":"local~kept","before":before.to_string(),"next":next_tree.to_string(),"existing":true},
            {"id":"added","key":"local~added","before":null,"next":added.to_string(),"existing":false}
        ])
        .to_string(),
    )
    .unwrap();
    let stage = f.stage("run-1");
    assert_eq!(
        fs::read_to_string(kept.join("index.tsx")).unwrap(),
        "export const v = 1;"
    );
    assert!(!kept.join("extra.ts").exists());
    assert_eq!(
        fs::read_to_string(kept.join("node_modules/dep/index.js")).unwrap(),
        "dep"
    );
    assert!(!f.live().join("added").exists());
    assert!(!history.root().join(JOURNAL).exists());
    assert_eq!(history.head("local~kept").unwrap().unwrap().id, before);
    assert_eq!(stage.baseline.keys().collect::<Vec<_>>(), ["kept"]);
    // The stage never copies installed packages or a developer's repository.
    assert!(!stage.staging.join("kept/node_modules").exists());
}

#[test]
fn forks_copy_a_pristine_base_and_rebases_merge_upstream_changes() {
    let f = Fixture::new();
    let builtin = f.host.builtins.join("timeline");
    fs::create_dir_all(builtin.join("src")).unwrap();
    let manifest = |version: &str| {
        json!({"id":"timeline","name":"Timeline","version":version,"apiVersion":4,"entry":"index.tsx","author":"powermove"}).to_string()
    };
    fs::write(builtin.join("manifest.json"), manifest("1.0.0")).unwrap();
    fs::write(builtin.join("index.tsx"), "a\nb\nc\nd\ne\n").unwrap();
    fs::write(builtin.join("src/rows.tsx"), "row\n").unwrap();
    let stage = f.stage("run-1");
    let forked = fork(&f.host, "timeline", None, &stage.staging).unwrap();
    let reminder = forked["reminder"].as_str().unwrap();
    assert!(!reminder.contains("extensions array"), "{reminder}");
    assert!(reminder.contains("publish_extensions"), "{reminder}");
    assert_eq!(forked["forkId"], "timeline-fork");
    assert_eq!(forked["forkedFrom"], "timeline@1.0.0");
    let dir = stage.staging.join("timeline-fork");
    let written: Value =
        serde_json::from_slice(&fs::read(dir.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(written["replaces"], json!(["timeline"]));
    assert_eq!(written["author"], "powermove");
    assert_eq!(
        fs::read(dir.join(".forked-from/manifest.json")).unwrap(),
        manifest("1.0.0").into_bytes()
    );
    assert!(fork(&f.host, "timeline", None, &stage.staging).is_err());
    fs::write(dir.join("index.tsx"), "a\nB\nc\nd\ne\n").unwrap();
    publish(&f.host, &stage, &[change("timeline-fork", "created")]).unwrap();
    // Powermove's starting point, then exactly the agent's edit on top.
    let history = f.host.history();
    let log = history.log("local~timeline-fork", 10).unwrap();
    assert_eq!(log.len(), 2);
    assert_eq!(log[1].author, "Powermove");
    assert_eq!(log[1].message, "Started from the built-in timeline@1.0.0");
    assert_eq!(log[0].author, "Claude via Powermove");
    let start = history.files("local~timeline-fork", log[1].tree).unwrap();
    let now = history.files("local~timeline-fork", log[0].tree).unwrap();
    let changed: Vec<_> = now
        .keys()
        .filter(|k| start.get(*k) != now.get(*k))
        .collect();
    assert_eq!(changed, ["index.tsx"]);
    assert_eq!(
        newest_change_set(&f.host).unwrap().as_deref(),
        Some("run-1")
    );

    // The app ships timeline 1.1.0: one clean upstream edit, one conflicting file.
    fs::write(builtin.join("manifest.json"), manifest("1.1.0")).unwrap();
    fs::write(builtin.join("index.tsx"), "a\nb\nc\nD\ne\n").unwrap();
    let stage = f.stage("run-2");
    let rebased = rebase(&f.host, "timeline-fork", &stage.staging).unwrap();
    assert_eq!(rebased["conflicts"], json!([]));
    assert_eq!(
        rebased["mergedFiles"],
        json!(["index.tsx", "manifest.json"])
    );
    assert_eq!(rebased["base"], "1.0.0");
    assert_eq!(rebased["current"], "1.1.0");
    assert_eq!(
        fs::read_to_string(dir.join("index.tsx")).unwrap(),
        "a\nB\nc\nD\ne\n"
    );
    let merged: Value =
        serde_json::from_slice(&fs::read(dir.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(merged["forkedFrom"], "timeline@1.1.0");
    assert_eq!(merged["id"], "timeline-fork");
    assert_eq!(
        fs::read_to_string(dir.join(".forked-from/index.tsx")).unwrap(),
        "a\nb\nc\nD\ne\n"
    );
    assert_eq!(
        fs::read_to_string(stage.staging.join(".rebase/timeline-fork/base/index.tsx")).unwrap(),
        "a\nb\nc\nd\ne\n"
    );
    // The live fork is untouched until the agent publishes the rebase.
    assert_eq!(
        fs::read_to_string(f.live().join("timeline-fork/index.tsx")).unwrap(),
        "a\nB\nc\nd\ne\n"
    );

    fs::write(builtin.join("index.tsx"), "a\nX\nc\nd\ne\n").unwrap();
    let stage = f.stage("run-3");
    let rebased = rebase(&f.host, "timeline-fork", &stage.staging).unwrap();
    assert_eq!(rebased["conflicts"], json!(["index.tsx"]));
    assert_eq!(
        fs::read_to_string(stage.staging.join("timeline-fork/index.tsx")).unwrap(),
        "a\nB\nc\nd\ne\n"
    );
    assert_eq!(
        rebase(&f.host, "timeline", &stage.staging)
            .unwrap_err()
            .message,
        "Only user extensions can be rebased: timeline"
    );
}

#[test]
fn internal_editor_can_fork_and_publish_builtin_properties() {
    let f = Fixture::new();
    extension(
        &f.host.builtins,
        "panel-properties",
        "export function view() {}",
    );
    let live = f.live();
    let mut host =
        crate::Automation::new(f.dir.path().join("profile"), f.dir.path().join("exports")).unwrap();
    host.create_project(&json!({"name":"Synthetic"})).unwrap();
    host.extensions = Some(std::sync::Arc::new(f.host));
    host.agent_grants = Some(std::sync::Arc::new(|token| {
        (token == "editor-token").then(|| ("run-editor".into(), "editor".into()))
    }));
    let mut session = crate::McpSession::new(std::sync::Arc::new(StdMutex::new(host)));
    session.set_agent_run("editor-token");
    session
        .dispatch("start_session", &json!({"prompt":"Build"}))
        .unwrap();
    let fork = session
        .dispatch("fork_builtin_extension", &json!({"id":"panel-properties"}))
        .unwrap();
    assert_eq!(fork["forkId"], "panel-properties-fork");
    session
        .dispatch(
            "publish_extensions",
            &json!({"extensions":[change("panel-properties-fork", "created")]}),
        )
        .unwrap();
    assert!(live.join("panel-properties-fork/manifest.json").is_file());
}

#[test]
fn project_bundles_carry_no_history_or_installed_packages() {
    let f = Fixture::new();
    extension(&f.live(), "kept", "export const v = 1;");
    let kept = f.live().join("kept");
    fs::create_dir_all(kept.join(".git/refs")).unwrap();
    fs::write(kept.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    fs::create_dir_all(kept.join("node_modules/dep")).unwrap();
    fs::write(kept.join("node_modules/dep/index.js"), "x").unwrap();
    let history = f.host.history();
    history
        .record("local~kept", &kept, &person(), "Started")
        .unwrap();
    assert!(!history.root().starts_with(&kept));
    let files = project_tree(&kept).unwrap();
    assert_eq!(
        files.keys().collect::<Vec<_>>(),
        ["index.tsx", "manifest.json"]
    );
}

// ---- review w165 ----

#[test]
fn undoing_a_removal_brings_back_the_original_folder() {
    let f = Fixture::new();
    extension(&f.live(), "gone", "export const v = 1;");
    let gone = f.live().join("gone");
    fs::create_dir_all(gone.join(".git")).unwrap();
    fs::write(gone.join(".git/config"), "[remote \"origin\"]\n").unwrap();
    fs::create_dir_all(gone.join("node_modules/dep")).unwrap();
    fs::write(gone.join("node_modules/dep/index.js"), "dep").unwrap();
    let stage = f.stage("run-1");
    fs::remove_dir_all(stage.staging.join("gone")).unwrap();
    publish(&f.host, &stage, &[change("gone", "removed")]).unwrap();
    assert!(!gone.exists());
    restore(&f.host, "run-1", &person()).unwrap();
    assert_eq!(
        fs::read_to_string(gone.join(".git/config")).unwrap(),
        "[remote \"origin\"]\n"
    );
    assert_eq!(
        fs::read_to_string(gone.join("node_modules/dep/index.js")).unwrap(),
        "dep"
    );
    assert_eq!(
        fs::read_to_string(gone.join("index.tsx")).unwrap(),
        "export const v = 1;"
    );
}

#[test]
fn recovery_waits_for_a_publication_held_by_another_process() {
    use std::os::fd::AsRawFd;
    let f = Fixture::new();
    extension(&f.live(), "kept", "export const v = 1;");
    let root = f.host.profile.join("extension-history");
    fs::create_dir_all(&root).unwrap();
    // Another process (a headless host) holds the profile lock mid-publication.
    let held = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(root.join(".lock"))
        .unwrap();
    assert_eq!(unsafe { libc::flock(held.as_raw_fd(), libc::LOCK_EX) }, 0);
    fs::write(
        root.join(JOURNAL),
        json!([{"id":"kept","key":"local~kept","before":null,"next":null,"existing":true}])
            .to_string(),
    )
    .unwrap();
    let staging = f.dir.path().join("stage");
    let host = Host {
        roots: f.host.roots.clone(),
        profile: f.host.profile.clone(),
        builtins: f.host.builtins.clone(),
        reloads: StdMutex::default(),
    };
    let waiting = std::thread::spawn(move || {
        prepare(&host, &staging, "project-a", "run-2", "Claude").is_ok()
    });
    std::thread::sleep(std::time::Duration::from_millis(400));
    assert!(
        root.join(JOURNAL).exists(),
        "recovery ran under another holder"
    );
    assert!(!waiting.is_finished());
    // The holder finishes its publication and lets go.
    fs::remove_file(root.join(JOURNAL)).unwrap();
    drop(held);
    assert!(waiting.join().unwrap());
    assert!(f.live().join("kept/index.tsx").exists());
}

fn builtin_timeline(f: &Fixture) {
    let builtin = f.host.builtins.join("timeline");
    fs::create_dir_all(&builtin).unwrap();
    fs::write(
        builtin.join("manifest.json"),
        json!({"id":"timeline","name":"Timeline","version":"1.0.0","apiVersion":4,"entry":"index.tsx","author":"powermove"}).to_string(),
    )
    .unwrap();
    fs::write(builtin.join("index.tsx"), "a\n").unwrap();
}

#[test]
fn an_unchanged_fork_is_still_part_of_its_change_set() {
    let f = Fixture::new();
    builtin_timeline(&f);
    let stage = f.stage("run-1");
    fork(&f.host, "timeline", None, &stage.staging).unwrap();
    publish(&f.host, &stage, &[change("timeline-fork", "created")]).unwrap();
    assert!(f.live().join("timeline-fork").is_dir());
    let undone = restore(&f.host, "run-1", &person()).unwrap();
    assert_eq!(undone["changes"][0]["id"], "timeline-fork");
    assert!(!f.live().join("timeline-fork").exists());
}

#[test]
fn undo_of_several_extensions_is_all_or_nothing() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new();
    extension(&f.live(), "aaa", "export const v = 1;");
    extension(&f.live(), "bbb", "export const v = 1;");
    let stage = f.stage("run-1");
    fs::write(stage.staging.join("aaa/index.tsx"), "export const v = 2;").unwrap();
    fs::write(stage.staging.join("bbb/index.tsx"), "export const v = 2;").unwrap();
    publish(
        &f.host,
        &stage,
        &[change("aaa", "updated"), change("bbb", "updated")],
    )
    .unwrap();
    // bbb's folder can't be written, so its undo fails partway.
    let bbb = f.live().join("bbb");
    fs::set_permissions(&bbb, fs::Permissions::from_mode(0o555)).unwrap();
    let result = restore(&f.host, "run-1", &person());
    fs::set_permissions(&bbb, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(result.is_err());
    assert_eq!(
        fs::read_to_string(f.live().join("aaa/index.tsx")).unwrap(),
        "export const v = 2;"
    );
    // Once it can, the same Undo finishes for both.
    restore(&f.host, "run-1", &person()).unwrap();
    for id in ["aaa", "bbb"] {
        assert_eq!(
            fs::read_to_string(f.live().join(id).join("index.tsx")).unwrap(),
            "export const v = 1;"
        );
    }
}

#[test]
fn a_quit_after_archiving_a_removed_folder_puts_the_original_back() {
    let f = Fixture::new();
    extension(&f.live(), "gone", "export const v = 1;");
    let gone = f.live().join("gone");
    fs::create_dir_all(gone.join(".git")).unwrap();
    fs::write(gone.join(".git/config"), "mine").unwrap();
    let history = f.host.history();
    history
        .record("local~gone", &gone, &person(), "Started")
        .unwrap();
    let before = history.head("local~gone").unwrap().unwrap().id;
    // The journal named the archive place, then the folder moved, then the app quit.
    fs::create_dir_all(f.live().join(".archive")).unwrap();
    fs::rename(&gone, f.live().join(".archive/gone-1")).unwrap();
    fs::write(
        history.root().join(JOURNAL),
        json!([{"id":"gone","key":"local~gone","before":before.to_string(),"next":null,
            "existing":true,"archive":".archive/gone-1","message":"x"}])
        .to_string(),
    )
    .unwrap();
    f.stage("run-2");
    assert_eq!(
        fs::read_to_string(gone.join(".git/config")).unwrap(),
        "mine"
    );
    assert!(!f.live().join(".archive/gone-1").exists());
}
