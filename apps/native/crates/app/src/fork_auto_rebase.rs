//! Forks of built-in panels follow the shipped built-ins across software
//! updates, on History. A fork's History names the built-in version it last
//! took (first taken from its `.forked-from/` copy). When the shipped
//! built-in differs from it, the built-in's changes merge three ways into the
//! fork's newest version, and a clean merge replaces the fork through the
//! same journaled, locked write as a Store update: if the fork was saved
//! after it was read, the swap is undone and the merge runs again on the
//! save. A clash leaves the fork as it is, and that shipped version isn't
//! tried again. `.forked-from/` is kept current for the agent's rebase tool.
use pm_compat_runner::ext_write::{self, After, Commit, Version, Who};
use pm_ext_history::{Author, Choices, File, Files, History, ObjectId, Sides};
use pm_mcp::extensions::{FORK_BASE, extension_id};
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
};

/// What following the shipped built-ins tried, per fork: the shipped tree
/// that clashed, so it isn't tried again until another update changes it.
const TRIED: &str = "followed-builtins.json";
/// A fork saved while it was being updated: merged again on the save.
const SAVED_MEANWHILE: &str = "The fork was saved while it was being updated.";

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub rebased: Vec<(String, String)>,
    pub conflicts: Vec<(String, Vec<String>)>,
}

static RAN_FOR: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());

/// Follows the shipped built-ins once per `(profile, shipped_builtins_dir)`
/// per process on a background thread, then rescans if any fork changed.
pub fn ensure_rebased_async(profile: PathBuf) {
    std::thread::Builder::new()
        .name("pm-fork-rebase".into())
        .spawn(move || {
            let Ok(builtins) = pm_builtins::builtin_sources(&profile.join("builtin-extensions"))
            else {
                return;
            };
            {
                let mut ran = RAN_FOR.lock().unwrap_or_else(|e| e.into_inner());
                if !ran.insert(builtins.clone()) {
                    return;
                }
            }
            let roots = crate::extensions::roots(&profile);
            let history = History::new(&profile);
            let (app, you) = (Author::app(), Author::person(None));
            pm_ext_history::quietly(|| {
                pm_ext_history::sync(
                    &history,
                    &roots,
                    (&app, "History started"),
                    (&you, pm_ext_history::EDITED),
                )
            });
            let report = follow_all(&history, &roots, &builtins);
            for (fork_id, origin) in &report.rebased {
                eprintln!("extensions: fork {fork_id} follows the shipped {origin}");
            }
            for (fork_id, files) in &report.conflicts {
                eprintln!(
                    "extensions: kept fork {fork_id} as it is (the shipped built-in clashes in {})",
                    files.join(", ")
                );
            }
            if !report.rebased.is_empty() {
                pm_compat_runner::host::rescan_all();
            }
        })
        .ok();
}

