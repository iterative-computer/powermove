use super::{content_named, retention::*};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

pub(super) const RECEIPT: &str = "storage-maintenance-v1.json";
const CACHE_FOLDERS: &[&str] = &[
    "media-cache/objects",
    "media-cache/media-thumbnails",
    "media-cache/panel-covers-v1",
    "caches/thumbnails",
    "caches/last-frame",
    "caches/agent-thumbnails",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Bucket {
    Backups,
    Journals,
    Cache,
    AgentHistory,
    Recovery,
    Migration,
    Codex,
    Claude,
}

pub(super) struct Category {
    pub id: &'static str,
    pub title: &'static str,
    pub detail: &'static str,
    pub paths: &'static [&'static str],
    pub bucket: Bucket,
}

impl Category {
    pub fn limit(&self, cache_limit: u64) -> Option<u64> {
        match self.bucket {
            Bucket::Backups => Some(BACKUP_LIMIT),
            Bucket::Journals => Some(JOURNAL_LIMIT),
            Bucket::Cache => Some(cache_limit),
            Bucket::AgentHistory => Some(HISTORY_LIMIT),
            Bucket::Codex | Bucket::Claude => Some(LOG_LIMIT),
            Bucket::Migration | Bucket::Recovery => None,
        }
    }
}

pub(super) const CATEGORIES: &[Category] = &[
    Category {
        id: "backups",
        title: "Project Backups",
        detail: "Keeps recent versions and at least one backup per project.",
        paths: &["backups"],
        bucket: Bucket::Backups,
    },
    Category {
        id: "journals",
        title: "Edit Recovery",
        detail: "Keeps active edit history and up to seven days of discarded recovery points.",
        paths: &["journals"],
        bucket: Bucket::Journals,
    },
    Category {
        id: "cache",
        title: "Media Cache",
        detail: "Powermove can rebuild these media copies and previews.",
        paths: &[
            "media-cache",
            "caches/thumbnails",
            "caches/last-frame",
            "caches/agent-thumbnails",
            "Media Storage/Proxies/store",
            "Media Storage/Optimized/store",
        ],
        bucket: Bucket::Cache,
    },
    Category {
        id: "agent-history",
        title: "Agent Run History",
        detail: "Expires old run data while keeping saved files and exports.",
        paths: &[
            "mcp-runs",
            "mcp-archives",
            "Agent Change History",
            "agent-change-history",
        ],
        bucket: Bucket::AgentHistory,
    },
    Category {
        id: "recovery",
        title: "Recovery Files",
        detail: "Keeps recovered projects and retires expired temporary files.",
        paths: &["recovery-files"],
        bucket: Bucket::Recovery,
    },
    Category {
        id: "migration",
        title: "Migration Snapshots",
        detail: "Finished imports can leave old snapshots. Powermove keeps the ones it still needs.",
        paths: &["first-launch-checkpoint", "first-launch-deltas"],
        bucket: Bucket::Migration,
    },
    Category {
        id: "codex",
        title: "Codex Logs",
        detail: "Rotates old diagnostic logs from Codex.",
        paths: &["codex-runtime/log", "codex-runtime/logs"],
        bucket: Bucket::Codex,
    },
    Category {
        id: "claude",
        title: "Claude Logs",
        detail: "Rotates old diagnostic logs from Claude.",
        paths: &["claude-runtime/debug", "claude-runtime/logs"],
        bucket: Bucket::Claude,
    },
];

/// A media thumbnail's poster, filmstrip, or one of its filmstrip or skim
/// frames (`media_thumbs`): `<digest>` then nothing, `-strip`, `-f<n>` or `-s<n>`.
fn media_thumbnail(name: &str) -> bool {
    let Some((digest, part)) = name
        .strip_suffix(".png")
        .and_then(|name| name.split_at_checked(32))
    else {
        return false;
    };
    digest.bytes().all(|byte| byte.is_ascii_hexdigit())
        && (matches!(part, "" | "-strip")
            || part
                .strip_prefix("-f")
                .or_else(|| part.strip_prefix("-s"))
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|byte| byte.is_ascii_digit())))
}

fn cached_file(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    let stemmed = |length| {
        name.strip_suffix(".png").is_some_and(|name| {
            name.len() == length && name.bytes().all(|byte| byte.is_ascii_hexdigit())
        })
    };
    match path
        .parent()
        .and_then(Path::file_name)
        .and_then(|name| name.to_str())
    {
        Some("objects") => content_named(name),
        Some("agent-thumbnails") => stemmed(32),
        Some("media-thumbnails") => media_thumbnail(name),
        Some("panel-covers-v1") => stemmed(64),
        Some("thumbnails" | "last-frame") if name.ends_with(".png") => {
            let stamp = path.with_extension("stamp");
            if !fs::symlink_metadata(&stamp).is_ok_and(|meta| meta.is_file() && meta.len() <= 2048)
            {
                return false;
            }
            fs::read_to_string(stamp).is_ok_and(|text| {
                let mut lines = text.lines();
                lines.next().is_some_and(|line| line.parse::<i64>().is_ok())
                    && lines.next().is_some_and(|line| line.parse::<f64>().is_ok())
                    && lines.next().is_some_and(|line| {
                        line.rsplit_once(" posters ")
                            .is_some_and(|(_, version)| version.parse::<u32>().is_ok())
                    })
            })
        }
        _ => false,
    }
}

