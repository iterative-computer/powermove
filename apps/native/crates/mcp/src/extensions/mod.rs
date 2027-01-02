//! Agent extension authoring, as main's `change-history.ts`, `fork.ts`,
//! `rebase.ts` and `validate-staged-extensions.ts`. An agent edits a private
//! stage; publication checks a snapshot of it that the agent cannot write,
//! puts it in place as one change (the app's one writer of extension folders),
//! and keeps the previous version for Undo. Nothing in a stage runs until it is
//! published.
mod merge;
pub mod parts;
mod scan;
use pm_environment::words::HERE;
pub use merge::merge_text;
pub use scan::scan_extension;

use crate::{Error, Result};
use pm_ext_history::{History, Lock, origin::Origin};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

const MAX_FILES: usize = 4_000;
const MAX_BYTES: u64 = 32 * 1024 * 1024;
const RECORD: &str = "change-set.json";
const SNAPSHOT: &str = ".snapshot-";
/// A change set being published, named after its run once it is in place.
const LANDING: &str = ".landing-";
/// The journal an older app version kept for a publication.
const PENDING: &str = ".pending-";
pub const FORK_BASE: &str = ".forked-from";

/// What the application supplies. Everything here runs on an MCP worker.
pub trait ExtensionHost: Send + Sync {
    /// Folders the app loads extensions from, later ones winning. The last is
    /// the writable user folder that publication promotes into.
    fn roots(&self) -> Vec<PathBuf>;
    /// Folders `project` loads extensions from besides those, later ones
    /// winning: its team's and its own copies. One changed there stays there.
    fn project_roots(&self, _project: &str) -> Vec<PathBuf> {
        vec![]
    }
    /// Whether `project` loads `id` with nothing of this Mac's in its reach,
    /// until someone here says yes to it.
    fn confined(&self, _project: &str, _id: &str) -> bool {
        false
    }
    /// App-owned change history; agent processes never get this path.
    fn history(&self) -> PathBuf;
    /// The shipped built-in extension sources, read-only.
    fn builtins(&self) -> Option<PathBuf>;
    /// Whether a shipped surface is eligible for replacement by a fork.
    fn can_fork_builtin(&self, _id: &str) -> bool {
        true
    }
    /// The frozen manifest parser (apiVersion 1–4), normalized.
    fn manifest(&self, raw: &Value) -> std::result::Result<Value, String>;
    /// Compile with the app's own toolchain and activate in a throwaway
    /// runtime, confined when the draft may not run freely ([`origin`]).
    fn check(&self, draft: &Origin, manifest: &Value) -> std::result::Result<(), String>;
    /// Published: every open window reloads these extensions now.
    fn reload(&self, ids: &[String]);
    /// Activation records for installed extensions in each settled owner.
    fn health(&self) -> Result<Vec<Value>> {
        Err(Error::unavailable("per-window extension activation records"))
    }
    /// The authoring pack written into each agent workspace (`api/`).
    fn api_pack(&self) -> Vec<(String, String)>;
    /// Where extension versions are recorded.
    fn versions(&self) -> History;
    /// The lock every writer of extension folders holds, from its first read
    /// to the end of its write, with anything a crash cut off settled first.
    /// Not re-entrant.
    fn hold(&self) -> Result<Lock>;
    /// Changes extension folders as one: all of them or none,
    /// whatever cuts it off.
    fn replace(&self, held: &Lock, change: Change<'_>) -> Result<()>;
}

/// Extension folders that change together.
pub struct Change<'a> {
    pub folders: Vec<Replaced>,
    /// The agent whose change it is; `None`: the person's.
    pub agent: Option<&'a str>,
    /// A file or folder prepared for the change, and the name it takes when
    /// the change counts. It goes when the change doesn't.
    pub keep: Option<(PathBuf, PathBuf)>,
    /// Refuses the change, undoing it, when the folder an extension had
    /// (`None`: it had none) isn't the one that was read.
    pub unchanged: &'a dyn Fn(&str, Option<&Path>) -> Result<()>,
}
/// One extension of a [`Change`].
pub struct Replaced {
    pub id: String,
    /// The folder it is in; `None`: the writable root.
    pub root: Option<PathBuf>,
    /// The folder its new files are copied from; `None` removes it.
    pub files: Option<PathBuf>,
    /// Where the folder it had goes; `None`: the archive.
    pub displaced: Option<PathBuf>,
    /// What History says of it; `None` says nothing.
    pub message: Option<String>,
}

