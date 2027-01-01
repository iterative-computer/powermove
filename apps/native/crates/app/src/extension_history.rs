//! Every extension's local history (`pm_ext_history`), kept on one background
//! thread per profile. Its first pass gives every extension without history
//! its first version exactly as it is; from then on it records each edit the
//! person saves (in any editor) as their version. The backups older releases
//! kept in `agent-change-history` are left as they are (storage maintenance
//! ages them out). Agents, the Store and Powermove record their own versions
//! where they write. Settings › Extensions shows an extension's versions
//! ([`versions`]) and puts one back ([`restore`]) as a new version.
//! A second thread links, once, each Store install and published extension
//! whose history doesn't know its Store release yet (made before installs
//! and publishes went through Git).
use async_channel::{Receiver, Sender};
use pm_ext_history::{
    Author, History,
    registry::{self, Registry},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{LazyLock, Mutex},
    time::{Duration, Instant},
};

/// How often saved edits are looked for (a metadata walk, no file reads).
const POLL: Duration = Duration::from_secs(3);
/// How often extensions not yet linked to their Store release are looked for.
const LINK_POLL: Duration = Duration::from_secs(30);
/// How long a folder that couldn't be recorded (too large, unreadable, a
/// damaged history) waits before it is read again, unless it changes.
const RETRY: Duration = Duration::from_secs(10 * 60);
/// The longest a release that keeps failing to link waits between tries (it
/// may never link: the Store removed it).
const LONGEST: Duration = Duration::from_secs(24 * 60 * 60);
const EDITED: &str = "Edited on this Mac";

/// Hears that extensions were edited here, once their edits are recorded.
static EDITS: LazyLock<(Sender<()>, Receiver<()>)> = LazyLock::new(|| async_channel::bounded(1));
pub(crate) fn edits() -> Receiver<()> {
    EDITS.1.clone()
}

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
            #[cfg(target_os = "macos")]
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
            #[cfg(target_os = "macos")]
            unsafe {
                libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_UTILITY, 0);
            }
            let roots = crate::extensions::roots(&profile);
            let history = History::new(&profile);
            let (mut seen, mut failed) = (BTreeMap::new(), BTreeMap::new());
            loop {
                pm_ext_history::quietly(|| keep(&history, &roots, &mut seen, &mut failed));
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
) {
    let folders = pm_ext_history::folders(roots);
    let profile = history.root().parent().unwrap_or(Path::new("")).to_owned();
    // By name: the Library's its id, any other its history's, which an id
    // can't be.
    let outside = registry::outside_folders(&profile)
        .into_iter()
        .map(|(id, folder)| (pm_ext_history::key(&folder, &id), id, folder));
    let all: Vec<_> = (folders.iter())
        .map(|(id, folder)| (id.clone(), id.clone(), folder.clone()))
        .chain(outside)
        .collect();
    let here: BTreeSet<_> = all.iter().map(|(name, ..)| name.clone()).collect();
    seen.retain(|name, _| here.contains(name));
    failed.retain(|name, _| here.contains(name));
    for (name, id, folder) in all {
        let stamp = pm_ext_history::stamp(&folder);
        if seen.get(&name) == Some(&stamp) {
            continue;
        }
        if failed
            .get(&name)
            .is_some_and(|(at, when)| *at == stamp && when.elapsed() < RETRY)
        {
            continue;
        }
        let Ok(guard) = history.lock() else {
            continue;
        };
        // Read under the lock: the folder may have been replaced meanwhile.
        let key = pm_ext_history::key(&folder, &id);
        if history.head(&key).is_ok_and(|head| head.is_none()) {
            relink_renamed(history, &guard, &folders, &profile, &key, &folder);
        }
        if history.record_folder(&key, &folder).is_ok() {
            failed.remove(&name);
            if seen.insert(name, stamp).is_some() {
                // One that waits already will do.
                let _ = EDITS.0.try_send(());
            }
        } else {
            failed.insert(name, (stamp, Instant::now()));
        }
    }
}