/// Every fork in `roots` whose built-in in `builtins` changed since it
/// last followed it.
pub fn follow_all(history: &History, roots: &[PathBuf], builtins: &Path) -> Report {
    follow_all_with(history, roots, builtins, &|_| {})
}
fn follow_all_with(
    history: &History,
    roots: &[PathBuf],
    builtins: &Path,
    between: &dyn Fn(&Path),
) -> Report {
    let tried_path = history.root().join(TRIED);
    let mut tried: Map<String, Value> = fs::read(&tried_path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    let before = tried.clone();
    let mut report = Report::default();
    for (id, folder) in pm_ext_history::folders(roots) {
        match follow(history, &folder, &id, builtins, &mut tried, between) {
            Ok(Some(Outcome::Followed(origin))) => report.rebased.push((id, origin)),
            Ok(Some(Outcome::Clashed(files))) => report.conflicts.push((id, files)),
            Ok(None) => {}
            Err(error) => eprintln!("extensions: fork {id} didn't follow its built-in: {error}"),
        }
    }
    if tried != before {
        let _ = fs::create_dir_all(history.root());
        let _ = fs::write(&tried_path, format!("{:#}\n", Value::Object(tried)));
    }
    report
}

enum Outcome {
    Followed(String),
    Clashed(Vec<String>),
}

/// A fork's built-in, when its manifest names a shipped built-in it
/// replaces (`forkedFrom: "<origin>@<version>"`).
fn fork_of(folder: &Path) -> Option<String> {
    let manifest: Map<String, Value> =
        serde_json::from_slice(&fs::read(folder.join("manifest.json")).ok()?).ok()?;
    let (origin, _) = manifest.get("forkedFrom")?.as_str()?.rsplit_once('@')?;
    let replaces = manifest.get("replaces")?.as_array()?;
    (extension_id(origin) && replaces.iter().any(|r| r == origin)).then(|| origin.to_owned())
}

fn host(error: impl std::fmt::Display) -> String {
    error.to_string()
}

/// Follows one fork's built-in, under the lock every write to an extension
/// folder holds. `between` runs after the fork is read, before it is
/// replaced (a test's stand-in for the person saving just then).
fn follow(
    history: &History,
    folder: &Path,
    id: &str,
    builtins: &Path,
    tried: &mut Map<String, Value>,
    between: &dyn Fn(&Path),
) -> Result<Option<Outcome>, String> {
    let Some(origin) = fork_of(folder) else {
        return Ok(None);
    };
    let shipped_dir = builtins.join(&origin);
    if !shipped_dir.join("manifest.json").is_file() {
        return Ok(None);
    }
    let root = folder.parent().ok_or("The fork has no folder above it.")?;
    let held = history.lock().map_err(|e| e.0)?;
    let key = pm_ext_history::key(folder, id);
    let failed = |e: pm_ext_history::Error| e.0;
    let shipped = pm_ext_history::read_folder(&shipped_dir).map_err(failed)?;
    let shipped_tree = history.store(&key, folder, &shipped).map_err(failed)?;
    let Some(base_commit) = builtin(history, &key, folder, &origin)? else {
        return Ok(None);
    };
    let base_tree = history.version(&key, base_commit).map_err(failed)?.tree;
    if base_tree == shipped_tree || tried.get(id) == Some(&json!(shipped_tree.to_string())) {
        return Ok(None);
    }
    let base = history.files(&key, base_tree).map_err(failed)?;
    let version = manifest_of(&shipped)?
        .get("version")
        .and_then(Value::as_str)
        .unwrap_or("1.0.0")
        .to_owned();
    let shipped_commit = history
        .commit_aside(
            &key,
            folder,
            shipped_tree,
            &[base_commit],
            &Author::app(),
            &format!("The shipped built-in {origin} {version}"),
        )
        .map_err(failed)?;
    for _ in 0..3 {
        // The person's edits are a version of their own first.
        history
            .record(&key, folder, &Author::person(None), pm_ext_history::EDITED)
            .map_err(failed)?;
        let head = history
            .head(&key)
            .map_err(failed)?
            .ok_or("The fork has no history.")?;
        let ours = without_base(history.files(&key, head.tree).map_err(failed)?);
        let mut merged = match merge(&base, &ours, &shipped, &origin, &version)? {
            Ok(merged) => merged,
            Err(files) => {
                tried.insert(id.to_owned(), json!(shipped_tree.to_string()));
                return Ok(Some(Outcome::Clashed(files)));
            }
        };
        for (path, file) in &shipped {
            merged.insert(format!("{FORK_BASE}/{path}"), file.clone());
        }
        let merged_tree = history.store(&key, folder, &merged).map_err(failed)?;
        between(folder);
        let fill = |staging: &Path| -> std::io::Result<()> {
            history
                .write_tree(&key, merged_tree, staging)
                .map_err(|e| std::io::Error::other(e.0))?;
            pm_ext_history::carry_untracked(folder, staging).map(drop).map_err(|e| std::io::Error::other(e.0))
        };
        let after = After {
            key: key.clone(),
            builtin: Some(shipped_commit),
            version: Some(Version::Folder {
                who: Who::App,
                message: format!("Updated to the shipped {origin} {version}"),
                always: false,
            }),
            ..After::default()
        };
        let write = ext_write::stage(
            history,
            &held,
            root,
            id,
            Commit::Swap,
            Some(&fill),
            Some(after),
        )
        .map_err(host)?;
        // The folder replaced must be the one read: a save made since puts
        // it back, and the merge runs again on what was saved.
        let unchanged = |replaced: Option<&Path>| -> pm_runtime_v8::Result<()> {
            let now = replaced
                .map(pm_ext_history::read_folder)
                .transpose()
                .ok()
                .flatten()
                .and_then(|files| history.store(&key, folder, &files).ok());
            if now == Some(head.tree) {
                Ok(())
            } else {
                Err(pm_runtime_v8::Error::Host(SAVED_MEANWHILE.into()))
            }
        };
        match write.complete(&held, unchanged) {
            Ok(_) => {
                tried.remove(id);
                return Ok(Some(Outcome::Followed(format!("{origin} {version}"))));
            }
            Err(pm_runtime_v8::Error::Host(message)) if message == SAVED_MEANWHILE => continue,
            Err(error) => return Err(error.to_string()),
        }
    }
    Err("The fork kept changing while it was being updated; it is tried again next launch.".into())
}

/// The built-in version the fork last took, from its History, or (a fork
/// made before History named it) from its `.forked-from/` copy, which then
/// becomes that version.
fn builtin(
    history: &History,
    key: &str,
    folder: &Path,
    origin: &str,
) -> Result<Option<ObjectId>, String> {
    let failed = |e: pm_ext_history::Error| e.0;
    if let Some(commit) = history.builtin_head(key).map_err(failed)? {
        return Ok(Some(commit));
    }
    let copy = folder.join(FORK_BASE);
    if !copy.join("manifest.json").is_file() {
        return Ok(None);
    }
    let files = pm_ext_history::read_folder(&copy).map_err(failed)?;
    let tree = history.store(key, folder, &files).map_err(failed)?;
    let commit = history
        .commit_aside(
            key,
            folder,
            tree,
            &[],
            &Author::app(),
            &format!("The built-in {origin} this fork started from"),
        )
        .map_err(failed)?;
    history.set_builtin_head(key, commit).map_err(failed)?;
    Ok(Some(commit))
}

/// A fork's files without its `.forked-from/` copy.
fn without_base(files: Files) -> Files {
    let prefix = format!("{FORK_BASE}/");
    files
        .into_iter()
        .filter(|(path, _)| !path.starts_with(&prefix))
        .collect()
}

fn manifest_of(files: &Files) -> Result<Map<String, Value>, String> {
    match files
        .get("manifest.json")
        .map(|f| serde_json::from_slice::<Value>(&f.data))
    {
        Some(Ok(Value::Object(map))) => Ok(map),
        _ => Err("A manifest.json is missing or isn't valid JSON.".into()),
    }
}

/// The shipped built-in's changes since `base` merged into the fork (`ours`):
/// files three ways line by line, the manifest key by key (the fork keeps its
/// identity, and names the shipped version it follows). `Err` holds the
/// files that clash.
fn merge(
    base: &Files,
    ours: &Files,
    shipped: &Files,
    origin: &str,
    version: &str,
) -> Result<Result<Files, Vec<String>>, String> {
    let rest = |files: &Files| -> Files {
        files
            .iter()
            .filter(|(path, _)| *path != "manifest.json")
            .map(|(p, f)| (p.clone(), f.clone()))
            .collect()
    };
    let mut clashes = Vec::new();
    let mut merged = match pm_ext_history::merge_files(
        &rest(base),
        &rest(ours),
        &rest(shipped),
        Sides::Release,
        &Choices::new(),
    ) {
        Ok(merged) => merged,
        Err(files) => {
            clashes = files.into_iter().map(|clash| clash.path).collect();
            Files::new()
        }
    };
    let (b, u, c) = (
        manifest_of(base)?,
        manifest_of(ours)?,
        manifest_of(shipped)?,
    );
    let identity = ["id", "name", "author", "version", "forkedFrom"];
    let with_origin = |mut m: Map<String, Value>| {
        let mut replaces = m
            .get("replaces")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if !replaces.contains(&json!(origin)) {
            replaces.push(json!(origin));
        }
        m.insert("replaces".into(), json!(replaces));
        m
    };
    let (b, c) = (with_origin(b), with_origin(c));
    let mut manifest = u.clone();
    let keys: BTreeSet<&String> = b.keys().chain(u.keys()).chain(c.keys()).collect();
    for key in keys {
        let (u, b, c) = (u.get(key), b.get(key), c.get(key));
        if identity.contains(&key.as_str()) || u == c || b == c {
            continue;
        }
        if u != b {
            clashes.push("manifest.json".to_owned());
            break;
        }
        match c {
            Some(c) => manifest.insert(key.clone(), c.clone()),
            None => manifest.remove(key),
        };
    }
    // A file where the other side has a folder can't be written.
    let files: BTreeMap<&String, ()> = merged.keys().map(|k| (k, ())).collect();
    if merged.keys().any(|path| {
        let parts: Vec<&str> = path.split('/').collect();
        (1..parts.len()).any(|i| files.contains_key(&parts[..i].join("/")))
    }) {
        clashes.extend(merged.keys().cloned());
    }
    if !clashes.is_empty() {
        clashes.sort();
        clashes.dedup();
        return Ok(Err(clashes));
    }
    manifest.insert("forkedFrom".into(), json!(format!("{origin}@{version}")));
    pm_compat_runner::manifest::parse(&Value::Object(manifest.clone()))?;
    let text = serde_json::to_string_pretty(&Value::Object(manifest)).map_err(host)?;
    merged.insert(
        "manifest.json".into(),
        File {
            data: format!("{text}\n").into_bytes(),
            executable: false,
        },
    );
    Ok(Ok(merged))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn write(root: &Path, rel: &str, text: &str) {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    fn builtin_manifest(id: &str, version: &str) -> String {
        json!({"id": id, "name": "Timeline", "version": version, "apiVersion": 4, "entry": "index.tsx"})
            .to_string()
    }
    fn fork_manifest(fork_id: &str, origin: &str, base_version: &str) -> String {
        json!({
            "id": fork_id, "name": "My Timeline", "version": "1.0.0", "apiVersion": 4,
            "entry": "index.tsx", "author": "user", "replaces": [origin],
            "forkedFrom": format!("{origin}@{base_version}")
        })
        .to_string()
    }
    const BASE: &str = "line1\nline2\nline3\nline4\nline5\n";
    const MINE: &str = "line1 // mine\nline2\nline3\nline4\nline5\n";
    const SHIPPED: &str = "line1\nline2\nline3\nline4\nline5 // shipped fix\n";
    /// A fork made before History named its built-in (with `.forked-from/`)
    /// and a newer shipped built-in.
    struct Fixture {
        _tmp: tempfile::TempDir,
        profile: PathBuf,
        root: PathBuf,
        builtins: PathBuf,
        fork: PathBuf,
    }
    fn fixture(mine: &str, shipped: &str) -> Fixture {
        let tmp = tempfile::tempdir().unwrap();
        let profile = tmp.path().canonicalize().unwrap();
        let (root, builtins) = (profile.join("extensions"), profile.join("builtins"));
        let fork = root.join("timeline-custom");
        write(
            &fork.join(FORK_BASE),
            "manifest.json",
            &builtin_manifest("timeline", "1.0.0"),
        );
        write(&fork.join(FORK_BASE), "index.tsx", BASE);
        write(
            &fork,
            "manifest.json",
            &fork_manifest("timeline-custom", "timeline", "1.0.0"),
        );
        write(&fork, "index.tsx", mine);
        let shipped_dir = builtins.join("timeline");
        write(
            &shipped_dir,
            "manifest.json",
            &builtin_manifest("timeline", "1.1.0"),
        );
        write(&shipped_dir, "index.tsx", shipped);
        Fixture {
            _tmp: tmp,
            profile,
            root,
            builtins,
            fork,
        }
    }
    impl Fixture {
        fn follow(&self, between: &dyn Fn(&Path)) -> Report {
            follow_all_with(
                &History::new(&self.profile),
                &[self.root.clone()],
                &self.builtins,
                between,
            )
        }
    }

    #[test]
    fn a_fork_takes_the_shipped_changes_and_keeps_its_edits_on_history() {
        let f = fixture(MINE, SHIPPED);
        write(
            &f.builtins.join("timeline"),
            "helper.ts",
            "export const v = 2;\n",
        );
        let report = f.follow(&|_| {});
        assert_eq!(
            report.rebased,
            [("timeline-custom".into(), "timeline 1.1.0".into())]
        );
        let merged = fs::read_to_string(f.fork.join("index.tsx")).unwrap();
        assert_eq!(
            merged,
            "line1 // mine\nline2\nline3\nline4\nline5 // shipped fix\n"
        );
        assert_eq!(
            fs::read_to_string(f.fork.join("helper.ts")).unwrap(),
            "export const v = 2;\n"
        );
        let m: Value =
            serde_json::from_slice(&fs::read(f.fork.join("manifest.json")).unwrap()).unwrap();
        assert_eq!(
            (m["id"].as_str(), m["name"].as_str()),
            (Some("timeline-custom"), Some("My Timeline"))
        );
        assert_eq!(m["forkedFrom"], "timeline@1.1.0");
        // `.forked-from/` stays current for the agent's rebase tool.
        assert_eq!(
            fs::read_to_string(f.fork.join(FORK_BASE).join("index.tsx")).unwrap(),
            SHIPPED
        );
        // History: the person's fork, then the update by Powermove, and the
        // built-in it now follows is named.
        let history = History::new(&f.profile);
        let key = pm_ext_history::key(&f.fork, "timeline-custom");
        let head = history.head(&key).unwrap().unwrap();
        assert!(
            head.message
                .starts_with("Updated to the shipped timeline 1.1.0"),
            "{}",
            head.message
        );
        let builtin = history.builtin_head(&key).unwrap().unwrap();
        assert_eq!(
            history
                .files(&key, history.version(&key, builtin).unwrap().tree)
                .unwrap()["index.tsx"]
                .data,
            SHIPPED.as_bytes()
        );
        let before = history.version(&key, head.parent.unwrap()).unwrap();
        assert_eq!(
            history.files(&key, before.tree).unwrap()["index.tsx"].data,
            MINE.as_bytes()
        );
        // The replaced folder is in the archive, nothing deleted.
        assert_eq!(fs::read_dir(f.root.join(".archive")).unwrap().count(), 1);
        // Nothing new: nothing happens.
        assert!(f.follow(&|_| {}).rebased.is_empty());
    }

    #[test]
    fn a_clash_keeps_the_fork_and_isnt_tried_again() {
        let f = fixture("line1\nline2\nline3\nline4\nline5 // mine\n", SHIPPED);
        let before = fs::read(f.fork.join("index.tsx")).unwrap();
        let report = f.follow(&|_| {});
        assert_eq!(
            report.conflicts,
            [("timeline-custom".into(), vec!["index.tsx".into()])]
        );
        assert_eq!(fs::read(f.fork.join("index.tsx")).unwrap(), before);
        assert!(!f.root.join(".archive").exists());
        assert_eq!(f.follow(&|_| {}), Report::default());
    }

    /// Item 4's race: a save after the fork was read is never lost; the
    /// update merges again on it.
    #[test]
    fn a_save_while_the_fork_is_updated_is_kept_and_merged() {
        let f = fixture(MINE, SHIPPED);
        let saved = std::cell::Cell::new(false);
        let report = f.follow(&|fork| {
            if !saved.replace(true) {
                fs::write(fork.join("notes.md"), "saved meanwhile\n").unwrap();
            }
        });
        assert_eq!(report.rebased.len(), 1);
        assert_eq!(
            fs::read_to_string(f.fork.join("notes.md")).unwrap(),
            "saved meanwhile\n"
        );
        assert_eq!(
            fs::read_to_string(f.fork.join("index.tsx")).unwrap(),
            "line1 // mine\nline2\nline3\nline4\nline5 // shipped fix\n"
        );
        let history = History::new(&f.profile);
        let key = pm_ext_history::key(&f.fork, "timeline-custom");
        let log = history.log(&key, 10).unwrap();
        assert!(log.iter().any(|v| {
            history
                .files(&key, v.tree)
                .is_ok_and(|files| files.contains_key("notes.md"))
                && v.message == pm_ext_history::EDITED
        }));
    }

    #[test]
    fn backslashes_stay_in_names_and_executables_stay_executable() {
        let f = fixture(MINE, SHIPPED);
        write(&f.fork, "a\\b.txt", "literal\n");
        let tool = f.fork.join("tool.sh");
        fs::write(&tool, "#!/bin/sh\n").unwrap();
        fs::set_permissions(&tool, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(f.follow(&|_| {}).rebased.len(), 1);
        assert_eq!(
            fs::read_to_string(f.fork.join("a\\b.txt")).unwrap(),
            "literal\n"
        );
        assert!(!f.fork.join("a").exists());
        assert_ne!(fs::metadata(&tool).unwrap().permissions().mode() & 0o111, 0);
    }
}