/// The extensions agents published for interface mods, kept beside the
/// user extensions folder (`<profile>/mod-extensions.json`): the app turns
/// them on and off with the mod that uses them.
pub fn mod_extensions_file(host: &dyn ExtensionHost) -> Option<PathBuf> {
    Some(host.roots().last()?.parent()?.join("mod-extensions.json"))
}
pub fn note_mod_extensions(host: &dyn ExtensionHost, declared: &[Value]) {
    let Some(file) = mod_extensions_file(host) else { return };
    let mut ids: std::collections::BTreeSet<String> = std::fs::read(&file)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    for change in declared {
        let Some(id) = change["id"].as_str() else { continue };
        if change["action"] == "removed" {
            ids.remove(id);
        } else {
            ids.insert(id.to_owned());
        }
    }
    if let Ok(bytes) = serde_json::to_vec_pretty(&ids) {
        let _ = std::fs::write(&file, bytes);
    }
}
/// What History says of a published change.
fn publication(change: &Value, set: &str) -> String {
    let summary = change["summary"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("Changed by an agent");
    format!(
        "{summary}\n\nChange-Set: {set}\nAction: {}\n",
        change["action"].as_str().unwrap_or("updated")
    )
}

pub fn extension_id(s: &str) -> bool {
    (2..=64).contains(&s.len())
        && (s.as_bytes()[0].is_ascii_lowercase() || s.as_bytes()[0].is_ascii_digit())
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}
fn invalid(message: impl Into<String>) -> Error {
    Error::invalid(message)
}
fn unrecorded(error: pm_ext_history::Error) -> Error {
    Error::invalid(error.0)
}

struct Budget {
    files: usize,
    bytes: u64,
}
impl Budget {
    fn take(&mut self, bytes: u64, what: &str) -> Result<()> {
        self.files += 1;
        self.bytes += bytes;
        if self.files > MAX_FILES || self.bytes > MAX_BYTES {
            return Err(invalid(format!("{what} exceeds the safe copy limits.")));
        }
        Ok(())
    }
}
fn sorted(dir: &Path) -> Result<Vec<fs::DirEntry>> {
    let mut entries = fs::read_dir(dir)?.collect::<std::io::Result<Vec<_>>>()?;
    entries.sort_by_key(|e| e.file_name());
    Ok(entries)
}
fn name(entry: &fs::DirEntry) -> Result<String> {
    entry
        .file_name()
        .into_string()
        .map_err(|_| invalid("Extension paths must be UTF-8."))
}
/// Reads a regular file without following a link swapped in since the listing.
fn read_regular(path: &Path, relative: &str, budget: &mut Budget) -> Result<Vec<u8>> {
    let mut file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|e| {
            if e.raw_os_error() == Some(libc::ELOOP) {
                invalid(format!(
                    "Extension contains an unsupported symbolic link: {relative}"
                ))
            } else {
                e.into()
            }
        })?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(invalid(format!(
            "Extension contains an unsupported file: {relative}"
        )));
    }
    budget.take(meta.len(), "Extension source")?;
    let mut data = Vec::with_capacity(meta.len() as usize);
    (&mut file).take(meta.len() + 1).read_to_end(&mut data)?;
    if data.len() as u64 > meta.len() {
        return Err(invalid(format!(
            "Extension staging changed while it was being read: {relative}"
        )));
    }
    Ok(data)
}
/// Files and folders of a tree, links and special files refused.
#[derive(Default, Clone)]
pub struct Tree {
    pub directories: Vec<String>,
    pub files: BTreeMap<String, Vec<u8>>,
}
fn read_tree(root: &Path, skip_top: Option<&str>, budget: &mut Budget) -> Result<Tree> {
    fn walk(
        dir: &Path,
        prefix: &str,
        skip: Option<&str>,
        tree: &mut Tree,
        budget: &mut Budget,
    ) -> Result<()> {
        for entry in sorted(dir)? {
            let name = name(&entry)?;
            if prefix.is_empty() && Some(name.as_str()) == skip {
                continue;
            }
            let relative = if prefix.is_empty() {
                name
            } else {
                format!("{prefix}/{name}")
            };
            let meta = fs::symlink_metadata(entry.path())?;
            if meta.file_type().is_symlink() {
                return Err(invalid(format!(
                    "Extension contains an unsupported symbolic link: {relative}"
                )));
            }
            if meta.is_dir() {
                tree.directories.push(relative.clone());
                walk(&entry.path(), &relative, None, tree, budget)?;
            } else if meta.is_file() {
                let data = read_regular(&entry.path(), &relative, budget)?;
                tree.files.insert(relative, data);
            } else {
                return Err(invalid(format!(
                    "Extension contains an unsupported file: {relative}"
                )));
            }
        }
        Ok(())
    }
    let meta = fs::symlink_metadata(root)?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(invalid("Extension folder is not a regular folder."));
    }
    let mut tree = Tree::default();
    walk(root, "", skip_top, &mut tree, budget)?;
    Ok(tree)
}
fn write_file(path: &Path, data: &[u8]) -> Result<()> {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(data)?;
    Ok(())
}
fn write_tree(dest: &Path, tree: &Tree) -> Result<()> {
    fs::create_dir_all(dest)?;
    for dir in &tree.directories {
        fs::create_dir_all(dest.join(dir))?;
    }
    for (relative, data) in &tree.files {
        let path = dest.join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        write_file(&path, data)?;
    }
    Ok(())
}
/// The Library's bounded source-file inventory, excluding its import receipt.
pub(crate) fn project_tree(source: &Path) -> Result<BTreeMap<String, Vec<u8>>> {
    read_tree(
        source,
        Some(".powermove-project-origin.json"),
        &mut Budget { files: 0, bytes: 0 },
    )
    .map(|tree| tree.files)
}
/// Copies an extension folder, links and special files refused.
pub fn copy_tree(source: &Path, dest: &Path) -> Result<()> {
    let tree = read_tree(source, None, &mut Budget { files: 0, bytes: 0 })?;
    write_tree(dest, &tree)
}
fn tree_hash(root: &Path) -> Result<String> {
    let tree = read_tree(root, None, &mut Budget { files: 0, bytes: 0 })?;
    let mut entries: Vec<(&str, Option<&[u8]>)> = tree
        .directories
        .iter()
        .map(|d| (d.as_str(), None))
        .chain(
            tree.files
                .iter()
                .map(|(p, d)| (p.as_str(), Some(d.as_slice()))),
        )
        .collect();
    entries.sort_by(|a, b| a.0.cmp(b.0));
    let mut hash = Sha256::new();
    for (path, data) in entries {
        match data {
            None => hash.update(format!("d\0{path}\0")),
            Some(data) => {
                hash.update(format!("f\0{path}\0"));
                hash.update(data);
            }
        }
    }
    Ok(format!("{:x}", hash.finalize()))
}
/// Extension folders by id across `roots`, later roots winning.
fn folders(roots: &[PathBuf]) -> BTreeMap<String, PathBuf> {
    let mut out = BTreeMap::new();
    for root in roots {
        for entry in fs::read_dir(root).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let is_dir = fs::symlink_metadata(entry.path()).is_ok_and(|m| m.is_dir());
            if is_dir && extension_id(&name) {
                out.insert(name, entry.path());
            }
        }
    }
    out
}
pub(crate) fn hashes(roots: &[PathBuf]) -> Result<BTreeMap<String, String>> {
    folders(roots)
        .into_iter()
        .map(|(id, dir)| Ok((id, tree_hash(&dir)?)))
        .collect()
}
fn root_hash(map: &BTreeMap<String, String>) -> String {
    let mut hash = Sha256::new();
    for (id, value) in map {
        hash.update(format!("{id}\0{value}\0"));
    }
    format!("{:x}", hash.finalize())
}
fn fresh(prefix: &str) -> String {
    pm_kernel::new_id(prefix)
}
fn now_iso() -> String {
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64);
    let (days, rem) = (ms.div_euclid(86_400_000), ms.rem_euclid(86_400_000));
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        rem / 3_600_000,
        rem / 60_000 % 60,
        rem / 1000 % 60,
        rem % 1000
    )
}

/// Interface mods own only interface-contributing extensions, not creative
/// effects/transitions/layers/media-only packages.
pub fn is_interface_manifest(manifest: &Value) -> bool {
    manifest["replaces"].as_array().is_some_and(|ids| ids.iter().any(|id| {
        id.as_str().is_some_and(|id| {
            !pm_builtins::is_protected_surface(id)
                && (pm_builtins::builtin_panel(id).is_some()
                    || matches!(id, "toolbar" | "status-bar" | "panel-header" | "menu-bar" | "timeline-chrome"))
        })
    }))
        || manifest["contributes"].as_array().is_some_and(|kinds| kinds.iter().any(|kind| {
            matches!(kind.as_str(), Some(
                "themes" | "looks" | "toolbar" | "status" | "statusBar" | "menus"
                | "palette" | "keybindings" | "panelHeaders" | "timelineChrome"
                | "commands" | "panels" | "inspector" | "window"
            ))
        }))
}

/// Whether an extension declares that its view is a whole-window interface.
pub fn is_window_manifest(manifest: &Value) -> bool {
    manifest["contributes"].as_array().is_some_and(|kinds| kinds.iter().any(|kind| kind == "window"))
}