/// A local extension renamed (folder and id) keeps its history: a new local
/// history `key` continues the one local history whose extension is gone
/// and whose newest version is these files but for manifest.json, and is the
/// same extension to the projects that use it.
fn relink_renamed(
    history: &History,
    held: &pm_ext_history::Lock,
    folders: &BTreeMap<String, PathBuf>,
    profile: &Path,
    key: &str,
    folder: &Path,
) {
    if !key.starts_with("local~") {
        return;
    }
    let Ok(mut now) = pm_ext_history::read_folder(folder) else {
        return;
    };
    now.remove("manifest.json");
    let same = |from: &String| {
        let gone = from
            .strip_prefix("local~")
            .is_some_and(|id| !folders.contains_key(id));
        gone && history.head(from).ok().flatten().is_some_and(|head| {
            history.files(from, head.tree).is_ok_and(|mut files| {
                files.remove("manifest.json");
                files == now
            })
        })
    };
    let from: Vec<String> = history.keys().into_iter().filter(same).collect();
    if let [from] = from.as_slice()
        && history.relink(held, from, key).is_ok()
        && let Some(id) = from.strip_prefix("local~")
    {
        let _ = Registry::change(profile, held, |r| {
            r.renamed(&folder.with_file_name(id), folder);
            Ok(())
        });
    }
}

/// Releases already linked (or with nothing to link) and those waiting to
/// try again, by extension, listing and release: a later install or
/// publish of the same extension is linked in its turn.
#[derive(Default)]
struct Links {
    done: BTreeSet<(String, String, String)>,
    waiting: BTreeMap<(String, String, String), (Instant, Duration)>,
}
/// How long a release waits after another failed try: twice the last wait.
fn next_wait(last: Option<Duration>) -> Duration {
    last.map_or(RETRY, |last| (last * 2).min(LONGEST))
}
/// Links each extension whose history doesn't know its Store release yet
/// (`store_install::link_release`): a Store install by its marker, one this
/// Mac published by its provenance. Each release is looked at once; one that
/// failed (offline, the Store can't send it yet) waits `RETRY`, then twice
/// as long each time: every try is a request the Store's database wakes for.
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
                .is_some_and(|(at, wait)| at.elapsed() < *wait)
        {
            continue;
        }
        match pm_compat_runner::store_install::link_release(origin, profile, &id, published) {
            Ok(_) => {
                links.waiting.remove(&which);
                links.done.insert(which);
            }
            Err(_) => {
                let last = links.waiting.get(&which).map(|(_, wait)| *wait);
                links.waiting.insert(which, (Instant::now(), next_wait(last)));
            }
        }
    }
}

/// How many versions Settings › Extensions › History lists.
const SHOWN: usize = 100;
/// The folder was saved while a version was being restored.
const SAVED_MEANWHILE: &str = "The extension was saved while it was being restored.";
const RESTORE_FAILED: &str = "That version couldn’t be restored. Try again.";

/// The newest of the release numbers that name one version.
fn newest(releases: &BTreeSet<String>) -> Option<&String> {
    releases.iter().max_by_key(|release| {
        release
            .split(['.', '-', '+'])
            .map(|part| part.parse::<u64>().unwrap_or(0))
            .collect::<Vec<_>>()
    })
}
/// What restoring `chosen` is called in History: the release it is, else
/// when it was made. Never the title of the version restored, so titles
/// don't nest.
fn restored_title(history: &History, key: &str, chosen: &pm_ext_history::Version) -> String {
    let releases = history.release_trees(key).unwrap_or_default();
    match releases.get(&chosen.tree).and_then(newest) {
        Some(release) => format!("Restored {release}"),
        None => format!("Restored the version from {}", date_text(chosen.time)),
    }
}
/// A moment as the system writes a date and time ("Dec 21, 2026 at 5:50 AM").
#[cfg(target_os = "macos")]
fn date_text(seconds: i64) -> String {
    use objc2_foundation::{NSDate, NSDateFormatter, NSDateFormatterStyle};
    let formatter = NSDateFormatter::new();
    formatter.setDateStyle(NSDateFormatterStyle::MediumStyle);
    formatter.setTimeStyle(NSDateFormatterStyle::ShortStyle);
    formatter
        .stringFromDate(&NSDate::dateWithTimeIntervalSince1970(seconds as f64))
        .to_string()
}
#[cfg(target_os = "linux")]
fn date_text(seconds: i64) -> String {
    use crate::platform::{Date, date};
    date(Date::DateTime, seconds)
}

