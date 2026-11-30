//! Agent extension authoring, as main's `fork.ts`, `rebase.ts` and
//! `validate-staged-extensions.ts`. An agent edits a private stage;
//! publication checks a snapshot of it that the agent cannot write, promotes
//! it through a journal, and records each extension's new version in its
//! history (`pm_ext_history`) as the agent's, which Undo restores from.
//! Nothing in a stage runs until it is published.
mod merge;
mod scan;
pub use merge::merge_text;
pub use scan::{scan_extension, scan_text};

use crate::{Error, Result};
use pm_ext_history::{Author, Files, History};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::Mutex,
};

const MAX_FILES: usize = 4_000;
const MAX_BYTES: u64 = 32 * 1024 * 1024;
const SNAPSHOT: &str = ".snapshot-";
/// A committed change set's record in the backups older releases kept.
const RECORD: &str = "change-set.json";
/// The publication in progress, in the history folder.
const JOURNAL: &str = ".publishing.json";
pub const FORK_BASE: &str = ".forked-from";

/// What the application supplies. Everything here runs on an MCP worker.
pub trait ExtensionHost: Send + Sync {
    /// Folders the app loads extensions from, later ones winning. The last is
    /// the writable user folder that publication promotes into.
    fn roots(&self) -> Vec<PathBuf>;
    /// The extensions' history; agent processes never get its path.
    fn history(&self) -> History;
    /// The shipped built-in extension sources, read-only.
    fn builtins(&self) -> Option<PathBuf>;
    /// The frozen manifest parser (apiVersion 1–4), normalized.
    fn manifest(&self, raw: &Value) -> std::result::Result<Value, String>;
    /// Compile with the app's own toolchain and activate in a throwaway runtime.
    fn check(&self, dir: &Path, manifest: &Value) -> std::result::Result<(), String>;
    /// Published: every open window reloads these extensions now.
    fn reload(&self, ids: &[String]);
    /// Activation records for installed extensions in each settled owner.
    fn health(&self) -> Result<Vec<Value>> {
        Err(Error::unavailable("per-window extension activation records"))
    }
    /// The authoring pack written into each agent workspace (`api/`).
    fn api_pack(&self) -> Vec<(String, String)>;
}

pub use pm_ext_history::{extension_id, folders};
fn invalid(message: impl Into<String>) -> Error {
    Error::invalid(message)
}

/// One live folder owns its publication, recovery and baseline reads.
static LIVE: Mutex<()> = Mutex::new(());
fn locked<T>(task: impl FnOnce() -> Result<T>) -> Result<T> {
    let _guard = LIVE.lock().unwrap_or_else(|e| e.into_inner());
    task()
}

