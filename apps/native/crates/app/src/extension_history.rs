//! Every extension's local history (`pm_ext_history`), kept on one background
//! thread per profile. Its first pass gives every extension without history
//! its first version exactly as it is; from then on it records each edit the
//! person saves (in any editor) as their version. The backups older releases
//! kept in `agent-change-history` are left as they are (storage maintenance
//! ages them out). Agents, the Store and Powermove record their own versions
//! where they write. Nothing here is shown, and no extension file is written.
//! A second thread links, once, each Store install and published extension
//! whose history doesn't know its Store release yet (made before installs
//! and publishes went through Git).
use pm_ext_history::{Author, History};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant},
};

/// How often saved edits are looked for (a metadata walk, no file reads).
const POLL: Duration = Duration::from_secs(3);
/// How often extensions not yet linked to their Store release are looked for.
const LINK_POLL: Duration = Duration::from_secs(30);
/// How long a folder that couldn't be recorded (too large, unreadable, a
/// damaged history) waits before it is read again, unless it changes.
const RETRY: Duration = Duration::from_secs(10 * 60);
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
    let linking = profile.clone();
    let _ = std::thread::Builder::new()
        .name("pm-extension-links".into())
        .spawn(move || {
            // SAFETY: sets only this thread's own scheduling class.
            unsafe {
                libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_UTILITY, 0);
            }
            let origin = pm_compat_runner::store_install::origin();
            let mut links = Links::default();
            loop {
                pm_ext_history::quietly(|| link(&linking, origin, &mut links));
                std::thread::sleep(LINK_POLL);
            }
        });
    let _ = std::thread::Builder::new()
        .name("pm-extension-history".into())
        .spawn(move || {
            // SAFETY: sets only this thread's own scheduling class.
            unsafe {
                libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_UTILITY, 0);
            }
            let roots = crate::extensions::roots(&profile);
            let history = History::new(&profile);
            let (app, you) = (Author::app(), Author::person(None));
            let (mut seen, mut failed) = (BTreeMap::new(), BTreeMap::new());
            loop {
                pm_ext_history::quietly(|| {
                    keep(
                        &history,
                        &roots,
                        &mut seen,
                        &mut failed,
                        (&app, FIRST),
                        (&you, EDITED),
                    )
                });
                std::thread::sleep(POLL);
            }
        });
}

/// Records each extension whose files changed since `seen`. The stamp is
/// taken before the files are read and kept only once they are recorded, so
/// a save during a pass is taken up next time. A pass that failed is tried
/// again when the folder changes, or after `RETRY`, never on every poll.
fn keep(
    history: &History,
    roots: &[PathBuf],
    seen: &mut BTreeMap<String, u64>,
    failed: &mut BTreeMap<String, (u64, Instant)>,
    first: (&Author, &str),
    edit: (&Author, &str),
) {
    let folders = pm_ext_history::folders(roots);
    seen.retain(|id, _| folders.contains_key(id));
    failed.retain(|id, _| folders.contains_key(id));
    for (id, folder) in folders {
        let stamp = pm_ext_history::stamp(&folder);
        if seen.get(&id) == Some(&stamp) {
            continue;
        }
        if failed
            .get(&id)
            .is_some_and(|(at, when)| *at == stamp && when.elapsed() < RETRY)
        {
            continue;
        }
        let key = pm_ext_history::key(&folder, &id);
        let Ok(_guard) = history.lock() else {
            continue;
        };
        let (author, message) = match history.head(&key) {
            Ok(None) => first,
            _ => edit,
        };
        if history.record(&key, &folder, author, message).is_ok() {
            failed.remove(&id);
            seen.insert(id, stamp);
        } else {
            failed.insert(id, (stamp, Instant::now()));
        }
    }
}