pub(crate) fn folder(profile: &Path, id: &str) -> Option<PathBuf> {
    pm_ext_history::folders(&crate::extensions::roots(profile)).remove(id)
}

/// What a version is said to be when nothing here says who brought it: a
/// workspace's own commits name nobody, and no time.
pub(crate) const FROM_A_WORKSPACE: &str = "From a workspace";
/// The versions of `log` that changed files. What a workspace's own commit
/// holds is listed as the version that brought it here, which does say who
/// and when.
pub(crate) fn that_changed<'a>(
    history: &'a History,
    key: &'a str,
    log: &'a [pm_ext_history::Version],
) -> impl Iterator<Item = &'a pm_ext_history::Version> {
    let unchanged = |version: &pm_ext_history::Version| {
        version
            .parent
            .and_then(|parent| history.version(key, parent).ok())
            .is_some_and(|parent| parent.tree == version.tree && parent.time != 0)
    };
    let brought = |version: &pm_ext_history::Version| {
        version.time == 0 && log.iter().any(|x| x.parent == Some(version.id) && x.tree == version.tree)
    };
    log.iter().filter(move |version| !unchanged(version) && !brought(version))
}

/// Extension `id`'s versions, newest first, for Settings › Extensions ›
/// History: what each was, who made it and when (milliseconds), and the
/// release whose files it is. A version that changed no files (a link to the
/// Store's own past) isn't one to list.
pub(crate) fn versions(profile: &Path, id: &str) -> serde_json::Value {
    let Some(folder) = folder(profile, id) else {
        return serde_json::json!([]);
    };
    let history = History::new(profile);
    let key = pm_ext_history::key(&folder, id);
    let releases = history.release_trees(&key).unwrap_or_default();
    let log = history.log(&key, SHOWN).unwrap_or_default();
    that_changed(&history, &key, &log)
        .enumerate()
        .map(|(at, version)| {
            let names = releases.get(&version.tree);
            // A publisher's release reads as one, never by its commit line
            // (`handle/id 1.0.0`).
            let summary = match names.and_then(newest) {
                Some(release) if !version.local => format!("Released {release}"),
                _ if version.time == 0 => FROM_A_WORKSPACE.to_owned(),
                // The histories say "this Mac" wherever they are written.
                _ => version.message.lines().next().unwrap_or_default().replace("this Mac", pm_kernel::error::HERE),
            };
            serde_json::json!({
                "id": version.id.to_string(),
                "summary": summary,
                "author": if version.time == 0 { "" } else { &version.author },
                "at": version.time.saturating_mul(1000),
                "releases": names.cloned().unwrap_or_default(),
                "current": at == 0,
                // A deletion: listed, but there's nothing to restore.
                "deleted": history.files(&key, version.tree).is_ok_and(|files| files.is_empty()),
            })
        })
        .collect()
}