/// A run's private copy of the user's extensions and the hashes it started from.
#[derive(Clone, Debug)]
pub struct Stage {
    pub roots: Roots,
    pub staging: PathBuf,
    pub history: PathBuf,
    pub project: String,
    pub run: String,
    pub baseline: BTreeMap<String, String>,
}
/// Where the extensions a run works on live.
#[derive(Clone, Debug)]
pub struct Roots {
    /// Everything the run's project loads from, later ones winning.
    all: Vec<PathBuf>,
    /// The writable user folder: where a new extension goes.
    live: PathBuf,
    /// Those of `all` that only this project loads.
    project: Vec<PathBuf>,
}
impl Roots {
    fn of(host: &dyn ExtensionHost, project: &str) -> Result<Self> {
        let mut all = host.roots();
        let live = all
            .last()
            .cloned()
            .ok_or_else(|| invalid("No user extension folder."))?;
        let project = host.project_roots(project);
        all.extend(project.iter().cloned());
        Ok(Self { all, live, project })
    }
    /// The project's own folder that `id` loads from, if it does.
    fn outside(&self, id: &str) -> Option<PathBuf> {
        let holds = |root: &&PathBuf| root.join(id).is_dir();
        self.project.iter().rev().find(holds).cloned()
    }
    /// Adds to `change`, of extension `id`, where its files are if that isn't
    /// the Library, and that it was confined there if it was.
    fn note_place(
        &self,
        change: &mut Value,
        host: &dyn ExtensionHost,
        project: &str,
        id: &str,
    ) -> Result<()> {
        if let Some(root) = self.outside(id) {
            let profile = self.live.parent().unwrap_or(&self.live);
            let place = root.strip_prefix(profile).unwrap_or(&root);
            change["place"] = json!(place.to_str().ok_or_else(|| invalid("Invalid folder name."))?);
        }
        if host.confined(project, id) {
            change["confined"] = json!(true);
        }
        Ok(())
    }
}
/// A same-named staged package takes precedence only when it is a draft.
pub fn is_draft(stage: &Stage, id: &str) -> bool {
    if !extension_id(id) {
        return false;
    }
    let source = stage.staging.join(id);
    fs::symlink_metadata(&stage.staging).is_ok_and(|meta| meta.is_dir())
        && fs::symlink_metadata(&source).is_ok_and(|meta| meta.is_dir())
        && tree_hash(&source).is_ok_and(|hash| stage.baseline.get(id) != Some(&hash))
}

/// Where `files`, the draft of `id` in `stage` or a copy of it, came from:
/// the extension that is here. When that isn't the one the stage started
/// from any more, nothing says who had accepted that.
pub fn origin(stage: &Stage, id: &str, files: &Path) -> Origin {
    let live = folders(&stage.roots.all).remove(id);
    let live = live.unwrap_or_else(|| stage.roots.live.join(id));
    let started = stage.baseline.get(id);
    let same = started.is_none_or(|hash| tree_hash(&live).is_ok_and(|now| now == *hash));
    Origin::of(&live).drafted(files, !same)
}

/// Freeze just the selected staged package into host-owned temporary storage
/// before compiling it, using the same source checks as publication.
pub fn preview_source(
    host: &dyn ExtensionHost,
    stage: &Stage,
    id: &str,
    destination: &Path,
) -> Result<Value> {
    if !extension_id(id) {
        return Err(invalid("Invalid staged extension id."));
    }
    let source = stage.staging.join(id);
    if !fs::symlink_metadata(&stage.staging)?.is_dir() || !fs::symlink_metadata(&source)?.is_dir() {
        return Err(invalid(format!(
            "{id}: use an extension folder in the current staging directory."
        )));
    }
    copy_tree(&source, destination)?;
    let raw = serde_json::from_slice(&fs::read(destination.join("manifest.json"))?)
        .map_err(|error| invalid(format!("{id}: {error}")))?;
    let manifest = host.manifest(&raw).map_err(invalid)?;
    if manifest["id"] != id {
        return Err(invalid(format!(
            "{id}: the manifest id must match its folder."
        )));
    }
    let blocked = scan_extension(id, destination)?;
    if !blocked.is_empty() {
        return Err(invalid(blocked.join("\n")));
    }
    Ok(manifest)
}

pub fn history_for(host: &dyn ExtensionHost, project: &str) -> PathBuf {
    let safe: String = project
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(120)
        .collect();
    host.history().join(safe)
}
pub fn prepare(
    host: &dyn ExtensionHost,
    staging: &Path,
    project: &str,
    run: &str,
) -> Result<Stage> {
    let history = history_for(host, project);
    let held = host.hold()?;
    let roots = Roots::of(host, project)?;
    recover_left(host, &held, &history, &roots.live)?;
    fs::create_dir_all(&roots.live)?;
    if staging.exists() {
        fs::remove_dir_all(staging)?;
    }
    fs::create_dir_all(staging)?;
    for (id, dir) in folders(&roots.all) {
        copy_tree(&dir, &staging.join(id))?;
    }
    Ok(Stage {
        baseline: hashes(&[staging.to_owned()])?,
        roots,
        staging: staging.to_owned(),
        history,
        project: project.into(),
        run: run.into(),
    })
}

/// Reopens a stage kept on disk (Aero's session stage) with the baseline it
/// was made from, after the same publication recovery as [`prepare`]. Drafts
/// stay as they are; a newer installed version shows as a conflict at
/// publication, as it does for a stage made earlier in the same run.
pub fn resume(
    host: &dyn ExtensionHost,
    staging: &Path,
    project: &str,
    run: &str,
    baseline: BTreeMap<String, String>,
) -> Result<Stage> {
    let history = history_for(host, project);
    let held = host.hold()?;
    let roots = Roots::of(host, project)?;
    recover_left(host, &held, &history, &roots.live)?;
    if !staging.is_dir() {
        return Err(invalid("The saved extension stage is missing."));
    }
    Ok(Stage {
        baseline,
        roots,
        staging: staging.to_owned(),
        history,
        project: project.into(),
        run: run.into(),
    })
}

/// After [`restore`]: the restored extensions' staged copies and baseline
/// follow their installed trees again; every other draft stays.
pub fn refresh(host: &dyn ExtensionHost, stage: &mut Stage, ids: &[String]) -> Result<()> {
    let _held = host.hold()?;
    let installed = folders(&stage.roots.all);
    for id in ids.iter().filter(|id| extension_id(id)) {
        let staged = stage.staging.join(id);
        if staged.exists() {
            fs::remove_dir_all(&staged)?;
        }
        match installed.get(id) {
            Some(dir) => {
                copy_tree(dir, &staged)?;
                stage.baseline.insert(id.clone(), tree_hash(&staged)?);
            }
            None => {
                stage.baseline.remove(id);
            }
        }
    }
    Ok(())
}

/// The published record of one change set, kept with its `before` trees.
pub fn record_json(id: &str, project: &str, before: &str, after: &str, changes: &[Value]) -> Value {
    json!({"version":1,"id":id,"projectId":project,"createdAt":now_iso(),
        "beforeRootHash":before,"afterRootHash":after,"changes":changes})
}