fn stale_proxy_temp(path: &Path, now: SystemTime) -> bool {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    let Some(suffix) = name.strip_prefix(".tmp") else {
        return false;
    };
    if suffix.len() != 6 || !suffix.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return false;
    }
    File::read(path.to_path_buf()).is_some_and(|file| file.age(now) >= Duration::from_secs(300))
}

fn clean_cache(
    profile: &Path,
    limit: u64,
    include_orphans: bool,
    pinned: &BTreeSet<PathBuf>,
    now: SystemTime,
    idle: &impl Fn() -> bool,
) -> io::Result<u64> {
    let mut reclaimed: u64 = 0;
    if let Some(root) = owned_dir(profile, "media-cache") {
        reclaimed = crate::media::sweep_cache(&root, idle)?;
    }
    // Sweep orphaned `NamedTempFile` proxy/optimized staging files left behind
    // by interrupted transcodes (always safe after 5 min of inactivity).
    for store in ["Media Storage/Proxies/store", "Media Storage/Optimized/store"] {
        if let Some(root) = owned_dir(profile, store) {
            for entry in children(&root) {
                if !idle() {
                    return Ok(reclaimed);
                }
                let path = entry.path();
                if !pinned.contains(&path)
                    && stale_proxy_temp(&path, now)
                    && let Some(file) = File::read(path)
                    && let Some(bytes) = file.remove()?
                {
                    reclaimed = reclaimed.saturating_add(bytes);
                }
            }
        }
    }
    let reclaimed_by_budget = crate::media::with_idle_cache(|| {
        let mut list = Vec::new();
        // Downloaded for a shared project that is on this Mac: like
        // thumbnails in use, outside the limit.
        let kept = pm_cloud_client::shared::kept_files(profile);
        let kept = |path: &Path| {
            let name = path.file_stem().and_then(|name| name.to_str());
            name.is_some_and(|name| kept.contains(name))
        };
        for folder in CACHE_FOLDERS {
            if let Some(root) = owned_dir(profile, folder) {
                for entry in children(&root) {
                    if !idle() {
                        return Ok(0);
                    }
                    let path = entry.path();
                    // Thumbnails in use are outside the limit: they can't go,
                    // and counting them would push out everything else.
                    if cached_file(&path)
                        && !kept(&path)
                        && !crate::media_thumbs::in_use(&path)
                        && let Some(file) = File::read(path)
                    {
                        list.push(file);
                    }
                }
            }
        }
        let mut proxies = BTreeSet::new();
        for path in crate::pro_media::cleanable_proxies(profile, include_orphans, idle) {
            let Ok(relative) = path.strip_prefix(profile) else {
                continue;
            };
            let Some(parent) = relative.parent().and_then(Path::to_str) else {
                continue;
            };
            let own_hierarchy = [
                "Media Storage/Proxies/store/",
                "Media Storage/Optimized/store/",
            ]
            .iter()
            .any(|prefix| {
                parent.strip_prefix(prefix).is_some_and(|hash| {
                    hash.len() == 2 && hash.bytes().all(|b| b.is_ascii_hexdigit())
                })
            });
            if !own_hierarchy || owned_dir(profile, parent).is_none() || pinned.contains(&path) {
                continue;
            }
            if let Some(file) = File::read(path.clone()) {
                proxies.insert(path);
                list.push(file);
            }
        }
        // Asked again at each file: a project can load its thumbnails meanwhile.
        let keep = |path: &Path| pinned.contains(path) || crate::media_thumbs::in_use(path);
        let freed = prune_files(list, limit, keep, idle)?;
        for path in proxies.into_iter().filter(|path| !path.exists()) {
            if !idle() {
                break;
            }
            if let Some(record) = File::read(path.with_extension("json")) {
                let _ = record.remove()?;
            }
        }
        Ok::<_, io::Error>(freed)
    })?;
    Ok(reclaimed.saturating_add(reclaimed_by_budget))
}