/// The access Store install `id`'s files as they are now ask for that the
/// person hasn't allowed (permission names): it waits for their OK.
pub(crate) fn waiting(
    profile: &Path,
    kernel: &dyn pm_compat_runner::StoreAuthority,
    id: &str,
) -> Vec<String> {
    let folder = profile.join("extensions").join(id);
    pm_compat_runner::discovery::scan(&[profile.join("extensions")])
        .into_iter()
        .find(|found| found.id == id && found.directory == folder)
        .map(|found| pm_compat_runner::store_install::waiting(kernel, &found))
        .unwrap_or_default()
}
/// The manifest.json of version `version` of extension `id`.
fn manifest_of(profile: &Path, id: &str, version: &str) -> Option<Vec<u8>> {
    let folder = folder(profile, id)?;
    let history = History::new(profile);
    let key = pm_ext_history::key(&folder, id);
    let wanted = pm_ext_history::ObjectId::from_hex(version.as_bytes()).ok()?;
    let tree = history.version(&key, wanted).ok()?.tree;
    Some(history.files(&key, tree).ok()?.remove("manifest.json")?.data)
}
/// The access restoring version `version` of Store install `id` asks the
/// person for (permission names): what it declares that they haven't
/// decided on. Empty for a local extension.
pub(crate) fn restore_asks(
    profile: &Path,
    kernel: &dyn pm_compat_runner::StoreAuthority,
    id: &str,
    version: &str,
) -> Vec<String> {
    manifest_of(profile, id, version)
        .map(|manifest| pm_compat_runner::store_install::restore_asks(kernel, id, &manifest))
        .unwrap_or_default()
}