// ---- trees -------------------------------------------------------------------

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
            if (prefix.is_empty() && Some(name.as_str()) == skip) || pm_ext_history::ignored(&name)
            {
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
fn copy_tree(source: &Path, dest: &Path) -> Result<()> {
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
pub(crate) fn hashes(roots: &[PathBuf]) -> Result<BTreeMap<String, String>> {
    folders(roots)
        .into_iter()
        .map(|(id, dir)| Ok((id, tree_hash(&dir)?)))
        .collect()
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

// ---- stage -------------------------------------------------------------------

/// A run's private copy of the user's extensions and the hashes it started from.
#[derive(Clone, Debug)]
pub struct Stage {
    pub roots: Vec<PathBuf>,
    pub staging: PathBuf,
    pub project: String,
    pub run: String,
    /// The agent whose versions publication records ("Claude", "Codex", "Aero").
    pub author: String,
    pub baseline: BTreeMap<String, String>,
}
impl Stage {
    fn live(&self) -> &Path {
        self.roots.last().expect("a writable extension folder")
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

/// Recovery and every change to live extension folders run under the
/// profile's lock (shared by every process and thread) and this process's
/// live lock, so a person's saves, Store installs and another host's
/// publication never interleave with them.
fn guarded<T>(history: &History, task: impl FnOnce() -> Result<T>) -> Result<T> {
    locked(|| {
        let _profile = history.lock().map_err(history_error)?;
        task()
    })
}
fn history_error(e: pm_ext_history::Error) -> Error {
    Error::invalid(e.0)
}

pub fn prepare(
    host: &dyn ExtensionHost,
    staging: &Path,
    project: &str,
    run: &str,
    author: &str,
) -> Result<Stage> {
    let roots = host.roots();
    let live = roots
        .last()
        .ok_or_else(|| invalid("No user extension folder."))?;
    let history = host.history();
    guarded(&history, || {
        recover_locked(&history, &roots)?;
        fs::create_dir_all(live)?;
        if staging.exists() {
            fs::remove_dir_all(staging)?;
        }
        fs::create_dir_all(staging)?;
        for (id, dir) in folders(&roots) {
            copy_tree(&dir, &staging.join(id))?;
        }
        Ok(Stage {
            baseline: hashes(&[staging.to_owned()])?,
            roots: roots.clone(),
            staging: staging.to_owned(),
            project: project.into(),
            run: run.into(),
            author: author.into(),
        })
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
    author: &str,
    baseline: BTreeMap<String, String>,
) -> Result<Stage> {
    let roots = host.roots();
    let history = host.history();
    guarded(&history, || {
        recover_locked(&history, &roots)?;
        if !staging.is_dir() {
            return Err(invalid("The saved extension stage is missing."));
        }
        Ok(Stage {
            baseline,
            roots: roots.clone(),
            staging: staging.to_owned(),
            project: project.into(),
            run: run.into(),
            author: author.into(),
        })
    })
}

/// After [`restore`]: the restored extensions' staged copies and baseline
/// follow their installed trees again; every other draft stays.
pub fn refresh(stage: &mut Stage, ids: &[String]) -> Result<()> {
    let installed = folders(&stage.roots);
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

/// What a publication reports back: its change-set id and changes.
pub fn record_json(id: &str, project: &str, changes: &[Value]) -> Value {
    json!({"version":1,"id":id,"projectId":project,"createdAt":now_iso(),"changes":changes})
}

/// Validate, then promote the declared changes and record each as a version
/// by the agent. `Ok(None)` means nothing changed. Errors carry main's
/// agent-facing wording.
pub fn publish(
    host: &dyn ExtensionHost,
    stage: &Stage,
    declared: &[Value],
) -> Result<Option<Value>> {
    let ids: Vec<&str> = declared.iter().filter_map(|c| c["id"].as_str()).collect();
    let history = host.history();
    // App-owned scratch beside the histories: agent processes never get it.
    let scratch = history.root().join(".publishing");
    fs::create_dir_all(&scratch)?;
    let snapshot = scratch.join(fresh(&format!("{SNAPSHOT}{}-", stage.run)));
    let result = (|| {
        let copy = snapshot.join("stage");
        fs::create_dir_all(&copy)?;
        // Only what publishing reads; unchanged folders publish as their baseline.
        let mut unchanged = BTreeSet::new();
        for (id, dir) in folders(std::slice::from_ref(&stage.staging)) {
            if stage.baseline.contains_key(&id)
                && !ids.contains(&id.as_str())
                && tree_hash(&dir).ok().as_ref() == stage.baseline.get(&id)
            {
                unchanged.insert(id);
                continue;
            }
            copy_tree(&dir, &copy.join(&id))?;
        }
        validate(host, &copy, declared)?;
        guarded(&history, || {
            promote(host, &history, stage, &copy, &unchanged, declared)
        })
    })();
    let _ = fs::remove_dir_all(&snapshot);
    result
}
fn validate(host: &dyn ExtensionHost, copy: &Path, declared: &[Value]) -> Result<()> {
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
        host.check(&dir, &manifest).map_err(|e| {
            invalid(format!(
                "{id} failed compilation: {e}. Repair its staged source. Nothing was published."
            ))
        })?;
    }
    Ok(())
}

type Oid = pm_ext_history::ObjectId;

/// One extension of a publication or Undo, as its journal keeps it. Every
/// place a folder will move to is in the journal before it moves.
#[derive(Clone, Debug)]
struct Step {
    id: String,
    key: String,
    /// The newest version before (what a rollback returns to).
    before: Option<Oid>,
    /// The files it ends with; `None` moves its folder to `archive`.
    next: Option<Oid>,
    /// The writable folder already had this extension.
    existing: bool,
    /// Where its folder goes when removed, relative to the writable folder.
    archive: Option<String>,
    /// An archived folder that comes back in place first (Undo of a removal),
    /// so its `.git`, `node_modules` and unrecorded files return as they were.
    revive: Option<String>,
    message: String,
}
impl Step {
    fn json(&self) -> Value {
        json!({"id":self.id,"key":self.key,"before":self.before.map(|o| o.to_string()),
            "next":self.next.map(|o| o.to_string()),"existing":self.existing,
            "archive":self.archive,"revive":self.revive,"message":self.message})
    }
    fn parse(value: &Value) -> Option<Self> {
        let oid = |v: &Value| v.as_str().and_then(|s| Oid::from_hex(s.as_bytes()).ok());
        let place = |v: &Value| v.as_str().filter(|p| archived_place(p)).map(str::to_owned);
        Some(Self {
            id: value["id"]
                .as_str()
                .filter(|id| extension_id(id))?
                .to_owned(),
            key: value["key"].as_str()?.to_owned(),
            before: oid(&value["before"]),
            next: oid(&value["next"]),
            existing: value["existing"].as_bool()?,
            archive: place(&value["archive"]),
            revive: place(&value["revive"]),
            message: value["message"].as_str().unwrap_or_default().to_owned(),
        })
    }
}
/// A place inside the writable folder's archive, and nowhere else.
fn archived_place(path: &str) -> bool {
    path.strip_prefix(".archive/")
        .is_some_and(|name| !name.is_empty() && !name.contains('/') && !name.starts_with('.'))
}
fn journal_path(history: &History) -> PathBuf {
    history.root().join(JOURNAL)
}
fn write_journal(history: &History, steps: &[Step]) -> Result<()> {
    fs::create_dir_all(history.root())?;
    let path = journal_path(history);
    let temp = path.with_extension("writing");
    write_file(
        &temp,
        format!(
            "{:#}\n",
            Value::Array(steps.iter().map(Step::json).collect())
        )
        .as_bytes(),
    )?;
    File::open(&temp)?.sync_all()?;
    fs::rename(temp, path)?;
    Ok(())
}
/// A free place in `<root>/.archive` for `id` (dot folders are never loaded),
/// relative to `root`, as Settings › Delete uses: nothing is deleted.
fn plan_archive(root: &Path, id: &str, taken: &[Step]) -> Result<String> {
    fs::create_dir_all(root.join(".archive"))?;
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let mut n = 0;
    loop {
        let place = if n == 0 {
            format!(".archive/{id}-{seconds}")
        } else {
            format!(".archive/{id}-{seconds}-{n}")
        };
        if fs::symlink_metadata(root.join(&place)).is_err()
            && !taken
                .iter()
                .any(|s| s.archive.as_deref() == Some(place.as_str()))
        {
            return Ok(place);
        }
        n += 1;
    }
}
/// Gives `id` the files of `to` in the writable folder: in place when it is
/// there (recorded files only), else as a new folder that appears whole.
fn materialize(live: &Path, id: &str, owned: &Files, to: &Files) -> Result<()> {
    let target = live.join(id);
    if target.is_dir() {
        return pm_ext_history::apply(&target, owned, to).map_err(history_error);
    }
    let making = live.join(format!(".{id}.publishing"));
    if making.exists() {
        fs::remove_dir_all(&making)?;
    }
    pm_ext_history::apply(&making, &Files::new(), to).map_err(history_error)?;
    fs::rename(making, target)?;
    Ok(())
}
/// The effective files of `id` across the roots now (none when it is gone).
fn effective(roots: &[PathBuf], id: &str) -> Result<Files> {
    folders(roots)
        .get(id)
        .map_or(Ok(Files::new()), |dir| read_folder(dir))
}
fn read_folder(dir: &Path) -> Result<Files> {
    pm_ext_history::read_folder(dir).map_err(history_error)
}
/// Records the effective state of `id` as the newest version of `key`.
fn record_effective(
    history: &History,
    roots: &[PathBuf],
    key: &str,
    id: &str,
    author: &Author,
    message: &str,
    always: bool,
) -> Result<()> {
    let live = roots.last().expect("a writable extension folder").join(id);
    let folder = folders(roots).get(id).cloned().unwrap_or(live);
    let tree = history
        .store(key, &folder, &effective(roots, id)?)
        .map_err(history_error)?;
    history
        .commit(key, &folder, tree, author, message, always)
        .map_err(history_error)?;
    Ok(())
}
fn version_of(history: &History, key: &str, id: Oid) -> Result<pm_ext_history::Version> {
    history
        .log(key, usize::MAX)
        .map_err(history_error)?
        .into_iter()
        .find(|v| v.id == id)
        .ok_or_else(|| invalid("The extension history lost a version."))
}
fn tree_files(history: &History, key: &str, version: Option<Oid>) -> Result<Files> {
    match version {
        None => Ok(Files::new()),
        Some(id) => history
            .files(key, version_of(history, key, id)?.tree)
            .map_err(history_error),
    }
}

/// Carries out `steps` under the profile lock: journal first, then the
/// folders, then one version each by `author` (always, so the change set
/// names every extension it touched). Any failure puts every step back.
fn execute(history: &History, roots: &[PathBuf], steps: &[Step], author: &Author) -> Result<()> {
    let live = roots.last().expect("a writable extension folder");
    write_journal(history, steps)?;
    let result = (|| -> Result<()> {
        for step in steps {
            let target = live.join(&step.id);
            match step.next {
                Some(tree) => {
                    if let Some(place) = &step.revive
                        && !target.exists()
                        && live.join(place).is_dir()
                    {
                        fs::rename(live.join(place), &target)?;
                    }
                    let to = history.files(&step.key, tree).map_err(history_error)?;
                    let owned = if target.is_dir() {
                        read_folder(&target)?
                    } else {
                        Files::new()
                    };
                    materialize(live, &step.id, &owned, &to)?;
                }
                None => {
                    if target.exists() {
                        let place = step.archive.as_ref().expect("a planned archive place");
                        fs::rename(&target, live.join(place))?;
                    }
                }
            }
        }
        for step in steps {
            record_effective(
                history,
                roots,
                &step.key,
                &step.id,
                author,
                &step.message,
                true,
            )?;
        }
        Ok(())
    })();
    match result {
        Ok(()) => {
            fs::remove_file(journal_path(history))?;
            Ok(())
        }
        Err(error) => {
            // A failed rollback keeps the journal so the next holder retries it.
            if rollback(history, live, steps).is_ok() {
                let _ = fs::remove_file(journal_path(history));
            }
            Err(error)
        }
    }
}
/// Puts every step of an unfinished publication or Undo back, newest first,
/// histories included. Nothing is deleted: a folder that should not be there
/// goes to the archive. Safe to repeat.
fn rollback(history: &History, live: &Path, steps: &[Step]) -> Result<()> {
    fs::create_dir_all(live)?;
    for step in steps.iter().rev() {
        let target = live.join(&step.id);
        match step.next {
            None => {
                if let Some(place) = &step.archive
                    && live.join(place).is_dir()
                    && !target.exists()
                {
                    fs::rename(live.join(place), &target)?;
                }
            }
            Some(tree) if step.existing => {
                let before = tree_files(history, &step.key, step.before)?;
                let mut owned = before.clone();
                owned.extend(history.files(&step.key, tree).map_err(history_error)?);
                materialize(live, &step.id, &owned, &before)?;
            }
            Some(_) => {
                let making = live.join(format!(".{}.publishing", step.id));
                if making.exists() {
                    // Made by this step alone, never anyone's folder.
                    fs::remove_dir_all(making)?;
                }
                if target.is_dir() {
                    let place = match &step.revive {
                        Some(place) if !live.join(place).exists() => place.clone(),
                        _ => plan_archive(live, &step.id, steps)?,
                    };
                    fs::rename(&target, live.join(place))?;
                }
            }
        }
        history
            .reset(&step.key, step.before)
            .map_err(history_error)?;
    }
    Ok(())
}
fn recover_locked(history: &History, roots: &[PathBuf]) -> Result<()> {
    let path = journal_path(history);
    let Ok(bytes) = fs::read(&path) else {
        return Ok(());
    };
    let live = roots
        .last()
        .ok_or_else(|| invalid("No user extension folder."))?;
    let steps: Vec<Step> = match serde_json::from_slice::<Value>(&bytes) {
        Ok(Value::Array(steps)) => steps.iter().filter_map(Step::parse).collect(),
        _ => return Err(invalid("An unfinished extension change could not be read.")),
    };
    rollback(history, live, &steps)?;
    fs::remove_file(path)?;
    Ok(())
}
/// Boot-time repair of an interrupted publication, Undo or update, before the
/// extension host scans live folders. Leftover snapshots go too.
pub fn recover_all(host: &dyn ExtensionHost) -> Result<()> {
    let history = host.history();
    guarded(&history, || {
        recover_locked(&history, &host.roots())?;
        history.finish_updates().map_err(history_error)?;
        let scratch = history.root().join(".publishing");
        if scratch.exists() {
            fs::remove_dir_all(scratch)?;
        }
        Ok(())
    })
}

fn promote(
    host: &dyn ExtensionHost,
    history: &History,
    stage: &Stage,
    copy: &Path,
    unchanged: &BTreeSet<String>,
    declared: &[Value],
) -> Result<Option<Value>> {
    // Another host's unfinished change is settled before this one starts.
    recover_locked(history, &stage.roots)?;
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
    let live = stage.live();
    let current = hashes(&stage.roots)?;
    let conflicts: Vec<&str> = actual
        .iter()
        .filter(|id| current.get(*id) != stage.baseline.get(*id))
        .map(String::as_str)
        .collect();
    if !conflicts.is_empty() {
        return Err(Error::conflict(format!(
            "Newer changes exist in these extensions: {}. No extension files were overwritten. Completed project edits were kept. Review the retained staged edits against the current versions before publishing; repeating the request cannot resolve this conflict.",
            conflicts.join(", ")
        )));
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
        if action(id) == "removed" && !live.join(id).exists() {
            return Err(invalid(format!(
                "{id} comes from the shipped app's extension folder and cannot be removed here. Disable it in Settings › Extensions instead. Nothing was applied."
            )));
        }
    }
    let installed = folders(&stage.roots);
    let changes: Vec<Value> = declared
        .iter()
        .map(|c| json!({"id":c["id"],"action":c["action"],"summary":c["summary"]}))
        .collect();
    let mut steps: Vec<Step> = Vec::new();
    for id in &actual {
        let target = live.join(id);
        let key = match installed.get(id) {
            Some(dir) => pm_ext_history::key(dir, id),
            None => pm_ext_history::key(&copy.join(id), id),
        };
        // Edits the person made by hand become their own version first, so
        // the agent's version holds exactly what the agent changed.
        if installed.contains_key(id) {
            record_effective(
                history,
                &stage.roots,
                &key,
                id,
                &Author::person(None),
                "Edited on this Mac",
                false,
            )?;
        }
        let before = history.head(&key).map_err(history_error)?.map(|v| v.id);
        let next = match staged.contains_key(id) {
            true => Some(
                history
                    .store(&key, &target, &read_folder(&copy.join(id))?)
                    .map_err(history_error)?,
            ),
            false => None,
        };
        let archive = match next {
            None => Some(plan_archive(live, id, &steps)?),
            Some(_) => None,
        };
        let summary = changes
            .iter()
            .find(|c| c["id"] == id.as_str())
            .and_then(|c| c["summary"].as_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Changed by an agent");
        let existing = target.is_dir();
        let mut message = format!(
            "{summary}\n\nChange-Set: {}\nAction: {}\nFolder: {}\n",
            stage.run,
            action(id),
            if existing { "existing" } else { "new" }
        );
        if let Some(place) = &archive {
            message.push_str(&format!("Archived: {place}\n"));
        }
        steps.push(Step {
            id: id.clone(),
            key,
            before,
            next,
            existing,
            archive,
            revive: None,
            message,
        });
    }
    execute(history, &stage.roots, &steps, &Author::agent(&stage.author))?;
    host.reload(&actual);
    Ok(Some(record_json(&stage.run, &stage.project, &changes)))
}

/// The newest version of a history that is not undone (an undone change set
/// and its undo cancel out), and the change sets undone above it.
fn newest(log: &[pm_ext_history::Version]) -> (usize, Vec<&str>) {
    let mut top = 0;
    let mut undone = vec![];
    while let Some(restored) = log.get(top).and_then(|v| v.trailer("Restores")) {
        let Some(at) = log[top + 1..]
            .iter()
            .position(|v| v.trailer("Change-Set") == Some(restored))
        else {
            break;
        };
        undone.push(restored);
        top += at + 2;
    }
    (top, undone)
}
/// The newest agent change that Undo can still put back, across every
/// extension.
pub fn newest_change_set(host: &dyn ExtensionHost) -> Result<Option<String>> {
    let history = host.history();
    let mut best: Option<(i64, String)> = None;
    for key in history.keys() {
        let log = history.log(&key, 200).map_err(history_error)?;
        let (top, _) = newest(&log);
        if let Some(version) = log.get(top)
            && let Some(set) = version.trailer("Change-Set")
            && best.as_ref().is_none_or(|(time, _)| version.time > *time)
        {
            best = Some((version.time, set.to_owned()));
        }
    }
    Ok(best.map(|(_, set)| set))
}
/// Put back what a change set replaced, as one new version each by `author`,
/// all or nothing. Only the newest publication can be undone, so a later edit
/// is never silently discarded. A removed extension's own folder comes back
/// from the archive, with everything in it.
pub fn restore(host: &dyn ExtensionHost, change_set: &str, author: &Author) -> Result<Value> {
    if change_set.is_empty()
        || change_set.len() > 160
        || !change_set
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(invalid("Invalid extension change-set id."));
    }
    let roots = host.roots();
    let live = roots
        .last()
        .ok_or_else(|| invalid("No user extension folder."))?
        .clone();
    let history = host.history();
    let changes = guarded(&history, || {
        recover_locked(&history, &roots)?;
        let mut found = Vec::new();
        let mut undone = false;
        for key in history.keys() {
            let log = history.log(&key, 200).map_err(history_error)?;
            let (top, undone_sets) = newest(&log);
            let Some(at) = log
                .iter()
                .position(|v| v.trailer("Change-Set") == Some(change_set))
            else {
                continue;
            };
            if undone_sets.contains(&change_set) {
                undone = true;
                continue;
            }
            let id = key
                .split_once('~')
                .map(|(_, id)| id.to_owned())
                .unwrap_or_default();
            if !extension_id(&id) {
                return Err(invalid("Invalid extension id."));
            }
            let now = history
                .store(&key, &live.join(&id), &effective(&roots, &id)?)
                .map_err(history_error)?;
            if at != top || log[0].tree != log[at].tree || now != log[0].tree {
                return Err(invalid(
                    "Newer extension changes exist. Restore newer change sets first.",
                ));
            }
            found.push((key, id, log[0].id, log[at].clone()));
        }
        if found.is_empty() {
            return Err(invalid(if undone {
                "This extension change was already undone."
            } else {
                "Invalid extension change set."
            }));
        }
        let mut steps: Vec<Step> = Vec::new();
        for (key, id, head, change) in &found {
            let existing = live.join(id).is_dir();
            let mut message = format!("Undid an agent change\n\nRestores: {change_set}\n");
            let (next, archive, revive) = if change.trailer("Folder") == Some("new") {
                let place = plan_archive(&live, id, &steps)?;
                message.push_str(&format!("Archived: {place}\n"));
                (None, Some(place), None)
            } else {
                let tree = match change.parent {
                    Some(parent) => version_of(&history, key, parent)?.tree,
                    None => history
                        .store(key, &live.join(id), &Files::new())
                        .map_err(history_error)?,
                };
                let revive = change
                    .trailer("Archived")
                    .filter(|p| archived_place(p))
                    .map(str::to_owned);
                (Some(tree), None, revive)
            };
            steps.push(Step {
                id: id.clone(),
                key: key.clone(),
                before: Some(*head),
                next,
                existing,
                archive,
                revive,
                message,
            });
        }
        execute(&history, &roots, &steps, author)?;
        Ok(found
            .iter()
            .map(|(_, id, _, change)| {
                json!({"id":id,"action":change.trailer("Action").unwrap_or("updated")})
            })
            .collect::<Vec<_>>())
    })?;
    let ids: Vec<String> = changes
        .iter()
        .filter_map(|c| c["id"].as_str().map(str::to_owned))
        .collect();
    host.reload(&ids);
    Ok(json!({"id":change_set,"changes":changes,"restored":true}))
}

/// Storage maintenance for the backups older releases kept in
/// `agent-change-history` (no longer written): committed change sets age out;
/// unfinished ones are left for a person to recover.
pub fn tidy_history(
    history: &Path,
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
            let moved = locked(|| {
                if !idle() || !is_dir(&path) || fs::symlink_metadata(&captured).is_ok() {
                    return Ok(false);
                }
                fs::rename(&path, &captured)?;
                Ok(true)
            })?;
            if !moved {
                continue;
            }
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

// ---- forks -------------------------------------------------------------------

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
    if !source.join("manifest.json").is_file() {
        let mut ids = Vec::new();
        for entry in sorted(&builtins)? {
            if let Ok(name) = entry.file_name().into_string()
                && extension_id(&name)
                && entry.path().join("manifest.json").is_file()
            {
                ids.push(name);
            }
        }
        return Err(invalid(format!(
            "Unknown built-in extension: {id}. Forkable ids: {}",
            ids.join(", ")
        )));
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
    rewritten.insert(
        "author".into(),
        raw.get("author").cloned().unwrap_or(json!("user")),
    );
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
    // The fork's starting point is Powermove's version, so what the agent
    // changes is its own version and a later update merges from this one.
    if let Some(live) = host.roots().last() {
        let history = host.history();
        let key = pm_ext_history::key(&dest, &fork_id);
        let _lock = history.lock().map_err(history_error)?;
        let tree = history
            .store(&key, &live.join(&fork_id), &read_folder(&dest)?)
            .map_err(history_error)?;
        history
            .commit(
                &key,
                &live.join(&fork_id),
                tree,
                &Author::app(),
                &format!("Started from the built-in {forked_from}"),
                false,
            )
            .map_err(history_error)?;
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
pub fn rebase(host: &dyn ExtensionHost, fork_id: &str, staging: &Path) -> Result<Value> {
    if !extension_id(fork_id) {
        return Err(invalid("Invalid extension id."));
    }
    let builtins = host
        .builtins()
        .ok_or_else(|| Error::unavailable(crate::catalog::backing("stage_fork_rebase")))?;
    let roots = host.roots();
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
    if current_version == base_version {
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

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