fn clean_logs(
    profile: &Path,
    folders: &[&str],
    limit: u64,
    now: SystemTime,
    idle: &impl Fn() -> bool,
) -> io::Result<u64> {
    let quiet = || idle() && !pm_agents::launch::grants::any_live();
    let mut list = Vec::new();
    for folder in folders {
        if let Some(root) = owned_dir(profile, folder) {
            for entry in children(&root) {
                if !quiet() {
                    return Ok(0);
                }
                let path = entry.path();
                let suffix = path.extension().and_then(|ext| ext.to_str());
                if matches!(suffix, Some("log" | "txt"))
                    && let Some(file) = File::read(path)
                {
                    list.push(file);
                }
            }
        }
    }
    let in_use: BTreeSet<_> = list
        .iter()
        .filter(|file| file.age(now) < Duration::from_secs(300))
        .map(|file| file.path.clone())
        .collect();
    prune_files(list, limit, |path| in_use.contains(path), &quiet)
}

fn is_mcp_run_id(name: &str) -> bool {
    name.strip_prefix("mcp-run").is_some_and(|seed| {
        seed.len() == 7
            && seed
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
    })
}

/// Returns true iff `staged` is a byte-for-byte duplicate of the same relative
/// file inside the profile's installed `extensions/` or `builtin-extensions/`.
fn is_installed_extension_duplicate(profile: &Path, ext_id: &str, rel: &Path, staged: &Path) -> bool {
    let Ok(staged_meta) = fs::symlink_metadata(staged) else {
        return false;
    };
    if !staged_meta.is_file() {
        return false;
    }
    for base in ["extensions", "builtin-extensions"] {
        let Some(ext_root) = owned_dir(profile, &format!("{base}/{ext_id}")) else {
            continue;
        };
        let installed = ext_root.join(rel);
        let Ok(inst_meta) = fs::symlink_metadata(&installed) else {
            continue;
        };
        if !inst_meta.is_file() || inst_meta.len() != staged_meta.len() {
            continue;
        }
        if let (Ok(a), Ok(b)) = (fs::read(staged), fs::read(&installed))
            && a == b
        {
            return true;
        }
    }
    false
}

fn collect_duplicate_staged_extension_files(
    profile: &Path,
    extensions_dir: &Path,
    idle: &impl Fn() -> bool,
    out: &mut Vec<File>,
) {
    for ext_entry in children(extensions_dir) {
        if !idle() {
            return;
        }
        let ext_path = ext_entry.path();
        if !ext_entry.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let ext_name = ext_entry.file_name();
        let Some(ext_id) = ext_name.to_str() else {
            continue;
        };
        if ext_id.is_empty() || ext_id.starts_with('.') {
            continue;
        }
        let mut staged_files = Vec::new();
        files(&ext_path, idle, &mut staged_files, &|_| true);
        for file in staged_files {
            if !idle() {
                return;
            }
            let Ok(rel) = file.path.strip_prefix(&ext_path) else {
                continue;
            };
            if is_installed_extension_duplicate(profile, ext_id, rel, &file.path) {
                out.push(file);
            }
        }
    }
}

/// Generated inputs and bundled API docs in `mcp-runs/` and `mcp-archives/`.
/// Artifacts, downloaded media, and unique user-authored staged extensions
/// remain owned by the person, including in archived workspaces. On manual
/// cleanup, byte-identical duplicate snapshots of already-installed extensions
/// are also reclaimed safely.
fn clean_mcp(
    profile: &Path,
    limit: u64,
    manual: bool,
    now: SystemTime,
    idle: &impl Fn() -> bool,
) -> io::Result<u64> {
    let mut run_times: BTreeMap<String, SystemTime> = BTreeMap::new();
    for root_name in ["mcp-archives", "mcp-runs"] {
        let Some(dir) = owned_dir(profile, root_name) else {
            continue;
        };
        for entry in children(&dir) {
            if !idle() {
                return Ok(0);
            }
            let name = entry.file_name();
            let Some(id) = name.to_str().filter(|n| is_mcp_run_id(n)) else {
                continue;
            };
            let Ok(meta) = fs::symlink_metadata(entry.path()) else {
                continue;
            };
            if !meta.is_dir() {
                continue;
            }
            let Ok(modified) = meta.modified() else {
                continue;
            };
            run_times
                .entry(id.to_owned())
                .and_modify(|existing| {
                    if modified > *existing {
                        *existing = modified;
                    }
                })
                .or_insert(modified);
        }
    }
    let can_clean_dups = manual && !pm_agents::launch::grants::any_live();
    let mut runs = Vec::new();
    for (id, time) in run_times {
        if !idle() {
            return Ok(0);
        }
        if now.duration_since(time).unwrap_or_default() < Duration::from_secs(300) {
            continue;
        }
        let mut run_files = Vec::new();
        for workspace in [
            format!("mcp-runs/{id}"),
            format!("mcp-archives/{id}/workspace"),
        ] {
            if let Some(inputs) = owned_dir(profile, &format!("{workspace}/inputs"))
                && let Some(file) = File::read(inputs.join("powermove-project.json"))
            {
                run_files.push(file);
            }
            if let Some(api) = owned_dir(profile, &format!("{workspace}/api")) {
                files(&api, idle, &mut run_files, &|_| true);
            }
            if can_clean_dups
                && let Some(ext_dir) = owned_dir(profile, &format!("{workspace}/extensions"))
            {
                collect_duplicate_staged_extension_files(profile, &ext_dir, idle, &mut run_files);
            }
        }
        if can_clean_dups
            && let Some(ext_dir) = owned_dir(profile, &format!("mcp-archives/{id}/extensions"))
        {
            collect_duplicate_staged_extension_files(profile, &ext_dir, idle, &mut run_files);
        }
        if !run_files.is_empty() {
            runs.push((time, run_files));
        }
    }
    expire_runs(runs, now, limit, idle)
}