/// Releases already linked (or with nothing to link) and those waiting to
/// try again, by extension, listing and release: a later install or
/// publish of the same extension is linked in its turn.
#[derive(Default)]
struct Links {
    done: BTreeSet<(String, String, String)>,
    waiting: BTreeMap<(String, String, String), Instant>,
}
/// Links each extension whose history doesn't know its Store release yet
/// (`store_install::link_release`): a Store install by its marker, one this
/// Mac published by its provenance. Each release is looked at once; one that
/// failed (offline, the Store can't send it yet) waits `RETRY`, not every
/// poll.
fn link(profile: &Path, origin: &'static str, links: &mut Links) {
    let provenance = crate::publish::provenance(profile);
    for (id, folder) in pm_ext_history::folders(&[profile.join("extensions")]) {
        let marker = pm_compat_runner::store_host::marker(&folder);
        let published = &provenance[&id]["published"];
        let published = match (
            published["repoId"].as_str(),
            published["releaseId"].as_str(),
            published["commitSha"].as_str(),
        ) {
            (Some(repo), Some(release), Some(commit)) => Some((repo, release, commit)),
            _ => None,
        };
        let text =
            |v: &serde_json::Value, key: &str| v[key].as_str().unwrap_or_default().to_owned();
        let which = match (&marker, published) {
            (Some(marker), _) => (
                id.clone(),
                text(marker, "repoId"),
                text(marker, "releaseId"),
            ),
            (None, Some((repo, release, _))) => (id.clone(), repo.to_owned(), release.to_owned()),
            (None, None) => continue,
        };
        if links.done.contains(&which)
            || links
                .waiting
                .get(&which)
                .is_some_and(|at| at.elapsed() < RETRY)
        {
            continue;
        }
        match pm_compat_runner::store_install::link_release(origin, profile, &id, published) {
            Ok(_) => {
                links.waiting.remove(&which);
                links.done.insert(which);
            }
            Err(_) => {
                links.waiting.insert(which, Instant::now());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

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
        keep(
            &history,
            &roots,
            &mut seen,
            &mut BTreeMap::new(),
            (&app, FIRST),
            (&you, EDITED),
        );
        keep(
            &history,
            &roots,
            &mut seen,
            &mut BTreeMap::new(),
            (&app, FIRST),
            (&you, EDITED),
        );
        assert_eq!(history.log("local~tool", 10).unwrap().len(), 1);
        fs::write(tool.join("index.ts"), "export {}").unwrap();
        keep(
            &history,
            &roots,
            &mut seen,
            &mut BTreeMap::new(),
            (&app, FIRST),
            (&you, EDITED),
        );
        let log = history.log("local~tool", 10).unwrap();
        assert_eq!(
            log.iter()
                .map(|v| (v.author.as_str(), v.message.as_str()))
                .collect::<Vec<_>>(),
            [("You", EDITED), ("Powermove", FIRST)]
        );
    }

    #[test]
    fn the_old_backups_and_a_folder_recovery_restored_are_left_alone() {
        let profile = tempfile::tempdir().unwrap();
        let live = profile.path().join("extensions");
        // A previous launch already put `kept` back from its backup, then quit
        // before the backup record went.
        let pending = profile.path().join("agent-change-history/p/.pending-run-x");
        fs::create_dir_all(pending.join("before")).unwrap();
        fs::write(
            pending.join("change-set.json"),
            r#"{"changes":[{"id":"kept","action":"updated"}]}"#,
        )
        .unwrap();
        fs::create_dir_all(profile.path().join("agent-change-history/p/run-1/before/x")).unwrap();
        fs::create_dir_all(live.join("kept/.git")).unwrap();
        fs::write(live.join("kept/.git/config"), "mine").unwrap();
        fs::write(live.join("kept/index.ts"), "restored").unwrap();
        let (app, you) = (Author::app(), Author::person(None));
        let roots = crate::extensions::roots(profile.path());
        keep(
            &History::new(profile.path()),
            &roots,
            &mut BTreeMap::new(),
            &mut BTreeMap::new(),
            (&app, FIRST),
            (&you, EDITED),
        );
        assert_eq!(
            fs::read_to_string(live.join("kept/.git/config")).unwrap(),
            "mine"
        );
        assert!(
            profile
                .path()
                .join("agent-change-history/p/run-1/before/x")
                .is_dir()
        );
        assert!(pending.join("change-set.json").is_file());
    }

    #[test]
    fn a_pass_that_failed_is_retried() {
        let profile = tempfile::tempdir().unwrap();
        let roots = crate::extensions::roots(profile.path());
        let tool = roots[1].join("tool");
        fs::create_dir_all(&tool).unwrap();
        fs::write(tool.join("index.ts"), "a").unwrap();
        let history = History::new(profile.path());
        history
            .record("local~tool", &tool, &Author::app(), "Started")
            .unwrap();
        let config = history.root().join("local~tool/config");
        let good = fs::read(&config).unwrap();
        fs::write(&config, "[core\n").unwrap();
        fs::write(tool.join("index.ts"), "b").unwrap();
        let (app, you) = (Author::app(), Author::person(None));
        let mut seen = BTreeMap::new();
        keep(
            &history,
            &roots,
            &mut seen,
            &mut BTreeMap::new(),
            (&app, FIRST),
            (&you, EDITED),
        );
        assert!(seen.is_empty());
        fs::write(&config, good).unwrap();
        keep(
            &history,
            &roots,
            &mut seen,
            &mut BTreeMap::new(),
            (&app, FIRST),
            (&you, EDITED),
        );
        assert_eq!(history.head("local~tool").unwrap().unwrap().message, EDITED);
    }

    #[test]
    fn a_folder_that_cant_be_recorded_is_not_read_on_every_poll() {
        let profile = tempfile::tempdir().unwrap();
        let roots = crate::extensions::roots(profile.path());
        let tool = roots[1].join("tool");
        fs::create_dir_all(&tool).unwrap();
        fs::write(tool.join("index.ts"), "a").unwrap();
        let history = History::new(profile.path());
        history
            .record("local~tool", &tool, &Author::app(), "Started")
            .unwrap();
        let config = history.root().join("local~tool/config");
        let good = fs::read(&config).unwrap();
        fs::write(&config, "[core\n").unwrap();
        fs::write(tool.join("index.ts"), "b").unwrap();
        let (app, you) = (Author::app(), Author::person(None));
        let (mut seen, mut failed) = (BTreeMap::new(), BTreeMap::new());
        keep(
            &history,
            &roots,
            &mut seen,
            &mut failed,
            (&app, FIRST),
            (&you, EDITED),
        );
        assert!(failed.contains_key("tool"));
        // Repaired, but unchanged and inside the wait: not read again yet.
        fs::write(&config, &good).unwrap();
        keep(
            &history,
            &roots,
            &mut seen,
            &mut failed,
            (&app, FIRST),
            (&you, EDITED),
        );
        assert!(seen.is_empty());
        // A save is taken up at once.
        fs::write(tool.join("index.ts"), "cc").unwrap();
        keep(
            &history,
            &roots,
            &mut seen,
            &mut failed,
            (&app, FIRST),
            (&you, EDITED),
        );
        assert!(failed.is_empty());
        assert_eq!(history.head("local~tool").unwrap().unwrap().message, EDITED);
    }

    #[test]
    fn quietly_keeps_a_panic_away_from_the_change() {
        assert_eq!(pm_ext_history::quietly(|| 1), Some(1));
        assert_eq!(
            pm_ext_history::quietly(|| -> u8 { panic!("history") }),
            None
        );
    }
}
