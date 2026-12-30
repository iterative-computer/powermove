//! Agent publishing (`pm_mcp::extensions`) through the app's writer of
//! extension folders.
use crate::ext_write::{self, KILLED, crash};
use pm_ext_history::{History, Lock};
use pm_mcp::extensions::*;
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    sync::Mutex as StdMutex,
};

const RECORD: &str = "change-set.json";

pub(crate) struct Host {
    profile: PathBuf,
    roots: Vec<PathBuf>,
    history: PathBuf,
    builtins: PathBuf,
    reloads: StdMutex<Vec<Vec<String>>>,
}
impl Host {
    pub(crate) fn new(root: &Path) -> Self {
        Self {
            profile: root.to_owned(),
            roots: vec![root.join("shipped-app"), root.join("extensions")],
            history: root.join("history"),
            builtins: root.join("builtins"),
            reloads: StdMutex::default(),
        }
    }
}
impl ExtensionHost for Host {
    fn roots(&self) -> Vec<PathBuf> {
        self.roots.clone()
    }
    fn project_roots(&self, project: &str) -> Vec<PathBuf> {
        pm_ext_history::registry::project_roots(&self.profile, project)
    }
    fn confined(&self, project: &str, id: &str) -> bool {
        pm_ext_history::registry::confined(&self.profile, project, id)
    }
    fn history(&self) -> PathBuf {
        self.history.clone()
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
    fn check(&self, draft: &pm_ext_history::origin::Origin, manifest: &Value) -> std::result::Result<(), String> {
        let dir = draft.files();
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
    fn versions(&self) -> History {
        History::new(&self.profile)
    }
    fn hold(&self) -> pm_mcp::Result<Lock> {
        ext_write::hold(&self.versions()).map_err(|e| pm_mcp::Error::invalid(e.0))
    }
    fn replace(&self, held: &Lock, change: Change<'_>) -> pm_mcp::Result<()> {
        ext_write::publish(&self.versions(), held, &self.roots[1], change)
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
        let host = Host::new(dir.path());
        Self { dir, host }
    }
    fn stage(&self, run: &str) -> Stage {
        prepare(&self.host, &self.dir.path().join("stage"), "project-a", run).unwrap()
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

    let error = publish(&f.host, &stage, &[change("panel-a", "created")], "Claude").unwrap_err();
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
        "Claude",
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
        "Claude",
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
    assert_eq!(change_sets(&stage.history)[0]["id"], "run-1");

    // A second run publishes on top; only the newest can be undone first.
    let next = f.stage("run-2");
    fs::remove_dir_all(next.staging.join("panel-a")).unwrap();
    publish(&f.host, &next, &[change("panel-a", "removed")], "Claude").unwrap();
    assert!(!f.live().join("panel-a").exists());
    let error = restore(&f.host, "project-a", "run-1", None).unwrap_err();
    assert_eq!(
        error.message,
        "Newer extension changes exist. Restore newer change sets first."
    );
    restore(&f.host, "project-a", "run-2", None).unwrap();
    assert!(f.live().join("panel-a/index.tsx").exists());
    restore(&f.host, "project-a", "run-1", None).unwrap();
    assert!(!f.live().join("panel-a").exists());
    assert_eq!(
        fs::read_to_string(f.live().join("kept/index.tsx")).unwrap(),
        "export const v = 1;"
    );
    assert!(restore(&f.host, "project-a", "run-1", None).is_err());
    assert!(change_sets(&stage.history).is_empty());
}

#[test]
fn validation_failures_and_conflicts_publish_nothing() {
    let f = Fixture::new();
    extension(&f.live(), "kept", "export const v = 1;");
    let stage = f.stage("run-1");
    extension(&stage.staging, "broken", "syntax error");
    let error = publish(&f.host, &stage, &[change("broken", "created")], "Claude").unwrap_err();
    assert_eq!(
        error.message,
        "broken failed compilation: Unexpected token. Repair its staged source. Nothing was published."
    );
    fs::write(stage.staging.join("broken/manifest.json"), "{").unwrap();
    let error = publish(&f.host, &stage, &[change("broken", "created")], "Claude").unwrap_err();
    assert_eq!(
        error.message,
        "broken: provide a valid manifest.json in the current staging directory. Nothing was published."
    );
    fs::remove_dir_all(stage.staging.join("broken")).unwrap();

    let key = format!("sk-{}", "Q7w".repeat(8));
    extension(&stage.staging, "leaky", &format!("const k = \"{key}\";"));
    let error = publish(&f.host, &stage, &[change("leaky", "created")], "Claude").unwrap_err();
    assert_eq!(
        error.message,
        "leaky/index.tsx:1 looks like an OpenAI API key. Declare it in manifest vars and read api.vars. Nothing was published."
    );
    fs::remove_dir_all(stage.staging.join("leaky")).unwrap();

    fs::write(stage.staging.join("kept/index.tsx"), "export const v = 2;").unwrap();
    fs::write(f.live().join("kept/index.tsx"), "export const v = 3;").unwrap();
    let error = publish(&f.host, &stage, &[change("kept", "updated")], "Claude").unwrap_err();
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
    assert!(fs::read_dir(&stage.history).unwrap().next().is_none());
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
    publish(&f.host, &stage, &[change("old-tool", "updated")], "Claude").unwrap();
    assert_eq!(
        fs::read_to_string(f.live().join("old-tool/index.tsx")).unwrap(),
        "export const v = 'native';"
    );
    restore(&f.host, "project-a", "run-1", None).unwrap();
    assert!(!f.live().join("old-tool").exists());
    assert!(f.host.roots[0].join("old-tool").exists());
    let stage = f.stage("run-2");
    fs::remove_dir_all(stage.staging.join("old-tool")).unwrap();
    let error = publish(&f.host, &stage, &[change("old-tool", "removed")], "Claude").unwrap_err();
    assert!(
        error.message.contains("cannot be removed here"),
        "{}",
        error.message
    );
}

#[test]
fn an_interrupted_promotion_rolls_back_before_the_next_stage() {
    let f = Fixture::new();
    extension(&f.live(), "kept", "export const v = 1;");
    let pending = f.host.history.join("project-a/.pending-run-9-x");
    fs::create_dir_all(pending.join("before")).unwrap();
    fs::create_dir_all(pending.join("next")).unwrap();
    // The crash happened after `kept` moved to `before` and the new copy moved in.
    fs::rename(f.live().join("kept"), pending.join("before/kept")).unwrap();
    extension(&f.live(), "kept", "export const v = 2;");
    extension(&f.live(), "added", "export const v = 1;");
    fs::write(
        pending.join(RECORD),
        json!({"changes":[change("kept","updated"),change("added","created")]}).to_string(),
    )
    .unwrap();
    let stage = f.stage("run-1");
    assert_eq!(
        fs::read_to_string(f.live().join("kept/index.tsx")).unwrap(),
        "export const v = 1;"
    );
    assert!(!f.live().join("added").exists());
    assert!(!pending.exists());
    assert_eq!(stage.baseline.keys().collect::<Vec<_>>(), ["kept"]);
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
    assert_eq!(written["author"], "user");
    assert_eq!(
        fs::read(dir.join(".forked-from/manifest.json")).unwrap(),
        manifest("1.0.0").into_bytes()
    );
    assert!(fork(&f.host, "timeline", None, &stage.staging).is_err());
    fs::write(dir.join("index.tsx"), "a\nB\nc\nd\ne\n").unwrap();
    publish(
        &f.host,
        &stage,
        &[change("timeline-fork", "created")],
        "Claude",
    )
    .unwrap();

    // The app ships timeline 1.1.0: one clean upstream edit, one conflicting file.
    fs::write(builtin.join("manifest.json"), manifest("1.1.0")).unwrap();
    fs::write(builtin.join("index.tsx"), "a\nb\nc\nD\ne\n").unwrap();
    let stage = f.stage("run-2");
    let rebased = rebase(&f.host, "timeline-fork", &stage).unwrap();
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
    let rebased = rebase(&f.host, "timeline-fork", &stage).unwrap();
    assert_eq!(rebased["conflicts"], json!(["index.tsx"]));
    assert_eq!(
        fs::read_to_string(stage.staging.join("timeline-fork/index.tsx")).unwrap(),
        "a\nB\nc\nd\ne\n"
    );
    assert_eq!(
        rebase(&f.host, "timeline", &stage)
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
        pm_mcp::Automation::new(f.dir.path().join("profile"), f.dir.path().join("exports"))
            .unwrap();
    host.create_project(&json!({"name":"Synthetic"})).unwrap();
    host.extensions = Some(std::sync::Arc::new(f.host));
    host.agent_grants = Some(std::sync::Arc::new(|token| {
        (token == "editor-token").then(|| ("run-editor".into(), "editor".into()))
    }));
    let mut session = pm_mcp::McpSession::new(std::sync::Arc::new(StdMutex::new(host)));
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

fn index(f: &Fixture, id: &str) -> Option<String> {
    fs::read_to_string(f.live().join(id).join("index.tsx")).ok()
}
fn journals(f: &Fixture) -> usize {
    fs::read_dir(f.dir.path().join("extension-history/.journal")).map_or(0, |d| d.count())
}
/// What a launch does before anything reads the folders.
fn launch(f: &Fixture) {
    let history = f.host.versions();
    let left = ext_write::recover(&history, &history.lock().unwrap(), None, None);
    assert!(left.is_empty(), "{left:?}");
    recover_all(&f.host).unwrap();
}
/// Only extension folders and the archive: nothing staged is left behind.
fn only_whole_folders(f: &Fixture) {
    for entry in fs::read_dir(f.live()).unwrap().flatten() {
        let name = entry.file_name().into_string().unwrap();
        assert!(name == ".archive" || extension_id(&name), "{name}");
    }
    for entry in fs::read_dir(f.host.history.join("project-a"))
        .unwrap()
        .flatten()
    {
        let name = entry.file_name().into_string().unwrap();
        assert!(!name.starts_with('.'), "{name}");
    }
}

/// A run that changes three extensions (one made, one changed, one removed)
/// is published whole or not at all wherever it is killed, and so is its
/// Undo; either can be tried again after the launch that settled it.
#[test]
fn a_run_killed_at_any_step_ends_with_all_of_its_extensions_or_none() {
    let steps = [
        ("exchanged", false),
        ("swap 1", false),
        ("swap 2", false),
        // Every folder is in place: the change counts.
        ("swap 3", true),
        ("swapped", true),
        ("committed", true),
    ];
    let before = [None, Some("old".to_owned()), Some("going".to_owned())];
    let after = [Some("made".to_owned()), Some("new".to_owned()), None];
    let ids = ["a-made", "b-changed", "c-removed"];
    let state = |f: &Fixture| ids.map(|id| index(f, id));
    let declared = [
        change("a-made", "created"),
        change("b-changed", "updated"),
        change("c-removed", "removed"),
    ];
    for (step, counts) in steps {
        let f = Fixture::new();
        extension(&f.live(), "b-changed", "old");
        extension(&f.live(), "c-removed", "going");
        extension(&f.live(), "d-apart", "apart");
        let edit = |run: &str| {
            let stage = f.stage(run);
            extension(&stage.staging, "a-made", "made");
            fs::write(stage.staging.join("b-changed/index.tsx"), "new").unwrap();
            fs::remove_dir_all(stage.staging.join("c-removed")).unwrap();
            stage
        };
        let stage = edit("run-1");
        crash::at(Some(step));
        let error = publish(&f.host, &stage, &declared, "Claude").unwrap_err();
        crash::at(None);
        assert_eq!(error.message, KILLED, "{step}");
        assert_eq!(journals(&f), 1, "{step}");
        assert!(f.host.reloads.lock().unwrap().is_empty());
        launch(&f);
        assert_eq!(
            state(&f),
            if counts {
                after.clone()
            } else {
                before.clone()
            },
            "{step}"
        );
        assert_eq!(index(&f, "d-apart").as_deref(), Some("apart"));
        assert_eq!(journals(&f), 0, "{step}");
        only_whole_folders(&f);
        // The change set is there exactly when the change is.
        assert_eq!(
            change_sets(&stage.history).len(),
            usize::from(counts),
            "{step}"
        );
        if !counts {
            let stage = edit("run-1");
            publish(&f.host, &stage, &declared, "Claude").unwrap();
            assert_eq!(state(&f), after);
        }

        crash::at(Some(step));
        let error = restore(&f.host, "project-a", "run-1", None).unwrap_err();
        crash::at(None);
        assert_eq!(error.message, KILLED, "{step}");
        launch(&f);
        assert_eq!(
            state(&f),
            if counts {
                before.clone()
            } else {
                after.clone()
            },
            "{step}"
        );
        assert_eq!(
            change_sets(&stage.history).len(),
            usize::from(!counts),
            "{step}"
        );
        if !counts {
            restore(&f.host, "project-a", "run-1", None).unwrap();
            assert_eq!(state(&f), before);
        }
        only_whole_folders(&f);
        // History holds every version there was.
        let history = f.host.versions();
        let said: Vec<_> = history
            .log("local~b-changed", 10)
            .unwrap()
            .into_iter()
            .map(|v| (v.author, history.files("local~b-changed", v.tree).unwrap()))
            .map(|(who, files)| {
                (
                    who,
                    String::from_utf8(files["index.tsx"].data.clone()).unwrap(),
                )
            })
            .collect();
        let said: Vec<_> = said.iter().map(|(w, t)| (w.as_str(), t.as_str())).collect();
        assert_eq!(
            said,
            [
                ("You", "old"),
                ("Claude via Powermove", "new"),
                ("You", "old")
            ],
            "{step}"
        );
    }
}

/// An editor saves while the folders trade places: the save goes back in
/// place, nothing of the run is applied, and the agent hears why.
#[test]
fn a_save_during_a_publication_wins_and_the_whole_run_is_undone() {
    let f = Fixture::new();
    extension(&f.live(), "a-one", "1");
    extension(&f.live(), "b-two", "2");
    let held = f.host.hold().unwrap();
    let files = f.dir.path().join("next");
    extension(&files, "a-one", "agent");
    extension(&files, "b-two", "agent");
    let read = |folder: &Path| fs::read_to_string(folder.join("index.tsx")).unwrap();
    fs::write(f.live().join("b-two/index.tsx"), "saved").unwrap();
    let change = Change {
        folders: ["a-one", "b-two"]
            .map(|id| Replaced {
                id: id.into(),
                root: None,
                files: Some(files.join(id)),
                displaced: None,
                message: None,
            })
            .into(),
        agent: Some("Claude"),
        keep: None,
        unchanged: &|id, was| match read(was.unwrap()).as_str() {
            "1" | "2" => Ok(()),
            _ => Err(pm_mcp::Error::conflict(format!("newer {id}"))),
        },
    };
    let error = f.host.replace(&held, change).unwrap_err();
    assert_eq!(error.message, "newer b-two");
    assert_eq!(index(&f, "a-one").as_deref(), Some("1"));
    assert_eq!(index(&f, "b-two").as_deref(), Some("saved"));
    assert_eq!(journals(&f), 0);
}

/// The first launch after an update finds what the version before left half
/// published: every extension of that run goes back, a save made since is in
/// the archive, and a crash during it is finished by the next launch.
#[test]
fn a_publication_an_older_version_left_half_done_is_undone_on_first_launch() {
    for step in [None, Some("swap 1"), Some("swap 2")] {
        let f = Fixture::new();
        let pending = f.host.history.join("project-a/.pending-run-9-x");
        extension(&pending.join("before"), "a-kept", "1");
        extension(&pending.join("next"), "c-later", "never moved in");
        extension(&f.live(), "a-kept", "2");
        extension(&f.live(), "b-added", "added");
        fs::write(f.live().join("a-kept/notes.txt"), "saved since").unwrap();
        fs::write(
            pending.join(RECORD),
            json!({"changes":[change("a-kept","updated"),change("b-added","created"),change("c-later","created")]})
                .to_string(),
        )
        .unwrap();
        if step.is_some() {
            crash::at(step);
            assert!(recover_all(&f.host).is_err());
            crash::at(None);
        }
        launch(&f);
        assert_eq!(index(&f, "a-kept").as_deref(), Some("1"));
        assert_eq!(index(&f, "b-added"), None);
        assert_eq!(index(&f, "c-later"), None);
        assert!(!pending.exists());
        only_whole_folders(&f);
        let kept = fs::read_dir(f.live().join(".archive"))
            .unwrap()
            .flatten()
            .filter(|e| fs::read(e.path().join("notes.txt")).is_ok_and(|b| b == b"saved since"))
            .count();
        assert_eq!(kept, 1);
    }
}

#[test]
fn a_new_folder_never_lands_on_one_that_has_its_name() {
    let f = Fixture::new();
    let fill = |staged: &Path| fs::write(staged.join("index.tsx"), "new");
    assert!(ext_write::add(f.dir.path(), "tool", &fill).unwrap());
    assert!(!ext_write::add(f.dir.path(), "tool", &|_| unreachable!()).unwrap());
    // One that arrives after the write was staged.
    let history = f.host.versions();
    let held = f.host.hold().unwrap();
    let commit = ext_write::Commit::Swap;
    let write = ext_write::stage(
        &history,
        &held,
        &f.live(),
        "late",
        commit,
        Some(&fill),
        None,
    );
    fs::create_dir(f.live().join("late")).unwrap();
    assert!(write.unwrap().complete(&held, |_| Ok(())).is_err());
    assert_eq!(fs::read_dir(f.live().join("late")).unwrap().count(), 0);
    assert_eq!(journals(&f), 0);
}

#[test]
fn an_agent_publication_and_its_undo_are_recorded_as_who_made_them() {
    let Fixture { dir, host } = Fixture::new();
    let live = dir.path().join("extensions");
    extension(&live, "kept", "v1");
    // A hand edit the keeper hasn't recorded yet.
    fs::write(live.join("kept/index.tsx"), "v1 by hand").unwrap();
    let stage = prepare(&host, &dir.path().join("stage"), "p", "run-1").unwrap();
    fs::write(stage.staging.join("kept/index.tsx"), "v2").unwrap();
    let declared = [json!({"id":"kept","action":"updated","summary":"Faster rows"})];
    publish(&host, &stage, &declared, "Claude")
        .unwrap()
        .unwrap();
    let history = host.versions();
    let log = history.log("local~kept", 10).unwrap();
    let who: Vec<_> = log.iter().map(|v| v.author.as_str()).collect();
    assert_eq!(who, ["Claude via Powermove", "You"]);
    assert_eq!(log[0].trailer("Change-Set"), Some("run-1"));
    assert!(log[0].message.starts_with("Faster rows"));
    restore(&host, "p", "run-1", Some("Aero")).unwrap();
    let log = history.log("local~kept", 10).unwrap();
    assert_eq!(log[0].author, "Aero via Powermove");
    assert_eq!(log[0].trailer("Restores"), Some("run-1"));
    assert_eq!(log[0].tree, log[2].tree);
}

#[test]
fn a_fork_starts_as_powermoves_version_and_a_removal_is_recorded() {
    let Fixture { dir, host } = Fixture::new();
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
    publish(&host, &stage, &declared, "Codex").unwrap().unwrap();
    let history = host.versions();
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
    publish(&host, &stage, &declared, "Codex").unwrap().unwrap();
    let head = history.head("local~timeline-fork").unwrap().unwrap();
    assert!(
        history
            .files("local~timeline-fork", head.tree)
            .unwrap()
            .is_empty()
    );
    assert_eq!(head.trailer("Action"), Some("removed"));
}

/// An agent in a shared project edits the copy that project loads; yours of
/// the same id, and every other project, stay as they are.
#[test]
fn an_agent_in_a_shared_project_edits_the_copy_it_loads() {
    use pm_ext_history::registry::Registry;
    const STUDIO: &str = "ext_00000000-0000-4000-8000-000000000001";
    let f = Fixture::new();
    extension(&f.live(), "glow", "mine");
    let profile = f.dir.path();
    let held = f.host.hold().unwrap();
    let shelf = Registry::change(profile, &held, |r| {
        r.set_uses("project-a", [(STUDIO.to_owned(), "glow".to_owned())].into())?;
        r.set_workspace("project-a", "w1")?;
        r.put_team("w1", STUDIO, "glow")
    })
    .unwrap();
    drop(held);
    extension(shelf.parent().unwrap(), "glow", "studio");
    let read = |folder: &Path| fs::read_to_string(folder.join("index.tsx")).unwrap();
    let publishes = |stage: &Stage, body: &str| {
        fs::write(stage.staging.join("glow/index.tsx"), body).unwrap();
        publish(&f.host, stage, &[change("glow", "updated")], "Claude")
    };

    let stage = f.stage("run-1");
    assert_eq!(read(&stage.staging.join("glow")), "studio");
    publishes(&stage, "studio, by the agent").unwrap();
    assert_eq!(read(&shelf), "studio, by the agent");
    assert_eq!(read(&f.live().join("glow")), "mine");
    // Recorded as the team's extension, not as yours.
    let head = |folder: &Path| {
        f.host.versions().head(&pm_ext_history::key(folder, "glow")).unwrap()
    };
    assert!(head(&shelf).unwrap().message.contains("synthetic"));
    assert!(head(&f.live().join("glow")).is_none());

    restore(&f.host, "project-a", "run-1", None).unwrap();
    assert_eq!(read(&shelf), "studio");
    assert_eq!(read(&f.live().join("glow")), "mine");

    let stage = f.stage("run-2");
    fs::remove_dir_all(stage.staging.join("glow")).unwrap();
    let removed = publish(&f.host, &stage, &[change("glow", "removed")], "Claude").unwrap_err();
    assert!(removed.message.contains("shared with this project"), "{}", removed.message);
    assert_eq!(read(&shelf), "studio");

    // Cut off with the folder already moved, it goes back where it was.
    let stage = f.stage("run-3");
    let mut cut = false;
    for step in ["swap 1", "swapped"] {
        crash::at(Some(step));
        cut |= publishes(&stage, "half").is_err_and(|e| e.message.contains(KILLED));
        crash::at(None);
        drop(f.host.hold().unwrap());
        if read(&shelf) == "half" {
            break;
        }
        assert_eq!(read(&shelf), "studio");
    }
    assert!(cut);
    assert_eq!(read(&f.live().join("glow")), "mine");
    assert_eq!(journals(&f), 0);

    let elsewhere = prepare(&f.host, &profile.join("other"), "project-b", "run-4").unwrap();
    assert_eq!(read(&elsewhere.staging.join("glow")), "mine");
    let new = f.stage("run-5");
    extension(&new.staging, "sparkle", "new");
    publish(&f.host, &new, &[change("sparkle", "created")], "Claude").unwrap();
    assert!(f.live().join("sparkle").is_dir());
}

/// The same files elsewhere, or trusted by now, are not what the agent
/// changed: what was there before it is not put there.
#[test]
fn an_undo_goes_only_where_the_agent_changed_something() {
    use pm_ext_history::registry::{Registry, tree_of};
    const STUDIO: &str = "ext_00000000-0000-4000-8000-000000000001";
    for accepted in [false, true] {
        let f = Fixture::new();
        extension(&f.live(), "glow", "mine");
        let profile = f.dir.path();
        let change_registry = |change: &dyn Fn(&mut Registry)| {
            let held = f.host.hold().unwrap();
            Registry::change(profile, &held, |r| {
                change(r);
                Ok(())
            })
            .unwrap();
        };
        // A guest's change nobody here has said yes to.
        change_registry(&|r| {
            r.put_copy("project-a", STUDIO, "glow", None).unwrap();
        });
        let copy = profile.join("project-extensions/project-a").join(STUDIO);
        extension(&copy, "glow", "a guest's");
        let read = |folder: &Path| fs::read_to_string(folder.join("glow/index.tsx")).unwrap();
        let stage = f.stage("run-1");
        fs::write(stage.staging.join("glow/index.tsx"), "by the agent").unwrap();
        publish(&f.host, &stage, &[change("glow", "updated")], "Claude").unwrap();

        let (from, why) = if accepted {
            let tree = tree_of(&pm_ext_history::read_folder(&copy.join("glow")).unwrap()).unwrap();
            change_registry(&|r| assert!(r.trust_copy("project-a", STUDIO, tree).unwrap()));
            (copy, "What glow may do")
        } else {
            change_registry(&|r| r.end_copy("project-a", STUDIO));
            extension(&f.live(), "glow", "by the agent");
            (f.live(), "glow is kept in another place")
        };
        let refused = restore(&f.host, "project-a", "run-1", None).unwrap_err();
        assert!(refused.message.contains(why), "{}", refused.message);
        assert_eq!(read(&from), "by the agent");
    }
}

#[test]
fn a_publication_takes_what_changed_and_leaves_untouched_forks_as_drafts() {
    let f = Fixture::new();
    extension(&f.live(), "kept", "export const v = 1;");
    extension(&f.live(), "gone", "export const v = 1;");
    let stage = f.stage("run-1");
    let of = |changes: &[Value]| -> Vec<(String, String)> {
        changes.iter().map(|c| (c["id"].as_str().unwrap().into(), c["action"].as_str().unwrap().into())).collect()
    };
    let said = |rows: &[(&str, &str)]| -> Vec<(String, String)> {
        rows.iter().map(|(id, action)| (id.to_string(), action.to_string())).collect()
    };
    let mine = BTreeSet::from(["kept".to_owned()]);
    assert_eq!(requested(&stage, &[], &mine).unwrap(), (vec![], BTreeSet::new()));

    extension(&stage.staging, "panel-a", "export function view() {}");
    fs::write(stage.staging.join("kept/index.tsx"), "export const v = 2;").unwrap();
    for id in ["fork-a", "fork-b"] {
        extension(&stage.staging, id, "export const stock = 1;");
        fs::create_dir_all(stage.staging.join(id).join(FORK_BASE)).unwrap();
        fs::write(stage.staging.join(id).join(FORK_BASE).join("index.tsx"), "export const stock = 1;").unwrap();
    }
    fs::write(stage.staging.join("fork-b/index.tsx"), "export const stock = 2;").unwrap();

    // Nothing named: all that changed, but the fork nobody has edited.
    let (changes, drafts) = requested(&stage, &[], &mine).unwrap();
    assert_eq!(of(&changes), said(&[("fork-b", "created"), ("kept", "updated"), ("panel-a", "created")]));
    assert_eq!(drafts, BTreeSet::from(["fork-a".to_owned()]));
    // An id is enough, a wrong action is put right, the rest stays staged.
    let (changes, drafts) = requested(&stage, &[json!("panel-a"), change("kept", "created")], &mine).unwrap();
    assert_eq!(of(&changes), said(&[("panel-a", "created"), ("kept", "updated")]));
    assert_eq!(changes[0]["summary"], "panel-a");
    assert_eq!(drafts, BTreeSet::from(["fork-a".to_owned(), "fork-b".to_owned()]));
    // "created" stays so over one this session didn't publish: it is refused.
    let (changes, _) = requested(&stage, &[change("kept", "created")], &BTreeSet::new()).unwrap();
    assert_eq!(of(&changes), said(&[("kept", "created")]));
    // Taking one away needs no deleting by hand.
    let (changes, _) = requested(&stage, &[change("gone", "removed")], &mine).unwrap();
    assert_eq!(of(&changes), said(&[("gone", "removed")]));

    let error = requested(&stage, &[json!("panel-z")], &mine).unwrap_err();
    assert!(error.message.contains("panel-z is not in the staging folder") && error.message.contains("panel-a"), "{}", error.message);
    assert!(requested(&stage, &[json!("../live")], &mine).is_err());
}