/// Called from the storage worker. A test calling this from the main thread
/// gets a clear error before any profile IO.
#[cfg(test)]
pub(super) fn clean(
    profile: &Path,
    buckets: &BTreeSet<Bucket>,
    cache_limit: u64,
    pinned: &BTreeSet<PathBuf>,
    idle: &impl Fn() -> bool,
) -> anyhow::Result<u64> {
    let freed = clean_with_manual(
        profile,
        buckets,
        &BTreeSet::new(),
        cache_limit,
        pinned,
        idle,
    )?;
    Ok(freed.values().copied().fold(0u64, u64::saturating_add))
}

/// Runs storage cleanup for `buckets`, treating buckets listed in
/// `manual_buckets` as explicit user-requested "Clean Up Now" actions.
/// Returns bytes freed per bucket.
pub(super) fn clean_with_manual(
    profile: &Path,
    buckets: &BTreeSet<Bucket>,
    manual_buckets: &BTreeSet<Bucket>,
    cache_limit: u64,
    pinned: &BTreeSet<PathBuf>,
    idle: &impl Fn() -> bool,
) -> anyhow::Result<BTreeMap<Bucket, u64>> {
    #[cfg(target_os = "macos")]
    anyhow::ensure!(
        objc2::MainThreadMarker::new().is_none(),
        "Storage cleanup needs a worker"
    );
    anyhow::ensure!(
        fs::symlink_metadata(profile).is_ok_and(|meta| meta.is_dir()),
        "Storage cleanup needs a real profile folder"
    );
    let mut freed: BTreeMap<Bucket, u64> = BTreeMap::new();
    let now = SystemTime::now();
    for category in CATEGORIES {
        if !idle() {
            break;
        }
        if !buckets.contains(&category.bucket) {
            continue;
        }
        let manual = manual_buckets.contains(&category.bucket);
        let bytes = match category.bucket {
            Bucket::Backups => pm_kernel::project_io::tidy_backups(
                &profile.join("backups"),
                now,
                if manual { 0 } else { BACKUP_LIMIT },
                idle,
            )?,
            Bucket::Journals => pm_kernel::journal::tidy_discarded(
                &profile.join("journals"),
                now,
                if manual { 0 } else { JOURNAL_LIMIT },
                idle,
            )?,
            Bucket::Cache => clean_cache(
                profile,
                if manual { 0 } else { cache_limit },
                manual,
                pinned,
                now,
                idle,
            )?,
            Bucket::AgentHistory => clean_history(profile, manual, now, idle)?,
            Bucket::Recovery => clean_recovery(profile, manual, now, idle)?,
            Bucket::Migration => {
                if manual {
                    pm_first_launch::later::tidy_superseded_now(profile, now, idle)?
                } else {
                    pm_first_launch::later::tidy_superseded(profile, now, idle)?
                }
            }
            Bucket::Codex | Bucket::Claude => clean_logs(
                profile,
                category.paths,
                if manual { 0 } else { LOG_LIMIT },
                now,
                idle,
            )?,
        };
        freed.insert(category.bucket, bytes);
    }
    Ok(freed)
}

fn clean_history(
    profile: &Path,
    manual: bool,
    now: SystemTime,
    idle: &impl Fn() -> bool,
) -> anyhow::Result<u64> {
    let paths = [
        "mcp-runs",
        "mcp-archives",
        "agent-change-history",
        "Agent Change History",
    ];
    let logical = |parts: &[&str]| {
        let mut found = Vec::new();
        for part in parts {
            if let Some(root) = owned_dir(profile, part) {
                files(&root, idle, &mut found, &|_| true);
            }
        }
        found.iter().map(File::len).sum::<u64>()
    };
    let mcp_limit = if manual {
        0
    } else {
        HISTORY_LIMIT.saturating_sub(logical(&paths[2..]))
    };
    let mut freed = clean_mcp(profile, mcp_limit, manual, now, idle)?;
    for history in &paths[2..] {
        if !idle() {
            break;
        }
        let limit = if manual {
            0
        } else {
            let other: Vec<_> = paths.into_iter().filter(|part| part != history).collect();
            HISTORY_LIMIT.saturating_sub(logical(&other))
        };
        if let Some(root) = owned_dir(profile, history) {
            let versions = pm_ext_history::History::new(profile);
            freed = freed.saturating_add(pm_mcp::extensions::tidy_history(
                &root, &versions, now, limit, idle,
            )?);
        }
    }
    Ok(freed)
}