/// Validate, then put the declared changes in place as one, `agent`'s in
/// History. `Ok(None)` means nothing changed. Errors carry main's
/// agent-facing wording.
pub fn publish(
    host: &dyn ExtensionHost,
    stage: &Stage,
    declared: &[Value],
    agent: &str,
) -> Result<Option<Value>> {
    publish_beside(host, stage, declared, &BTreeSet::new(), agent)
}
/// [`publish`], leaving `drafts` staged and unpublished.
pub fn publish_beside(
    host: &dyn ExtensionHost,
    stage: &Stage,
    declared: &[Value],
    drafts: &BTreeSet<String>,
    agent: &str,
) -> Result<Option<Value>> {
    let ids: Vec<&str> = declared.iter().filter_map(|c| c["id"].as_str()).collect();
    fs::create_dir_all(&stage.history)?;
    let snapshot = stage
        .history
        .join(fresh(&format!("{SNAPSHOT}{}-", stage.run)));
    let result = (|| {
        let copy = snapshot.join("stage");
        fs::create_dir_all(&copy)?;
        // Only what publishing reads; unchanged folders publish as their baseline.
        let mut unchanged = BTreeSet::new();
        for (id, dir) in folders(std::slice::from_ref(&stage.staging)) {
            if drafts.contains(&id) {
                if stage.baseline.contains_key(&id) {
                    unchanged.insert(id);
                }
                continue;
            }
            if stage.baseline.contains_key(&id)
                && !ids.contains(&id.as_str())
                && tree_hash(&dir).ok().as_ref() == stage.baseline.get(&id)
            {
                unchanged.insert(id);
                continue;
            }
            copy_tree(&dir, &copy.join(&id))?;
        }
        validate(host, stage, &copy, declared)?;
        promote(host, stage, &copy, &unchanged, declared, agent)
    })();
    let _ = fs::remove_dir_all(&snapshot);
    if let Ok(Some(record)) = &result {
        let mut changed = changed_ids(record);
        changed.sort();
        host.reload(&changed);
    }
    result
}
/// What a publication holds, from what the agent asked for: `(changes,
/// drafts)`. Every change is named with the action it really is. With none
/// asked for, all that changed is published but forks nobody has edited; what
/// was changed and not asked for stays a draft.
///
/// A script that failed after publishing and runs again still says "created":
/// that is an update for what this session `published`. An id it did not
/// publish itself keeps the word, so it is refused instead of taking over an
/// extension the agent didn't know of.
pub fn requested(
    stage: &Stage,
    asked: &[Value],
    published: &BTreeSet<String>,
) -> Result<(Vec<Value>, BTreeSet<String>)> {
    let entry = |value: &Value| match value {
        Value::String(id) => json!({"id": id}),
        other => other.clone(),
    };
    let asked: Vec<Value> = asked.iter().map(entry).collect();
    for change in asked.iter().filter(|change| change["action"] == "removed") {
        let folder = stage.staging.join(change["id"].as_str().filter(|id| extension_id(id)).unwrap_or("-"));
        if folder.is_dir() {
            fs::remove_dir_all(folder)?;
        }
    }
    let staged = hashes(std::slice::from_ref(&stage.staging))?;
    let changed: BTreeSet<String> = staged
        .keys()
        .chain(stage.baseline.keys())
        .filter(|id| staged.get(*id) != stage.baseline.get(*id))
        .cloned()
        .collect();
    let mut changes = Vec::new();
    let mut add = |id: &str, said: &Value| {
        let action = match (stage.baseline.contains_key(id), staged.contains_key(id)) {
            (false, _) => "created",
            (_, false) => "removed",
            _ if said["action"] == "created" && !published.contains(id) => "created",
            _ => "updated",
        };
        let summary = said["summary"].as_str().map(str::to_owned).unwrap_or_else(|| {
            let manifest = fs::read(stage.staging.join(id).join("manifest.json")).ok();
            let manifest: Value = manifest.and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
            manifest["description"].as_str().or(manifest["name"].as_str()).unwrap_or(id).to_owned()
        });
        changes.push(json!({"id": id, "action": action, "summary": summary}));
    };
    if asked.is_empty() {
        for id in changed.iter().filter(|id| !untouched_fork(stage, id)) {
            add(id, &Value::Null);
        }
    }
    for change in &asked {
        let id = change["id"].as_str().unwrap_or_default();
        if !extension_id(id) {
            return Err(invalid("Invalid staged extension id."));
        }
        if !staged.contains_key(id) && !stage.baseline.contains_key(id) {
            return Err(invalid(format!(
                "{id} is not in the staging folder. Staged changes: {}. Nothing was published.",
                changed.iter().cloned().collect::<Vec<_>>().join(", ")
            )));
        }
        if changed.contains(id) {
            add(id, change);
        }
    }
    let going: BTreeSet<&str> = changes.iter().filter_map(|c| c["id"].as_str()).collect();
    let drafts = changed.iter().filter(|id| !going.contains(id.as_str())).cloned().collect();
    Ok((changes, drafts))
}
/// A fork as it was copied: its source is still the built-in's.
fn untouched_fork(stage: &Stage, id: &str) -> bool {
    let dir = stage.staging.join(id);
    if stage.baseline.contains_key(id) || !dir.join(FORK_BASE).is_dir() {
        return false;
    }
    let tree = |dir: &Path, skip: Option<&str>| {
        read_tree(dir, skip, &mut Budget { files: 0, bytes: 0 }).ok().map(|mut tree| {
            tree.files.remove("manifest.json");
            tree.files
        })
    };
    let own = tree(&dir, Some(FORK_BASE));
    own.is_some() && own == tree(&dir.join(FORK_BASE), None)
}
/// [`prepare`] a fresh stage in the place of `stage`, keeping `drafts` as
/// they are.
pub fn renew(
    host: &dyn ExtensionHost,
    stage: &Stage,
    drafts: &BTreeSet<String>,
    run: &str,
) -> Result<Stage> {
    let aside = stage.staging.with_extension("drafts");
    if aside.exists() {
        fs::remove_dir_all(&aside)?;
    }
    fs::create_dir_all(&aside)?;
    for id in drafts {
        if stage.staging.join(id).is_dir() {
            fs::rename(stage.staging.join(id), aside.join(id))?;
        }
    }
    let next = prepare(host, &stage.staging, &stage.project, run);
    if next.is_ok() {
        for id in drafts {
            let (draft, place) = (aside.join(id), stage.staging.join(id));
            if place.is_dir() {
                fs::remove_dir_all(&place)?;
            }
            if draft.is_dir() {
                fs::rename(draft, place)?;
            }
        }
    }
    let _ = fs::remove_dir_all(&aside);
    next
}
fn validate(
    host: &dyn ExtensionHost,
    stage: &Stage,
    copy: &Path,
    declared: &[Value],
) -> Result<()> {
    for change in declared {
        let id = change["id"].as_str().unwrap_or_default();
        if !extension_id(id) {
            return Err(invalid("Invalid staged extension id."));
        }
        if change["action"] == "removed" {
            continue;
        }
        let dir = copy.join(id);
        let raw: Value = fs::read(dir.join("manifest.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .ok_or_else(|| {
                invalid(format!("{id}: provide a valid manifest.json in the current staging directory. Nothing was published."))
            })?;
        let manifest = host
            .manifest(&raw)
            .map_err(|e| invalid(format!("{id}: {e}. Nothing was published.")))?;
        if manifest["id"] != id {
            return Err(invalid(format!(
                "{id}: the manifest id must match its folder. Nothing was published."
            )));
        }
        let blocked = scan_extension(id, &dir)?;
        if !blocked.is_empty() {
            return Err(invalid(blocked.join("\n")));
        }
        host.check(&origin(stage, id, &dir), &manifest).map_err(|e| {
            invalid(format!(
                "{id} failed compilation: {e}. Repair its staged source. Nothing was published."
            ))
        })?;
    }
    Ok(())
}
fn promote(
    host: &dyn ExtensionHost,
    stage: &Stage,
    copy: &Path,
    unchanged: &BTreeSet<String>,
    declared: &[Value],
    agent: &str,
) -> Result<Option<Value>> {
    let held = host.hold()?;
    let mut staged = hashes(&[copy.to_owned()])?;
    for id in unchanged {
        staged.insert(id.clone(), stage.baseline[id].clone());
    }
    let action = |id: &str| match (stage.baseline.get(id), staged.get(id)) {
        (None, _) => "created",
        (_, None) => "removed",
        _ => "updated",
    };
    let actual: Vec<String> = stage
        .baseline
        .keys()
        .chain(staged.keys())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .filter(|id| stage.baseline.get(*id) != staged.get(*id))
        .cloned()
        .collect();
    let expected: Vec<Value> = actual
        .iter()
        .map(|id| json!({"id":id,"action":action(id)}))
        .collect();
    let report = |message: String| {
        invalid(format!(
            "{message} Nothing was applied. Actual staged extension changes: {}. Revert unintended staged edits, then retry publish_extensions with each intended change and its indicated action.",
            Value::Array(expected.clone())
        ))
    };
    let mut declared_ids: Vec<&str> = declared.iter().filter_map(|c| c["id"].as_str()).collect();
    declared_ids.sort_unstable();
    if declared_ids.windows(2).any(|w| w[0] == w[1]) {
        return Err(report(
            "The agent reported the same extension change more than once.".into(),
        ));
    }
    if actual
        .iter()
        .map(String::as_str)
        .ne(declared_ids.iter().copied())
    {
        return Err(report(
            "The agent change report did not match its staged files.".into(),
        ));
    }
    if actual.is_empty() {
        return Ok(None);
    }
    // As the project loads them now: a pull may have brought a copy since.
    let roots = Roots::of(host, &stage.project)?;
    let current = hashes(&roots.all)?;
    let conflicts: Vec<&str> = actual
        .iter()
        .filter(|id| current.get(*id) != stage.baseline.get(*id))
        .map(String::as_str)
        .collect();
    let newer = |ids: &str| {
        Error::conflict(format!(
            "Newer changes exist in these extensions: {ids}. No extension files were overwritten. Completed project edits were kept. Review the retained staged edits against the current versions before publishing; repeating the request cannot resolve this conflict."
        ))
    };
    if !conflicts.is_empty() {
        return Err(newer(&conflicts.join(", ")));
    }
    for id in &actual {
        let reported = declared.iter().find(|c| c["id"] == id.as_str());
        let said = reported
            .and_then(|c| c["action"].as_str())
            .unwrap_or("missing");
        if said != action(id) {
            return Err(report(format!(
                "The agent reported {id} as {said}, but it was {}.",
                action(id)
            )));
        }
        if action(id) == "removed" && roots.outside(id).is_some() {
            return Err(invalid(format!(
                "{id} is shared with this project and cannot be removed here. Turn it off in the project instead. Nothing was applied."
            )));
        }
        if action(id) == "removed" && !roots.live.join(id).exists() {
            return Err(invalid(format!(
                "{id} comes from the shipped app's extension folder and cannot be removed here. Disable it in Settings › Extensions instead. Nothing was applied."
            )));
        }
    }
    let mut after = current.clone();
    for id in &actual {
        match staged.get(id) {
            Some(hash) => after.insert(id.clone(), hash.clone()),
            None => after.remove(id),
        };
    }
    let changes = declared
        .iter()
        .map(|c| {
            let mut change = json!({"id":c["id"],"action":c["action"],"summary":c["summary"]});
            let id = c["id"].as_str().unwrap_or_default();
            roots.note_place(&mut change, host, &stage.project, id)?;
            Ok(change)
        })
        .collect::<Result<Vec<Value>>>()?;
    let record = record_json(
        &stage.run,
        &stage.project,
        &root_hash(&current),
        &root_hash(&after),
        &changes,
    );
    // Hand edits not recorded yet are the person's, one version before the
    // agent's.
    let edits: Vec<_> = actual
        .iter()
        .filter(|id| current.contains_key(*id))
        .map(|id| (id.clone(), pm_ext_history::EDITED.to_owned()))
        .collect();
    pm_ext_history::quietly(|| {
        host.versions().record_extensions(
            &held,
            &roots.all,
            &edits,
            &pm_ext_history::Author::person(None),
            false,
        )
    });
    // The change set takes its name, with the folders that were replaced in
    // it, when the change counts.
    let landing = stage
        .history
        .join(fresh(&format!("{LANDING}{}-", stage.run)));
    let before = landing.join("before");
    fs::create_dir_all(&before)?;
    write_file(&landing.join(RECORD), format!("{record:#}\n").as_bytes())?;
    let folders = actual
        .iter()
        .map(|id| Replaced {
            id: id.clone(),
            root: roots.outside(id),
            files: staged.contains_key(id).then(|| copy.join(id)),
            displaced: Some(before.join(id)),
            message: declared
                .iter()
                .find(|c| c["id"] == id.as_str())
                .map(|c| publication(c, &stage.run)),
        })
        .collect();
    // An editor doesn't take the lock: a save since the folders were read
    // puts them back.
    let as_read = |id: &str, was: Option<&Path>| match was {
        Some(folder) if tree_hash(folder).ok().as_ref() != current.get(id) => Err(newer(id)),
        _ => Ok(()),
    };
    host.replace(
        &held,
        Change {
            folders,
            agent: Some(agent),
            keep: Some((landing, stage.history.join(&stage.run))),
            unchanged: &as_read,
        },
    )?;
    Ok(Some(record))
}
fn changed_ids(record: &Value) -> Vec<String> {
    record["changes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| c["id"].as_str().map(str::to_owned))
        .collect()
}
/// Undoes what an older app version left half published in `history`:
/// every folder it had moved out comes back, and what it had moved in goes to
/// the archive, as one change.
fn recover_left(
    host: &dyn ExtensionHost,
    held: &Lock,
    history: &Path,
    live: &Path,
) -> Result<()> {
    fs::create_dir_all(history)?;
    for entry in sorted(history)? {
        let pending = entry.path();
        if !name(&entry)?.starts_with(PENDING) || !pending.is_dir() {
            continue;
        }
        let record = fs::read(pending.join(RECORD))
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .unwrap_or_default();
        let mut folders = vec![];
        for change in record["changes"].as_array().into_iter().flatten() {
            let id = change["id"].as_str().unwrap_or_default();
            if !extension_id(id) {
                return Err(invalid("Invalid pending extension id."));
            }
            let before = pending.join("before").join(id);
            let moved_in = change["action"] != "removed"
                && !pending.join("next").join(id).exists()
                && live.join(id).exists();
            if before.exists() || moved_in {
                folders.push(Replaced {
                    id: id.to_owned(),
                    root: None,
                    files: before.exists().then_some(before),
                    displaced: None,
                    message: None,
                });
            }
        }
        if !folders.is_empty() {
            let change = Change {
                folders,
                agent: None,
                keep: None,
                unchanged: &|_, _| Ok(()),
            };
            host.replace(held, change)?;
        }
        fs::remove_dir_all(pending)?;
    }
    Ok(())
}
/// Boot-time repair of every project's interrupted publication, before the
/// extension host scans live folders. Leftover snapshots go too.
pub fn recover_all(host: &dyn ExtensionHost) -> Result<()> {
    let Some(live) = host.roots().last().cloned() else {
        return Ok(());
    };
    let held = host.hold()?;
    for entry in fs::read_dir(host.history()).into_iter().flatten().flatten() {
        if !entry.path().is_dir() {
            continue;
        }
        recover_left(host, &held, &entry.path(), &live)?;
        for leftover in fs::read_dir(entry.path())?.flatten() {
            let name = leftover.file_name();
            let name = name.to_string_lossy();
            // A change set that never started. One that did and couldn't be
            // settled holds the folders it replaced, and stays.
            let never_started = name.starts_with(LANDING)
                && fs::read_dir(leftover.path().join("before"))
                    .map_or(true, |mut replaced| replaced.next().is_none());
            if name.starts_with(SNAPSHOT) || never_started {
                fs::remove_dir_all(leftover.path())?;
            }
        }
    }
    Ok(())
}

/// Rotation for committed change sets. A publication in progress belongs to
/// the extension writer's recovery. `versions`: whose lock an Undo reading a
/// change set holds.
pub fn tidy_history(
    history: &Path,
    versions: &History,
    now: std::time::SystemTime,
    limit: u64,
    idle: impl Fn() -> bool,
) -> Result<u64> {
    let is_dir = |path: &Path| fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir());
    if !is_dir(history) {
        return Ok(0);
    }
    let mut runs = Vec::new();
    for project in fs::read_dir(history)? {
        let project = project?.path();
        if !is_dir(&project) {
            continue;
        }
        for entry in fs::read_dir(project)? {
            if !idle() {
                return Ok(0);
            }
            let entry = entry?;
            let path = entry.path();
            let id = entry.file_name();
            let Some(id) = id.to_str() else { continue };
            let retired = id.strip_prefix(".expired-");
            let expected = retired.unwrap_or(id);
            if expected.is_empty() || expected.starts_with('.') || !entry.file_type()?.is_dir() {
                continue;
            }
            let marker = path.join(RECORD);
            if !fs::symlink_metadata(&marker).is_ok_and(|meta| meta.is_file()) {
                continue;
            }
            let Ok(record) = serde_json::from_slice::<Value>(&fs::read(marker)?) else {
                continue;
            };
            if record["version"] != 1 || record["id"].as_str() != Some(expected) {
                continue;
            }
            let bytes = history_bytes(&path, &idle)?;
            if !idle() {
                return Ok(0);
            }
            runs.push((
                entry.metadata()?.modified()?,
                path,
                bytes,
                retired.is_some(),
            ));
        }
    }
    runs.sort_unstable_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
    let cutoff = runs.len().saturating_sub(200);
    let mut total = runs.iter().map(|run| run.2).sum::<u64>();
    let mut freed: u64 = 0;
    for (rank, (modified, path, bytes, retired)) in runs.into_iter().enumerate() {
        if !idle() {
            break;
        }
        if !retired
            && total <= limit
            && (rank >= cutoff
                || now.duration_since(modified).unwrap_or_default()
                    < std::time::Duration::from_secs(30 * 24 * 60 * 60))
        {
            continue;
        }
        let captured = if retired {
            path
        } else {
            let name = path.file_name().expect("history entry has a name");
            let captured = path.with_file_name(format!(".expired-{}", name.to_string_lossy()));
            let _held = versions.lock().map_err(unrecorded)?;
            if !idle() || !is_dir(&path) || fs::symlink_metadata(&captured).is_ok() {
                continue;
            }
            fs::rename(&path, &captured)?;
            captured
        };
        if !idle() {
            break;
        }
        fs::remove_dir_all(&captured)?;
        total = total.saturating_sub(bytes);
        freed = freed.saturating_add(bytes);
    }
    Ok(freed)
}