/// Puts version `version` of extension `id` back as its newest version. The
/// files as they are first become a version of their own, so nothing is
/// lost; the folder is swapped whole through the journaled write, keeping
/// what History leaves out, and a save made meanwhile is kept and the
/// restore tried again. `approved`: what the person allowed of what it asks
/// ([`restore_asks`]), saved once it is back.
pub(crate) fn restore(
    profile: &Path,
    kernel: &dyn pm_compat_runner::StoreAuthority,
    id: &str,
    version: &str,
    approved: &[String],
) -> Result<(), String> {
    use pm_compat_runner::ext_write::{self, After, Commit, Version, Who};
    use pm_compat_runner::store_install::said;
    let failed = |e: pm_ext_history::Error| e.0;
    let folder = folder(profile, id).ok_or("This extension’s folder can’t be found.")?;
    let root = folder
        .parent()
        .ok_or("This extension’s folder can’t be found.")?;
    let wanted = pm_ext_history::ObjectId::from_hex(version.as_bytes())
        .map_err(|_| "That version isn’t in this extension’s history.")?;
    let history = History::new(profile);
    let held = history.lock().map_err(failed)?;
    // Read under the lock, and the folder's again before each try: a folder
    // replaced meanwhile is another extension's history.
    let key = pm_ext_history::key(&folder, id);
    let chosen = history
        .version(&key, wanted)
        .map_err(|_| "That version isn’t in this extension’s history.")?;
    // Only a version that is this extension: never a deletion, or files
    // that would be found as no extension or another one.
    let whole = history
        .files(&key, chosen.tree)
        .ok()
        .and_then(|mut files| files.remove("manifest.json"))
        .and_then(|manifest| serde_json::from_slice::<serde_json::Value>(&manifest.data).ok())
        .is_some_and(|manifest| manifest["id"] == id);
    if !whole {
        return Err("That version can’t be restored: it isn’t a whole extension.".into());
    }
    for _ in 0..3 {
        if pm_ext_history::key(&folder, id) != key {
            return Err("This extension changed while it was being restored. Try again.".into());
        }
        history
            .record(&key, &folder, &Author::person(None), EDITED)
            .map_err(failed)?;
        let head = history
            .head(&key)
            .map_err(failed)?
            .ok_or("This extension has no history.")?;
        if head.tree == chosen.tree {
            return Ok(());
        }
        let fill = |staging: &Path| -> std::io::Result<()> {
            let other = |e: pm_ext_history::Error| std::io::Error::other(e.0);
            history
                .write_tree(&key, chosen.tree, staging)
                .map_err(other)?;
            pm_ext_history::carry_untracked(&folder, staging).map_err(other)?;
            let marker = folder.join(pm_ext_history::STORE_MARKER);
            if marker.is_file() {
                std::fs::copy(&marker, staging.join(pm_ext_history::STORE_MARKER))?;
            }
            Ok(())
        };
        let after = After {
            key: key.clone(),
            version: Some(Version::Folder {
                who: Who::Person,
                message: restored_title(&history, &key, &chosen),
                always: true,
            }),
            ..After::default()
        };
        let write = ext_write::stage(
            &history,
            &held,
            root,
            id,
            Commit::Swap,
            Some(&fill),
            Some(after),
        )
        .map_err(|e| said(ext_write::unchanged(e), RESTORE_FAILED))?;
        // The folder replaced must be the one just recorded.
        let unchanged = |replaced: Option<&Path>| -> pm_runtime_v8::Result<()> {
            let now = replaced
                .and_then(|f| pm_ext_history::read_folder(f).ok())
                .and_then(|files| history.store(&key, &folder, &files).ok());
            if now == Some(head.tree) {
                Ok(())
            } else {
                Err(pm_runtime_v8::Error::Host(SAVED_MEANWHILE.into()))
            }
        };
        match write.complete(&held, unchanged) {
            Ok(_) => {
                // What the person allowed for it when they chose it, before
                // it starts again.
                if !approved.is_empty()
                    && let Some(manifest) = history
                        .files(&key, chosen.tree)
                        .ok()
                        .and_then(|mut files| files.remove("manifest.json"))
                {
                    pm_compat_runner::store_install::allow_restored(kernel, id, &manifest.data, approved)
                        .map_err(|_| "Its access couldn’t be saved. Restore it again.")?;
                }
                pm_compat_runner::host::reload_all(id);
                return Ok(());
            }
            Err(pm_runtime_v8::Error::Host(message)) if message == SAVED_MEANWHILE => continue,
            Err(error) => return Err(said(error, RESTORE_FAILED)),
        }
    }
    Err("The extension kept changing while it was being restored. Try again.".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    const FIRST: &str = "History started";
    use std::fs;
    fn kernel() -> std::sync::Mutex<pm_kernel::Kernel> {
        std::sync::Mutex::new(pm_kernel::Kernel::new(pm_kernel::KernelConfig::default()))
    }

    /// A release the Store removed never links: asked for every 10 minutes by
    /// one open app, it kept the Store's database awake all day.
    #[test]
    fn a_release_that_never_links_is_asked_for_less_and_less() {
        let (mut wait, mut spent, mut tries) = (None, Duration::ZERO, 0);
        while spent < Duration::from_secs(7 * 24 * 60 * 60) {
            let next = next_wait(wait);
            assert!(next >= RETRY && next <= LONGEST);
            (wait, spent, tries) = (Some(next), spent + next, tries + 1);
        }
        assert!(tries < 16, "{tries}");
        assert_eq!(wait, Some(LONGEST));
    }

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
        let mut seen = BTreeMap::new();
        keep(&history, &roots, &mut seen, &mut BTreeMap::new());
        keep(&history, &roots, &mut seen, &mut BTreeMap::new());
        assert_eq!(history.log("local~tool", 10).unwrap().len(), 1);
        fs::write(tool.join("index.ts"), "export {}").unwrap();
        keep(&history, &roots, &mut seen, &mut BTreeMap::new());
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
        let roots = crate::extensions::roots(profile.path());
        keep(&History::new(profile.path()), &roots, &mut BTreeMap::new(), &mut BTreeMap::new());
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
        let mut seen = BTreeMap::new();
        keep(&history, &roots, &mut seen, &mut BTreeMap::new());
        assert!(seen.is_empty());
        fs::write(&config, good).unwrap();
        keep(&history, &roots, &mut seen, &mut BTreeMap::new());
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
        let (mut seen, mut failed) = (BTreeMap::new(), BTreeMap::new());
        keep(&history, &roots, &mut seen, &mut failed);
        assert!(failed.contains_key("tool"));
        // Repaired, but unchanged and inside the wait: not read again yet.
        fs::write(&config, &good).unwrap();
        keep(&history, &roots, &mut seen, &mut failed);
        assert!(seen.is_empty());
        // A save is taken up at once.
        fs::write(tool.join("index.ts"), "cc").unwrap();
        keep(&history, &roots, &mut seen, &mut failed);
        assert!(failed.is_empty());
        assert_eq!(history.head("local~tool").unwrap().unwrap().message, EDITED);
    }

    /// Final review 13: a deletion is recorded in its own history only, is
    /// listed as one, and is never restored over the folder.
    #[test]
    fn a_deletion_is_listed_but_never_restored_and_stays_in_its_history() {
        use pm_compat_runner::ext_write::{self, After, Commit, Version, Who};
        let profile = tempfile::tempdir().unwrap();
        let root = profile.path().join("extensions");
        let tool = root.join("tool");
        fs::create_dir_all(&tool).unwrap();
        fs::write(tool.join("manifest.json"), r#"{"id":"tool"}"#).unwrap();
        let history = History::new(profile.path());
        let held = history.lock().unwrap();
        history.record("local~tool", &tool, &Author::app(), FIRST).unwrap();
        // Another history sharing the id (an earlier Store install).
        history.record("store-r~tool", &tool, &Author::app(), FIRST).unwrap();
        let after = After {
            key: "local~tool".into(),
            version: Some(Version::Folder { who: Who::Person, message: "Deleted".into(), always: true }),
            ..After::default()
        };
        let write = ext_write::stage(&history, &held, &root, "tool", Commit::Removed, None, Some(after)).unwrap();
        let _ = write.complete(&held, |_| Ok(())).unwrap();
        drop(held);
        assert_eq!(history.head("store-r~tool").unwrap().unwrap().message, FIRST);
        let deleted = history.head("local~tool").unwrap().unwrap();
        assert_eq!(deleted.message, "Deleted");
        // Installed again: the deletion is in its History, and can't come back.
        fs::create_dir_all(&tool).unwrap();
        fs::write(tool.join("manifest.json"), r#"{"id":"tool"}"#).unwrap();
        let listed = versions(profile.path(), "tool");
        let entry = listed.as_array().unwrap().iter().find(|v| v["id"] == deleted.id.to_string()).unwrap();
        assert_eq!(entry["deleted"], true);
        let refused = restore(profile.path(), &kernel(), "tool", &deleted.id.to_string(), &[]);
        assert!(refused.unwrap_err().contains("isn’t a whole extension"));
        assert!(tool.join("manifest.json").is_file());
    }

    /// Final review 18: a local extension renamed (folder and id) keeps
    /// its History.
    #[test]
    fn a_renamed_local_extension_keeps_its_history() {
        let profile = tempfile::tempdir().unwrap();
        let roots = vec![profile.path().join("extensions")];
        let tool = roots[0].join("tool");
        fs::create_dir_all(&tool).unwrap();
        fs::write(tool.join("manifest.json"), r#"{"id":"tool"}"#).unwrap();
        fs::write(tool.join("index.ts"), "one").unwrap();
        let history = History::new(profile.path());
        let mut pass = || {
            keep(&history, &roots, &mut BTreeMap::new(), &mut BTreeMap::new())
        };
        pass();
        let cloud_id = {
            let held = history.lock().unwrap();
            Registry::change(profile.path(), &held, |r| r.record(&tool)).unwrap()
        };
        fs::write(tool.join("index.ts"), "two").unwrap();
        pass();
        let renamed = roots[0].join("better-tool");
        fs::rename(&tool, &renamed).unwrap();
        fs::write(renamed.join("manifest.json"), r#"{"id":"better-tool"}"#).unwrap();
        pass();
        let listed = versions(profile.path(), "better-tool");
        assert_eq!(listed.as_array().unwrap().len(), 3, "{listed}");
        assert!(history.head("local~tool").unwrap().is_none());
        // To the projects that use it, it is the same extension.
        let found = Registry::read(profile.path()).unwrap().find(&renamed);
        assert_eq!(found.map(|f| f.cloud_id), cloud_id);
    }

    /// A team's extension and a project's own copy each keep a history of
    /// their own, apart from the Library's of the same id.
    #[test]
    fn extensions_outside_the_library_are_recorded_apart() {
        let profile = tempfile::tempdir().unwrap();
        let roots = crate::extensions::roots(profile.path());
        let history = History::new(profile.path());
        let id = "ext_00000000-0000-4000-8000-000000000001";
        let folders = {
            let held = history.lock().unwrap();
            Registry::change(profile.path(), &held, |r| {
                Ok([roots[1].join("glow"), r.put_team("w", id, "glow")?, r.put_copy("p", id, "glow", None)?])
            })
            .unwrap()
        };
        for (at, folder) in folders.iter().enumerate() {
            fs::create_dir_all(folder).unwrap();
            fs::write(folder.join("index.ts"), at.to_string()).unwrap();
        }
        let (mut seen, mut failed) = (BTreeMap::new(), BTreeMap::new());
        let mut pass = || keep(&history, &roots, &mut seen, &mut failed);
        pass();
        fs::write(folders[1].join("index.ts"), "team edit").unwrap();
        pass();
        let versions = |key: &str| history.log(key, 9).unwrap().len();
        assert_eq!(versions("local~glow"), 1);
        assert_eq!(versions(&format!("team.w.{id}~glow")), 2);
        assert_eq!(versions(&format!("p.{id}~glow")), 1);
    }

    #[test]
    fn quietly_keeps_a_panic_away_from_the_change() {
        assert_eq!(pm_ext_history::quietly(|| 1), Some(1));
        assert_eq!(
            pm_ext_history::quietly(|| -> u8 { panic!("history") }),
            None
        );
    }

    /// A publisher's release reads as the release it is, never by its
    /// commit line (`handle/id 1.1.0`); what this Mac wrote keeps its title.
    #[test]
    fn a_publishers_release_reads_as_released() {
        let profile = tempfile::tempdir().unwrap();
        let tool = profile.path().join("extensions/tool");
        fs::create_dir_all(&tool).unwrap();
        fs::write(tool.join("manifest.json"), r#"{"id":"tool"}"#).unwrap();
        let history = History::new(profile.path());
        let _held = history.lock().unwrap();
        let mara = Author { name: "mara".into(), email: "mara@store.example".into() };
        history.record("local~tool", &tool, &mara, "mara/tool 1.0.0").unwrap();
        let release = history.head("local~tool").unwrap().unwrap().id;
        history.set_tag("local~tool", "1.0.0", release).unwrap();
        fs::write(tool.join("index.ts"), "edit").unwrap();
        history.record("local~tool", &tool, &Author::person(None), EDITED).unwrap();
        let listed = versions(profile.path(), "tool");
        assert_eq!(listed[0]["summary"], EDITED.replace("this Mac", pm_kernel::error::HERE));
        assert_eq!(listed[1]["summary"], "Released 1.0.0");
        assert_eq!(listed[1]["author"], "mara");
    }

    /// A workspace's own commits say neither who made them nor when: what is
    /// listed is the pull that brought one, never a day in 1970.
    #[test]
    fn a_version_that_came_from_a_workspace_is_listed_once_with_who_and_when() {
        let profile = tempfile::tempdir().unwrap();
        let tool = profile.path().join("extensions/tool");
        fs::create_dir_all(&tool).unwrap();
        fs::write(tool.join("manifest.json"), r#"{"id":"tool"}"#).unwrap();
        let history = History::new(profile.path());
        let held = history.lock().unwrap();
        let key = pm_ext_history::key(&tool, "tool");
        let tree = history.store(&key, &tool, &pm_ext_history::read_folder(&tool).unwrap()).unwrap();
        let line = history.follow_tree(&held, &key, "team", &[], tree, None).unwrap();
        let kit = Author { name: "kit".into(), email: "kit@studio.example".into() };
        history.commit_with_parents(&key, tree, &[line], &kit, "Pulled").unwrap();
        let listed = versions(profile.path(), "tool");
        assert_eq!(listed.as_array().unwrap().len(), 1, "{listed}");
        assert_eq!((&listed[0]["summary"], &listed[0]["author"]), (&"Pulled".into(), &"kit".into()));
        assert_ne!(listed[0]["at"], 0);
    }

    /// Restore puts an earlier version back as the newest one. The files as
    /// they were (an edit not yet recorded included) stay in History, and what
    /// History leaves out of the folder stays in it.
    #[test]
    fn restore_puts_a_version_back_and_keeps_everything_else() {
        let profile = tempfile::tempdir().unwrap();
        let tool = profile.path().join("extensions/tool");
        fs::create_dir_all(tool.join("node_modules/dep")).unwrap();
        fs::write(tool.join("node_modules/dep/index.js"), "dep").unwrap();
        fs::write(tool.join("manifest.json"), r#"{"id":"tool"}"#).unwrap();
        fs::write(tool.join("index.ts"), "one").unwrap();
        let history = History::new(profile.path());
        let (app, you) = (Author::app(), Author::person(None));
        let first = {
            let _held = history.lock().unwrap();
            history.record("local~tool", &tool, &app, FIRST).unwrap();
            history
                .set_tag(
                    "local~tool",
                    "1.0.0",
                    history.head("local~tool").unwrap().unwrap().id,
                )
                .unwrap();
            fs::write(tool.join("index.ts"), "two").unwrap();
            history.record("local~tool", &tool, &you, EDITED).unwrap();
            // A release made here from these files, and a link that
            // changes no files.
            let edited = history.head("local~tool").unwrap().unwrap();
            history
                .set_release_here("local~tool", "1.1.0", edited.id)
                .unwrap();
            history
                .commit_with_parents("local~tool", edited.tree, &[edited.id], &app, "Linked")
                .unwrap();
            history.log("local~tool", 10).unwrap()[2].id
        };
        // An edit the keeper hasn't recorded yet.
        fs::write(tool.join("index.ts"), "three").unwrap();

        let listed = versions(profile.path(), "tool");
        assert_eq!(listed.as_array().unwrap().len(), 2);
        assert_eq!(listed[0]["current"], true);
        assert_eq!(listed[0]["summary"], EDITED.replace("this Mac", pm_kernel::error::HERE));
        assert_eq!(listed[0]["releases"], serde_json::json!(["1.1.0"]));
        assert_eq!(listed[1]["releases"], serde_json::json!(["1.0.0"]));
        assert_eq!(listed[1]["summary"], FIRST);
        assert_eq!(listed[1]["author"], "Powermove");

        restore(profile.path(), &kernel(), "tool", &first.to_string(), &[]).unwrap();
        assert_eq!(fs::read_to_string(tool.join("index.ts")).unwrap(), "one");
        assert_eq!(
            fs::read_to_string(tool.join("node_modules/dep/index.js")).unwrap(),
            "dep"
        );
        let log = history.log("local~tool", 10).unwrap();
        let read = |v: &pm_ext_history::Version| {
            history.files("local~tool", v.tree).unwrap()["index.ts"]
                .data
                .clone()
        };
        assert_eq!(
            log.iter()
                .map(|v| (v.author.as_str(), read(v)))
                .collect::<Vec<_>>(),
            [
                ("You", b"one".to_vec()),
                ("You", b"three".to_vec()),
                ("Powermove", b"two".to_vec()),
                ("You", b"two".to_vec()),
                ("Powermove", b"one".to_vec()),
            ]
        );
        // The release it was, never the title of the version restored.
        assert_eq!(log[0].message.lines().next(), Some("Restored 1.0.0"));
        // A version no release names: when it was made.
        restore(profile.path(), &kernel(), "tool", &log[1].id.to_string(), &[]).unwrap();
        let head = history.head("local~tool").unwrap().unwrap();
        assert!(head.message.starts_with("Restored the version from "), "{}", head.message);
        assert!(!head.message.contains('“'));
        assert!(restore(profile.path(), &kernel(), "tool", &"0".repeat(40), &[]).is_err());
    }
}