fn clean_recovery(
    profile: &Path,
    manual: bool,
    now: SystemTime,
    idle: &impl Fn() -> bool,
) -> io::Result<u64> {
    let Some(root) = owned_dir(profile, "recovery-files") else {
        return Ok(0);
    };
    // Published PMVs can be the only backing for a library project or an
    // embedded asset. This pass retires only interrupted atomic staging.
    let min_age = if manual {
        Duration::from_secs(300)
    } else {
        14 * DAY
    };
    let mut freed: u64 = 0;
    for entry in children(&root) {
        if !idle() {
            break;
        }
        let name = entry.file_name();
        if pm_kernel::project_io::is_recovery_stage(&name)
            && let Some(file) = File::read(entry.path())
            && (manual || file.len() == 0)
            && file.age(now) >= min_age
            && let Some(bytes) = file.remove()?
        {
            freed = freed.saturating_add(bytes);
        }
    }
    Ok(freed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::SystemTime;

    #[test]
    fn profile_hygiene_media_cache_leaves_unrecognized_files() {
        let root = tempfile::tempdir().unwrap();
        let thumbnail_dir = root.path().join("caches/thumbnails");
        fs::create_dir_all(&thumbnail_dir).unwrap();
        let authored = thumbnail_dir.join("my-export.png");
        let generated = thumbnail_dir.join("project.png");
        fs::write(&authored, "keep").unwrap();
        fs::write(&generated, "cache").unwrap();
        fs::write(
            generated.with_extension("stamp"),
            "1\n0\nfixture (1) posters 3\n",
        )
        .unwrap();
        clean_cache(
            root.path(),
            0,
            false,
            &BTreeSet::new(),
            SystemTime::now(),
            &|| true,
        )
        .unwrap();
        assert!(authored.is_file());
        assert!(!generated.exists());
    }

    /// A real thumbnail of a new picture, with the other files a video's has.
    fn thumbnail(root: &Path, name: &str) -> (crate::media_thumbs::Item, [PathBuf; 6]) {
        let dir = crate::media::cache_root(root).join("media-thumbnails");
        let path = root.join(format!("{name}.png"));
        image::RgbaImage::new(8, 8).save(&path).unwrap();
        let item = crate::media_thumbs::Item {
            asset: name.into(),
            kind: "image".into(),
            path,
            at: None,
        };
        let (_, poster) = crate::media_thumbs::make(&dir, &item, None).unwrap();
        let digest = poster.file_stem().unwrap().to_str().unwrap().to_owned();
        let files = ["", "-strip", "-f0", "-f7", "-s0", "-s239"].map(|part| {
            let file = dir.join(format!("{digest}{part}.png"));
            fs::write(&file, "picture").unwrap();
            file
        });
        (item, files)
    }

    fn clean_media(root: &Path, limit: u64, idle: &impl Fn() -> bool) {
        let now = SystemTime::now();
        clean_cache(root, limit, true, &BTreeSet::new(), now, idle).unwrap();
    }

    #[test]
    fn media_thumbnail_cleanup_covers_filmstrips_and_skims_but_not_those_in_use() {
        let root = tempfile::tempdir().unwrap();
        let (_, old) = thumbnail(root.path(), "old");
        let (_, in_use) = thumbnail(root.path(), "in-use");
        crate::media_thumbs::let_go(&old[0]);
        let unrelated = [
            "holiday-strip.png",
            "0123456789abcdef-f0.png",
            "0123456789abcdef0123456789abcdef-f.png",
            "0123456789abcdef0123456789abcdef-s1a.png",
            "0123456789abcdef0123456789abcdef-x1.png",
            "0123456789abcdef0123456789abcdef-strip2.png",
            "0123456789abcdef0123456789abcdef-strip.jpg",
            "0123456789abcdef0123456789abcde\u{e9}-f0.png",
        ]
        .map(|name| {
            let path = old[0].with_file_name(name);
            fs::write(&path, "picture").unwrap();
            path
        });
        clean_media(root.path(), 0, &|| true);
        for path in &old {
            assert!(!path.exists(), "{}", path.display());
        }
        for path in in_use.iter().chain(&unrelated) {
            assert!(path.is_file(), "{}", path.display());
        }
    }

    #[test]
    fn media_thumbnails_loaded_during_cleanup_are_kept() {
        let root = tempfile::tempdir().unwrap();
        let (_, old) = thumbnail(root.path(), "old");
        let (item, loaded) = thumbnail(root.path(), "loaded");
        for path in &old {
            let first = SystemTime::now() - Duration::from_secs(600);
            let file = fs::File::options().write(true).open(path).unwrap();
            file.set_modified(first).unwrap();
        }
        crate::media_thumbs::let_go(&old[0]);
        crate::media_thumbs::let_go(&loaded[0]);
        // A project opens once cleanup has started removing files.
        clean_media(root.path(), 0, &|| {
            if old.iter().any(|path| !path.exists()) {
                let dir = loaded[0].parent().unwrap();
                crate::media_thumbs::make(dir, &item, None).unwrap();
            }
            true
        });
        for path in &old {
            assert!(!path.exists(), "{}", path.display());
        }
        for path in &loaded {
            assert!(path.is_file(), "{}", path.display());
        }
    }

    #[test]
    fn media_thumbnails_in_use_do_not_push_other_media_out() {
        let root = tempfile::tempdir().unwrap();
        let (_, in_use) = thumbnail(root.path(), "in-use");
        let objects = crate::media::cache_root(root.path()).join("objects");
        fs::create_dir_all(&objects).unwrap();
        let media = objects.join(format!("{}.mov", "a".repeat(64)));
        fs::write(&media, "media").unwrap();
        let limit = 10;
        assert!(in_use.iter().map(|p| fs::metadata(p).unwrap().len()).sum::<u64>() > limit);
        clean_media(root.path(), limit, &|| true);
        assert!(media.is_file());
        clean_media(root.path(), 0, &|| true);
        assert!(!media.exists());
    }

    #[test]
    fn profile_hygiene_sweeps_stale_proxy_temp_files_only() {
        let root = tempfile::tempdir().unwrap();
        let store = root.path().join("Media Storage/Proxies/store");
        fs::create_dir_all(&store).unwrap();
        let stale = store.join(".tmpAb12Cd");
        let fresh = store.join(".tmpXy98Zw");
        let custom = store.join("keep.mov");
        fs::write(&stale, vec![1u8; 8192]).unwrap();
        fs::write(&fresh, vec![2u8; 8192]).unwrap();
        fs::write(&custom, vec![3u8; 8192]).unwrap();
        let now = SystemTime::now();
        fs::File::open(&stale)
            .unwrap()
            .set_modified(now - Duration::from_secs(600))
            .unwrap();
        clean_cache(
            root.path(),
            CACHE_DEFAULT,
            false,
            &BTreeSet::new(),
            now,
            &|| true,
        )
        .unwrap();
        assert!(!stale.exists(), "stale proxy staging temp should be swept");
        assert!(fresh.is_file(), "fresh in-flight temp must be kept");
        assert!(custom.is_file(), "unrecognized user file must be kept");
    }

    #[test]
    fn profile_hygiene_worker_protects_provider_state_and_linked_paths() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let codex = root.join("codex-runtime");
        fs::create_dir_all(codex.join("log")).unwrap();
        let file = codex.join("log/old.log");
        let log = fs::File::create(&file).unwrap();
        log.set_len(120_000_000).unwrap();
        log.set_modified(SystemTime::now() - DAY).unwrap();
        let account = codex.join("auth.json");
        fs::write(&account, "synthetic account file").unwrap();
        let outside = tempfile::tempdir().unwrap();
        let elsewhere = outside.path().join("anything.log");
        fs::write(&elsewhere, "synthetic file outside the profile").unwrap();
        std::os::unix::fs::symlink(outside.path(), codex.join("logs")).unwrap();
        let selected = BTreeSet::from([Bucket::Codex]);
        let worker_root = root.to_owned();
        std::thread::spawn(move || {
            clean(
                &worker_root,
                &selected,
                CACHE_DEFAULT,
                &BTreeSet::new(),
                &|| true,
            )
            .unwrap()
        })
        .join()
        .unwrap();
        assert!(!file.exists());
        assert!(account.is_file() && elsewhere.is_file());
    }

    #[test]
    fn profile_hygiene_bloated_fixture() {
        let Some(path) = std::env::var_os("PM_HYGIENE_PROFILE") else {
            return;
        };
        let root = PathBuf::from(path);
        assert_eq!(
            fs::read_to_string(root.join(".synthetic-profile")).unwrap(),
            "profile-hygiene fixture v1\n"
        );
        let allocated_before = super::super::used(&root);
        let selected = CATEGORIES.iter().map(|category| category.bucket).collect();
        let worker_root = root.clone();
        let freed = std::thread::spawn(move || {
            let mut kernel = pm_kernel::Kernel::new(Default::default());
            let reply = kernel
                .shell(pm_kernel::session::ShellCall::AttachLibrary {
                    profile: worker_root.clone(),
                    format: pm_kernel::persistence::DiskFormat::V1_2,
                    electron_profile: None,
                })
                .unwrap();
            assert!(matches!(
                reply,
                pm_kernel::session::ShellReply::Library(pm_kernel::locks::OpenDecision::Writable)
            ));
            assert_eq!(
                kernel.state().settings["ext.synthetic-113"]
                    .as_str()
                    .unwrap()
                    .len(),
                1_000_000,
                "legacy settings committed to the store on attach"
            );
            let freed = super::super::worker::reclaim(&worker_root, true, || {
                clean(
                    &worker_root,
                    &selected,
                    CACHE_DEFAULT,
                    &BTreeSet::new(),
                    &|| true,
                )
            })
            .unwrap();
            super::super::worker::record_first(&worker_root, freed).unwrap();
            freed
        })
        .join()
        .unwrap();
        assert!(
            freed <= allocated_before,
            "the receipt cannot exceed allocated bytes in the entire sparse fixture"
        );
        assert!(
            root.join("kernel-state.json").is_file(),
            "held for the Agent storage migration until its marker exists"
        );
        assert!(root.join("kernel-state.applied").is_file());
        assert!(!root.join("kernel-state.json.tmp-w-synthetic").exists());
        for path in [
            "exports/keep.mov",
            "Media Store/keep.mov",
            "Media Storage/Originals/keep.mov",
            "mcp-archives/mcp-run0000219/workspace/artifacts/keep.mov",
            "recovery-files/recovery-embedded.pmv",
            "first-launch-checkpoint/checkpoint.json",
        ] {
            assert!(root.join(path).is_file(), "keeper {path} disappeared");
        }
        assert!(
            !root
                .join(
                    "recovery-files/.recovery-orphan.pmv.50000000-4000-4000-8000-000000000000.tmp"
                )
                .exists()
        );
        assert!(
            root.join("journals/P-editing/s999999999999999999999999-0000000001")
                .is_dir()
        );
        let logical = |stores: &[&str]| {
            let mut tally = Vec::new();
            for store in stores {
                files(&root.join(store), &|| true, &mut tally, &|_| true);
            }
            tally.iter().map(File::len).sum::<u64>()
        };
        assert!(logical(&["backups"]) <= BACKUP_LIMIT);
        assert!(logical(&["journals"]) <= JOURNAL_LIMIT);
        assert!(logical(CACHE_FOLDERS) <= CACHE_DEFAULT);
        assert!(logical(&["mcp-runs", "mcp-archives", "Agent Change History"]) <= HISTORY_LIMIT);
        assert!(logical(&["codex-runtime/log"]) <= LOG_LIMIT);
        assert!(logical(&["claude-runtime/debug"]) <= LOG_LIMIT);
        assert!(
            !root
                .join("first-launch-deltas/aaaaaaaaaaaaaaaa-aaaaaaaaaaaaaaaa-aaaaaaaaaaaaaaaa")
                .exists()
        );
        assert!(root.join("first-launch-deltas/bbbbbbbbbbbbbbbb-bbbbbbbbbbbbbbbb-bbbbbbbbbbbbbbbb/checkpoint.json").is_file());
        assert!(root.join("recovery-files/recovery-orphan.pmv").is_file());
    }

    #[test]
    fn manual_agent_history_cleanup_reclaims_generated_api_and_duplicate_extensions_but_keeps_artifacts_and_edits()
    {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let now = SystemTime::now();
        let old = now - Duration::from_secs(600);

        // Installed extension in profile.
        let installed_ext = root.join("extensions/rotoscope");
        fs::create_dir_all(&installed_ext).unwrap();
        fs::write(installed_ext.join("weights.bin"), vec![7u8; 65_536]).unwrap();

        // Standalone mcp-runs entry (never archived) + archived entry.
        let run = root.join("mcp-runs/mcp-runabc1234");
        fs::create_dir_all(run.join("inputs")).unwrap();
        fs::create_dir_all(run.join("api/v3")).unwrap();
        fs::create_dir_all(run.join("extensions/rotoscope")).unwrap();
        fs::create_dir_all(run.join("artifacts")).unwrap();
        let proj = run.join("inputs/powermove-project.json");
        let builtin = run.join("api/builtin-effects.json");
        let docs = run.join("api/v3/EXTENSIONS.md");
        let dup_ext = run.join("extensions/rotoscope/weights.bin");
        let edited_ext = run.join("extensions/rotoscope/custom.ts");
        let artifact = run.join("artifacts/render.mp4");
        fs::write(&proj, vec![1u8; 32_768]).unwrap();
        fs::write(&builtin, vec![2u8; 32_768]).unwrap();
        let mut perms = fs::metadata(&builtin).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&builtin, perms).unwrap();
        fs::write(&docs, vec![3u8; 16_384]).unwrap();
        fs::write(&dup_ext, vec![7u8; 65_536]).unwrap();
        fs::write(&edited_ext, b"user authored").unwrap();
        fs::write(&artifact, b"user render").unwrap();
        fs::File::open(&run).unwrap().set_modified(old).unwrap();

        let worker_root = root.to_owned();
        let freed = std::thread::spawn(move || {
            let selected = BTreeSet::from([Bucket::AgentHistory]);
            clean_with_manual(
                &worker_root,
                &selected,
                &selected,
                CACHE_DEFAULT,
                &BTreeSet::new(),
                &|| true,
            )
            .unwrap()
        })
        .join()
        .unwrap();

        assert!(freed[&Bucket::AgentHistory] > 0);
        assert!(!proj.exists(), "generated project input should be cleaned");
        assert!(!builtin.exists(), "read-only generated api doc should be cleaned");
        assert!(!docs.exists(), "nested generated api doc should be cleaned");
        assert!(
            !dup_ext.exists(),
            "byte-identical duplicate of installed extension should be cleaned"
        );
        assert!(
            edited_ext.is_file(),
            "unique staged extension file must be preserved"
        );
        assert!(artifact.is_file(), "agent artifact must be preserved");
    }

    #[test]
    fn manual_media_cache_cleanup_reclaims_orphaned_unattached_proxies_but_keeps_attached_and_pinned()
    {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let store = root.join("Media Storage/Proxies/store/ab");
        fs::create_dir_all(&store).unwrap();
        fs::create_dir_all(root.join("Pro Media")).unwrap();

        let orphan = store.join(format!("{:0>64}.mov", "a1"));
        let orphan_json = orphan.with_extension("json");
        let attached = store.join(format!("{:0>64}.mov", "b2"));
        let pinned = store.join(format!("{:0>64}.mov", "c3"));
        fs::write(&orphan, vec![1u8; 32_768]).unwrap();
        fs::write(&orphan_json, b"{}").unwrap();
        fs::write(&attached, vec![2u8; 32_768]).unwrap();
        fs::write(&pinned, vec![3u8; 32_768]).unwrap();

        let index = serde_json::json!({
            "version": 1,
            "stamps": [],
            "contents": {
                "b3:orphan": {
                    "proxy": { "path": orphan, "attached": false }
                },
                "b3:attached": {
                    "proxy": { "path": attached, "attached": true }
                },
                "b3:pinned": {
                    "proxy": { "path": pinned, "attached": false }
                }
            }
        });
        fs::write(
            root.join("Pro Media/index.json"),
            serde_json::to_vec(&index).unwrap(),
        )
        .unwrap();

        let worker_root = root.to_owned();
        let pinned_set = BTreeSet::from([pinned.clone()]);
        let freed = std::thread::spawn(move || {
            let selected = BTreeSet::from([Bucket::Cache]);
            clean_with_manual(
                &worker_root,
                &selected,
                &selected,
                CACHE_DEFAULT,
                &pinned_set,
                &|| true,
            )
            .unwrap()
        })
        .join()
        .unwrap();

        assert!(freed[&Bucket::Cache] > 0);
        assert!(!orphan.exists(), "orphaned unattached proxy should be cleaned");
        assert!(
            !orphan_json.exists(),
            "companion proxy record should be cleaned"
        );
        assert!(attached.is_file(), "attached proxy must be kept");
        assert!(pinned.is_file(), "pinned open-project proxy must be kept");
    }

    #[test]
    fn manual_recovery_cleanup_removes_non_empty_stale_stage_files_only() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let rec = root.join("recovery-files");
        fs::create_dir_all(&rec).unwrap();
        let pmv = rec.join("project.pmv");
        let stale_stage = rec.join(".project.pmv.50000000-4000-4000-8000-000000000000.tmp");
        fs::write(&pmv, vec![1u8; 16_384]).unwrap();
        fs::write(&stale_stage, vec![2u8; 16_384]).unwrap();
        let old = SystemTime::now() - Duration::from_secs(600);
        fs::File::open(&stale_stage)
            .unwrap()
            .set_modified(old)
            .unwrap();

        let worker_root = root.to_owned();
        let freed = std::thread::spawn(move || {
            let selected = BTreeSet::from([Bucket::Recovery]);
            clean_with_manual(
                &worker_root,
                &selected,
                &selected,
                CACHE_DEFAULT,
                &BTreeSet::new(),
                &|| true,
            )
            .unwrap()
        })
        .join()
        .unwrap();

        assert!(freed[&Bucket::Recovery] > 0);
        assert!(!stale_stage.exists());
        assert!(pmv.is_file(), "backing recovery .pmv must never be deleted");
    }
}