fn history_bytes(root: &Path, idle: &impl Fn() -> bool) -> Result<u64> {
    let mut bytes: u64 = 0;
    let mut pending = vec![root.to_owned()];
    while let Some(path) = pending.pop() {
        for entry in fs::read_dir(path)? {
            let entry = entry?;
            if !idle() {
                return Ok(0);
            }
            let metadata = fs::symlink_metadata(entry.path())?;
            if metadata.is_dir() {
                pending.push(entry.path());
            } else if metadata.is_file() {
                bytes = bytes.saturating_add(metadata.len());
            }
        }
    }
    Ok(bytes)
}

/// Change sets of a project, newest first.
pub fn change_sets(history: &Path) -> Vec<Value> {
    let mut out: Vec<Value> = fs::read_dir(history)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
        .filter_map(|e| serde_json::from_slice(&fs::read(e.path().join(RECORD)).ok()?).ok())
        .filter(|r: &Value| r["restored"] != true)
        .collect();
    out.sort_by(|a, b| b["createdAt"].as_str().cmp(&a["createdAt"].as_str()));
    out
}
/// Put back what a change set replaced, as `agent`'s change or the person's.
/// Only the newest publication can be undone, so a later edit is never
/// silently discarded.
pub fn restore(
    host: &dyn ExtensionHost,
    project: &str,
    change_set: &str,
    agent: Option<&str>,
) -> Result<Value> {
    if change_set.is_empty()
        || change_set.len() > 160
        || !change_set
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(invalid("Invalid extension change-set id."));
    }
    let history = history_for(host, project);
    let held = host.hold()?;
    let roots = Roots::of(host, project)?;
    recover_left(host, &held, &history, &roots.live)?;
    let directory = history.join(change_set);
    let mut record: Value = serde_json::from_slice(&fs::read(directory.join(RECORD))?)
        .map_err(|_| invalid("Invalid extension change set."))?;
    if record["restored"] == true {
        return Err(invalid("This extension change was already undone."));
    }
    let newer = || invalid("Newer extension changes exist. Restore newer change sets first.");
    let current = hashes(&roots.all)?;
    if root_hash(&current) != record["afterRootHash"].as_str().unwrap_or_default() {
        return Err(newer());
    }
    let (before, redo) = (directory.join("before"), directory.join(fresh("redo-")));
    let folders = record["changes"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|change| {
            let id = change["id"]
                .as_str()
                .filter(|id| extension_id(id))
                .ok_or_else(|| invalid("Invalid extension id."))?;
            // The same files elsewhere aren't what the agent changed, and
            // those before them may be what somebody hadn't said yes to.
            let mut now = json!({});
            roots.note_place(&mut now, host, project, id)?;
            if now.get("place") != change.get("place") {
                return Err(invalid(format!(
                    "{id} is kept in another place than when this was changed, so its earlier files can’t be put back. Nothing was undone."
                )));
            }
            if now.get("confined") != change.get("confined") {
                return Err(invalid(format!(
                    "What {id} may do on {HERE} was decided since this was changed, so its earlier files can’t be put back. Nothing was undone."
                )));
            }
            let files = before.join(id);
            Ok(Replaced {
                id: id.to_owned(),
                root: roots.outside(id),
                files: files.exists().then_some(files),
                displaced: Some(redo.join(id)),
                message: Some(format!(
                    "Undid an agent change\n\nRestores: {change_set}\n"
                )),
            })
        })
        .collect::<Result<Vec<_>>>()?;
    // The change set says it is undone when the folders are back.
    record["restored"] = json!(true);
    let undone = directory.join(fresh(".undone-"));
    write_file(&undone, format!("{record:#}\n").as_bytes())?;
    let as_read = |id: &str, was: Option<&Path>| match was {
        Some(folder) if tree_hash(folder).ok().as_ref() != current.get(id) => Err(newer()),
        _ => Ok(()),
    };
    host.replace(
        &held,
        Change {
            folders,
            agent,
            keep: Some((undone, directory.join(RECORD))),
            unchanged: &as_read,
        },
    )?;
    drop(held);
    host.reload(&changed_ids(&record));
    Ok(record)
}

