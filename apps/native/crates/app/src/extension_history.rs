//! Every extension's local history (`pm_ext_history`), kept on one background
//! thread per profile. At launch it retires the old `agent-change-history`
//! backups, gives every extension without history its first version exactly as
//! it is, and from then on records each edit the person saves (in any editor)
//! as their version. Agents, the Store and Powermove record their own versions
//! where they write. Nothing here is shown, and no extension file is written.
use pm_ext_history::{Author, History};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
    time::Duration,
};

/// How often saved edits are looked for (a metadata walk, no file reads).
const POLL: Duration = Duration::from_secs(3);
const FIRST: &str = "History started";
const EDITED: &str = "Edited on this Mac";

/// Starts the profile's history keeper once per process. Runs at utility
/// priority, never on the main thread.
pub(crate) fn start(profile: PathBuf) {
    static STARTED: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());
    if !STARTED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(profile.clone())
    {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("pm-extension-history".into())
        .spawn(move || {
            // SAFETY: sets only this thread's own scheduling class.
            unsafe {
                libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_UTILITY, 0);
            }
            let roots = crate::extensions::roots(&profile);
            retire_legacy(&profile, roots.last().expect("a writable extension folder"));
            let history = History::new(&profile);
            let (app, you) = (Author::app(), Author::person(None));
            pm_ext_history::sync(&history, &roots, (&app, FIRST), (&you, EDITED));
            let mut seen: BTreeMap<String, u64> = pm_ext_history::folders(&roots)
                .into_iter()
                .map(|(id, folder)| (id, pm_ext_history::stamp(&folder)))
                .collect();
            loop {
                std::thread::sleep(POLL);
                keep(&history, &roots, &mut seen, (&app, FIRST), (&you, EDITED));
            }
        });
}

/// Records each extension whose files changed since `seen`.
fn keep(
    history: &History,
    roots: &[PathBuf],
    seen: &mut BTreeMap<String, u64>,
    first: (&Author, &str),
    edit: (&Author, &str),
) {
    let folders = pm_ext_history::folders(roots);
    seen.retain(|id, _| folders.contains_key(id));
    for (id, folder) in folders {
        let stamp = pm_ext_history::stamp(&folder);
        if seen.get(&id) == Some(&stamp) {
            continue;
        }
        let key = pm_ext_history::key(&folder, &id);
        let _guard = pm_ext_history::lock();
        let (author, message) = match history.head(&key) {
            Ok(None) => first,
            _ => edit,
        };
        if history.record(&key, &folder, author, message).is_ok() {
            seen.insert(id, stamp);
        }
    }
}

/// The backups agent publications kept before extensions had history (and
/// the shipped app's copy that first launch brought along, which nothing here
/// restores from). An unfinished publication in them is undone first, as the
/// old recovery did (its previous folders go back in place); then they go.
fn retire_legacy(profile: &Path, live: &Path) {
    let _ = fs::remove_dir_all(profile.join("Agent Change History"));
    let legacy = profile.join("agent-change-history");
    let Ok(projects) = fs::read_dir(&legacy) else {
        return;
    };
    let _guard = pm_ext_history::lock();
    let mut finished = true;
    for project in projects.flatten() {
        for entry in fs::read_dir(project.path()).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with(".pending-") && legacy_rollback(&entry.path(), live).is_err() {
                finished = false;
            }
        }
    }
    if finished {
        let _ = fs::remove_dir_all(legacy);
    }
}
fn legacy_rollback(pending: &Path, live: &Path) -> std::io::Result<()> {
    let Some(record) = fs::read(pending.join("change-set.json"))
        .ok()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
    else {
        return Ok(());
    };
    for change in record["changes"].as_array().into_iter().flatten() {
        let Some(id) = change["id"]
            .as_str()
            .filter(|id| pm_ext_history::extension_id(id))
        else {
            continue;
        };
        let target = live.join(id);
        let previous = pending.join("before").join(id);
        if previous.is_dir() {
            if target.exists() {
                fs::remove_dir_all(&target)?;
            }
            fs::rename(&previous, &target)?;
        } else if change["action"] != "removed"
            && !pending.join("next").join(id).exists()
            && target.exists()
        {
            fs::remove_dir_all(&target)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_edits_become_the_persons_versions_and_new_folders_start_history() {
        let profile = tempfile::tempdir().unwrap();
        let roots = vec![
            profile.path().join("extensions-shared"),
            profile.path().join("extensions"),
        ];
        let tool = roots[1].join("tool");
        fs::create_dir_all(&tool).unwrap();
        fs::write(tool.join("manifest.json"), r#"{"id":"tool"}"#).unwrap();
        let history = History::new(profile.path());
        let (app, you) = (Author::app(), Author::person(None));
        let mut seen = BTreeMap::new();
        keep(&history, &roots, &mut seen, (&app, FIRST), (&you, EDITED));
        keep(&history, &roots, &mut seen, (&app, FIRST), (&you, EDITED));
        assert_eq!(history.log("local~tool", 10).unwrap().len(), 1);
        fs::write(tool.join("index.ts"), "export {}").unwrap();
        keep(&history, &roots, &mut seen, (&app, FIRST), (&you, EDITED));
        let log = history.log("local~tool", 10).unwrap();
        assert_eq!(
            log.iter()
                .map(|v| (v.author.as_str(), v.message.as_str()))
                .collect::<Vec<_>>(),
            [("You", EDITED), ("Powermove", FIRST)]
        );
    }

    #[test]
    fn old_backups_go_after_an_unfinished_publication_is_undone() {
        let profile = tempfile::tempdir().unwrap();
        let live = profile.path().join("extensions");
        let pending = profile.path().join("agent-change-history/p/.pending-run-x");
        fs::create_dir_all(pending.join("before/kept")).unwrap();
        fs::write(pending.join("before/kept/index.ts"), "old").unwrap();
        fs::create_dir_all(live.join("kept")).unwrap();
        fs::write(live.join("kept/index.ts"), "new").unwrap();
        fs::create_dir_all(live.join("added")).unwrap();
        fs::write(
            pending.join("change-set.json"),
            r#"{"changes":[{"id":"kept","action":"updated"},{"id":"added","action":"created"}]}"#,
        )
        .unwrap();
        fs::create_dir_all(profile.path().join("agent-change-history/p/run-1/before")).unwrap();
        retire_legacy(profile.path(), &live);
        assert_eq!(
            fs::read_to_string(live.join("kept/index.ts")).unwrap(),
            "old"
        );
        assert!(!live.join("added").exists());
        assert!(!profile.path().join("agent-change-history").exists());
    }
}