fn manifest_object(data: Option<&Vec<u8>>, label: &str) -> Result<serde_json::Map<String, Value>> {
    let data = data.ok_or_else(|| invalid(format!("{label} is missing manifest.json.")))?;
    match serde_json::from_slice::<Value>(data) {
        Ok(Value::Object(map)) => Ok(map),
        Ok(_) => Err(invalid(format!("Invalid {label} manifest."))),
        Err(_) => Err(invalid(format!("Invalid {label} manifest JSON."))),
    }
}
fn parsed(
    host: &dyn ExtensionHost,
    raw: &serde_json::Map<String, Value>,
    id: &str,
    label: &str,
) -> Result<Value> {
    let manifest = host
        .manifest(&Value::Object(raw.clone()))
        .map_err(|e| invalid(format!("Invalid {label} manifest: {e}")))?;
    if manifest["id"] != id {
        return Err(invalid(format!(
            "{label} manifest id {} does not match {id}.",
            manifest["id"].as_str().unwrap_or_default()
        )));
    }
    Ok(manifest)
}
fn pretty(value: &Value) -> Vec<u8> {
    format!("{}\n", serde_json::to_string_pretty(value).unwrap()).into_bytes()
}

/// Copy a shipped built-in into the stage as a user extension that replaces
/// it, with a pristine copy in `.forked-from` as the future merge base.
pub fn fork(
    host: &dyn ExtensionHost,
    id: &str,
    fork_id: Option<&str>,
    staging: &Path,
) -> Result<Value> {
    let fork_id = fork_id.map_or_else(|| format!("{id}-fork"), str::to_owned);
    if !extension_id(id) || !extension_id(&fork_id) {
        return Err(invalid("Invalid extension id."));
    }
    if fork_id == id {
        return Err(invalid(
            "Fork id must differ from the built-in extension id.",
        ));
    }
    let builtins = host
        .builtins()
        .ok_or_else(|| Error::unavailable(crate::catalog::backing("fork_builtin_extension")))?;
    let builtins = fs::canonicalize(&builtins)?;
    let source = builtins.join(id);
    let exists = source.join("manifest.json").is_file();
    if !exists || !host.can_fork_builtin(id) {
        let mut ids = Vec::new();
        for entry in sorted(&builtins)? {
            if let Ok(name) = entry.file_name().into_string()
                && extension_id(&name)
                && host.can_fork_builtin(&name)
                && entry.path().join("manifest.json").is_file()
            {
                ids.push(name);
            }
        }
        let reason = if exists {
            format!("Built-in extension {id} is protected and cannot be forked.")
        } else {
            format!("Unknown built-in extension: {id}.")
        };
        return Err(invalid(format!("{reason} Forkable ids: {}", ids.join(", "))));
    }
    let tree = read_tree(&source, None, &mut Budget { files: 0, bytes: 0 })?;
    let raw = manifest_object(tree.files.get("manifest.json"), "built-in")?;
    let manifest = parsed(host, &raw, id, "built-in")?;
    let forked_from = format!("{id}@{}", manifest["version"].as_str().unwrap_or_default());
    let mut rewritten = raw.clone();
    rewritten.insert("id".into(), json!(fork_id));
    rewritten.insert(
        "name".into(),
        json!(format!("{} (fork)", raw["name"].as_str().unwrap_or(id))),
    );
    let mut replaces: Vec<Value> = raw
        .get("replaces")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if !replaces.contains(&json!(id)) {
        replaces.push(json!(id));
    }
    rewritten.insert("replaces".into(), json!(replaces));
    rewritten.insert("forkedFrom".into(), json!(forked_from));
    // It is the person's own from here on, as a new extension is.
    rewritten.insert("author".into(), json!("user"));
    parsed(host, &rewritten, &fork_id, "fork")?;
    fs::create_dir_all(staging)?;
    let dest = fs::canonicalize(staging)?.join(&fork_id);
    fs::create_dir(&dest).map_err(|e| {
        if e.kind() == std::io::ErrorKind::AlreadyExists {
            invalid("Extension fork target already exists.")
        } else {
            e.into()
        }
    })?;
    let mut work = tree.clone();
    work.files.remove("manifest.json");
    write_tree(&dest, &work)?;
    write_tree(&dest.join(FORK_BASE), &tree)?;
    // The manifest goes last: an incomplete copy never looks like an extension.
    write_file(
        &dest.join("manifest.json"),
        &pretty(&Value::Object(rewritten)),
    )?;
    File::open(&dest)?.sync_all()?;
    // The fork's starting point is Powermove's version (recorded from the
    // stage, which is only read), so the agent's version on top holds exactly
    // what the agent changed.
    if let Some(live) = host.roots().last() {
        let history = host.versions();
        pm_ext_history::quietly(|| {
            let folder = live.join(&fork_id);
            let key = pm_ext_history::key(&dest, &fork_id);
            if let Ok(_lock) = history.lock()
                && let Ok(files) = pm_ext_history::read_folder(&dest)
                && let Ok(tree) = history.store(&key, &folder, &files)
            {
                let _ = history.commit(
                    &key,
                    &folder,
                    tree,
                    &pm_ext_history::Author::app(),
                    &format!("Started from the built-in {forked_from}"),
                    false,
                );
                // The built-in it follows: shipped updates merge from here.
                if let Ok(files) = pm_ext_history::read_folder(&source)
                    && let Ok(tree) = history.store(&key, &folder, &files)
                    && let Ok(commit) = history.commit_aside(
                        &key,
                        &folder,
                        tree,
                        &[],
                        &pm_ext_history::Author::app(),
                        &format!("The built-in {forked_from}"),
                    )
                {
                    let _ = history.set_builtin_head(&key, commit);
                }
            }
        });
    }
    Ok(
        json!({"dir":dest,"forkId":fork_id,"files":tree.files.keys().collect::<Vec<_>>(),
        "forkedFrom":forked_from,
        "reminder":format!("When ready, call publish_extensions with {fork_id} and action created.")}),
    )
}

fn changed(a: &BTreeMap<String, Vec<u8>>, b: &BTreeMap<String, Vec<u8>>) -> Vec<String> {
    a.keys()
        .chain(b.keys())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .filter(|k| a.get(*k) != b.get(*k))
        .cloned()
        .collect()
}

/// Three-way rebase of a user fork onto the shipped built-in, in the stage.
/// The live fork is never touched; `conflicts` are left for the agent.
pub fn rebase(host: &dyn ExtensionHost, fork_id: &str, stage: &Stage) -> Result<Value> {
    let staging = &stage.staging;
    if !extension_id(fork_id) {
        return Err(invalid("Invalid extension id."));
    }
    let builtins = host
        .builtins()
        .ok_or_else(|| Error::unavailable(crate::catalog::backing("stage_fork_rebase")))?;
    let roots = Roots::of(host, &stage.project)?.all;
    let folders = folders(&roots);
    let Some(user_dir) = folders.get(fork_id) else {
        if builtins.join(fork_id).exists() {
            return Err(invalid(format!(
                "Only user extensions can be rebased: {fork_id}"
            )));
        }
        return Err(invalid(format!("Unknown extension: {fork_id}")));
    };
    let base_dir = user_dir.join(FORK_BASE);
    if !base_dir.is_dir() {
        return Err(invalid(format!(
            "Fork {fork_id} is missing its {FORK_BASE} base."
        )));
    }
    let mut budget = Budget { files: 0, bytes: 0 };
    let user = read_tree(user_dir, Some(FORK_BASE), &mut budget)?;
    let user_raw = manifest_object(user.files.get("manifest.json"), "user fork")?;
    let user_manifest = parsed(host, &user_raw, fork_id, "user fork")?;
    let forked = user_manifest["forkedFrom"]
        .as_str()
        .ok_or_else(|| invalid(format!("Extension {fork_id} is not a fork.")))?;
    let (origin, base_version) = forked
        .rsplit_once('@')
        .filter(|(id, _)| extension_id(id))
        .ok_or_else(|| invalid(format!("Malformed forkedFrom value: {forked}")))?;
    if !user_manifest["replaces"]
        .as_array()
        .is_some_and(|r| r.iter().any(|v| v == origin))
    {
        return Err(invalid(format!("Fork {fork_id} must replace {origin}.")));
    }
    let shipped = builtins.join(origin);
    if !shipped.is_dir() {
        return Err(invalid(format!(
            "Fork {fork_id} references an unknown built-in: {origin}"
        )));
    }
    let base = read_tree(&base_dir, None, &mut budget)?;
    let current = read_tree(&shipped, None, &mut budget)?;
    let base_raw = manifest_object(base.files.get("manifest.json"), "fork base")?;
    let current_raw = manifest_object(current.files.get("manifest.json"), "shipped built-in")?;
    let base_manifest = parsed(host, &base_raw, origin, "fork base")?;
    if base_manifest["version"] != base_version {
        return Err(invalid(format!(
            "Fork {fork_id} records {origin}@{base_version}, but its base is version {}.",
            base_manifest["version"].as_str().unwrap_or_default()
        )));
    }
    let current_version = parsed(host, &current_raw, origin, "shipped built-in")?["version"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    // Built-in versions don't always move with their files: what decides is
    // whether the shipped files differ from the fork's base.
    if current_version == base_version && base.files == current.files {
        return Err(invalid(format!(
            "Fork {fork_id} is already based on the shipped {origin}@{base_version}."
        )));
    }
    // Manifest: keep the fork's identity; take upstream changes the fork left alone.
    let identity = ["id", "name", "author", "version", "forkedFrom"];
    let with_origin = |mut m: serde_json::Map<String, Value>| {
        let mut r: Vec<Value> = m
            .get("replaces")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if !r.contains(&json!(origin)) {
            r.push(json!(origin));
        }
        m.insert("replaces".into(), json!(r));
        m
    };
    let (mb, mc) = (with_origin(base_raw), with_origin(current_raw));
    let mut manifest = user_raw.clone();
    let mut manifest_conflict = false;
    let keys: BTreeSet<&String> = mb.keys().chain(user_raw.keys()).chain(mc.keys()).collect();
    for key in keys {
        let (u, b, c) = (user_raw.get(key), mb.get(key), mc.get(key));
        if identity.contains(&key.as_str()) || u == c || b == c {
            continue;
        }
        if u != b {
            manifest_conflict = true;
            continue;
        }
        match c {
            Some(c) => manifest.insert(key.clone(), c.clone()),
            None => manifest.remove(key),
        };
    }
    let mut files = user.files.clone();
    let (mut conflicts, mut merged) = (vec![], vec![]);
    if manifest_conflict {
        conflicts.push("manifest.json".to_owned());
    } else {
        merged.push("manifest.json".to_owned());
    }
    let upstream = changed(&base.files, &current.files);
    for relative in upstream.iter().filter(|r| *r != "manifest.json") {
        let (b, u, c) = (
            base.files.get(relative),
            user.files.get(relative),
            current.files.get(relative),
        );
        if u == c {
            continue;
        }
        if u == b {
            match c {
                Some(c) => files.insert(relative.clone(), c.clone()),
                None => files.remove(relative),
            };
            merged.push(relative.clone());
        } else if let (Some(u), Some(c)) = (u, c)
            && let Some(text) = merge_text(b.map(Vec::as_slice), u, c)
        {
            files.insert(relative.clone(), text);
            merged.push(relative.clone());
        } else {
            conflicts.push(relative.clone());
        }
    }
    // A new file colliding with a folder is structural: hand the whole tree back.
    let structural = files.keys().any(|path| {
        let parts: Vec<&str> = path.split('/').collect();
        (1..parts.len()).any(|i| files.contains_key(&parts[..i].join("/")))
    });
    let mut tree = Tree {
        directories: user.directories.clone(),
        files,
    };
    if structural {
        tree = user.clone();
        manifest = user_raw.clone();
        conflicts = upstream.clone();
        merged.clear();
    }
    conflicts.sort();
    merged.sort();
    let staging = {
        fs::create_dir_all(staging)?;
        fs::canonicalize(staging)?
    };
    for root in roots.iter().chain([&builtins]) {
        let root = fs::canonicalize(root).unwrap_or_else(|_| root.clone());
        if staging.starts_with(&root) || root.starts_with(&staging) {
            return Err(invalid(
                "Extension rebase staging must not overlap an extension source root.",
            ));
        }
    }
    let working = staging.join(fork_id);
    let rebase_dir = staging.join(".rebase").join(fork_id);
    let (base_out, ours_out) = (rebase_dir.join("base"), rebase_dir.join("ours"));
    for dir in [&working, &rebase_dir] {
        if dir.exists() {
            fs::remove_dir_all(dir)?;
        }
    }
    tree.files.remove("manifest.json");
    write_tree(&working, &tree)?;
    write_tree(&base_out, &base)?;
    write_tree(&ours_out, &current)?;
    write_tree(&working.join(FORK_BASE), &current)?;
    manifest.insert(
        "forkedFrom".into(),
        json!(format!("{origin}@{current_version}")),
    );
    write_file(
        &working.join("manifest.json"),
        &pretty(&Value::Object(manifest)),
    )?;
    Ok(
        json!({"forkId":fork_id,"workingDir":working,"baseDir":base_out,"oursDir":ours_out,
        "changedByUser":changed(&base.files, &user.files),"changedUpstream":upstream,
        "conflicts":conflicts,"mergedFiles":merged,"forkedFrom":origin,
        "base":base_version,"current":current_version}),
    )
}
