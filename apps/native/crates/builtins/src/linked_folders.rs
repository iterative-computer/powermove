//! Linked folders: a Finder folder mirrored in the Project panel.
//!
//! Import Folder… (or a folder dropped on the panel) links the folder: it
//! becomes a Project folder whose `link` names the folder on disk, its
//! subfolders become linked folders inside it, and every media file becomes
//! an asset that reads the file in place (`sourcePath`, no retained copy:
//! `media::for_session` resolves such an asset by its path). That first
//! import is the person's edit and one Undo step.
//!
//! While the project is open the folders are watched (FSEvents, [`watch`])
//! and synced one way, Finder → Powermove ([`plan`] + [`Builtins::sync_linked`]):
//! - a new file becomes an asset in the folder mirroring its directory;
//! - a file saved again (`sourceFile.mtime`, its length) is read again, so
//!   layers show what is on disk now;
//! - a deleted file keeps its asset, which shows as Missing; compositions
//!   using it keep their layers;
//! - a renamed or moved file (or folder) is followed by its identity
//!   (device and inode, recorded as `sourceFile`/`link.ino`).
//!
//! Sync writes outside Undo history (`Call::DirectWrite`): the files really
//! are there, so ⌘Z must not take them away. The person's own edits stay
//! undoable. Renaming a linked folder in Powermove changes only its name in
//! the project; nothing on disk is ever renamed, moved or deleted here.
use crate::Builtins;
use pm_kernel::{Call, Caller, Reply, Request};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

const SYNCED: &str = pm_environment::here!("Finder", "its folder on disk");
/// A file's identity and version on disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stat {
    pub dev: u64,
    pub ino: u64,
    pub len: u64,
    /// When it was last written, in milliseconds.
    pub mtime: i64,
}

impl Stat {
    /// An asset's `sourceFile`: the file it reads and the version it read.
    fn record(&self) -> Value {
        json!({"dev": self.dev, "ino": self.ino, "mtime": self.mtime})
    }
    /// Whether the file was written since `asset` read it. An asset that
    /// kept no time can't tell.
    fn newer_than(&self, asset: &Value) -> bool {
        asset["sourceFile"]["mtime"].as_i64().is_some_and(|read| {
            read != self.mtime || asset["size"].as_f64().is_some_and(|n| n as u64 != self.len)
        })
    }
}

fn stat(metadata: &std::fs::Metadata) -> Stat {
    use std::os::unix::fs::MetadataExt;
    Stat {
        dev: metadata.dev(),
        ino: metadata.ino(),
        len: metadata.len(),
        mtime: metadata.mtime() * 1000 + metadata.mtime_nsec() / 1_000_000,
    }
}

/// What a linked folder holds on disk: its directories and media files,
/// hidden entries left out. Kept between syncs so an event re-reads only
/// the directories it names.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tree {
    pub root: PathBuf,
    /// Every directory, the root included, with its identity.
    pub dirs: BTreeMap<PathBuf, Stat>,
    pub files: BTreeMap<PathBuf, Stat>,
}

fn hidden(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|n| n.to_string_lossy().starts_with('.'))
}

fn media(path: &Path) -> bool {
    crate::media_import::classify(path).is_some()
}

impl Tree {
    /// Reads the whole folder. `None`: the folder isn't there (moved,
    /// deleted, or its volume is offline).
    pub fn scan(root: &Path) -> Option<Self> {
        let metadata = std::fs::metadata(root).ok().filter(|m| m.is_dir())?;
        let mut tree = Tree {
            root: root.to_path_buf(),
            ..Default::default()
        };
        tree.dirs.insert(root.to_path_buf(), stat(&metadata));
        tree.walk(root);
        Some(tree)
    }

    fn walk(&mut self, dir: &Path) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if hidden(&path) {
                continue;
            }
            // Symbolic links are not followed: a link to a parent would never end.
            let Ok(metadata) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if metadata.is_dir() {
                self.dirs.insert(path.clone(), stat(&metadata));
                self.walk(&path);
            } else if metadata.is_file() && media(&path) {
                self.files.insert(path, stat(&metadata));
            }
        }
    }

    /// Re-reads `dirs` (one level each; a new subdirectory is read whole and
    /// a gone one drops its subtree). Cheap for a large folder: only what an
    /// event named is looked at again.
    pub fn refresh(&mut self, dirs: &BTreeSet<PathBuf>) {
        for dir in dirs {
            if !dir.starts_with(&self.root) {
                continue;
            }
            match std::fs::symlink_metadata(dir).ok().filter(|m| m.is_dir()) {
                None => {
                    self.dirs.retain(|p, _| !p.starts_with(dir));
                    self.files.retain(|p, _| !p.starts_with(dir));
                }
                Some(metadata) => {
                    self.dirs.insert(dir.clone(), stat(&metadata));
                    // Direct children are read again below.
                    let parent_is = |p: &Path| p.parent() == Some(dir.as_path());
                    self.files.retain(|p, _| !parent_is(p));
                    let gone: Vec<PathBuf> = self
                        .dirs
                        .keys()
                        .filter(|p| {
                            parent_is(p) && !std::fs::symlink_metadata(p).is_ok_and(|m| m.is_dir())
                        })
                        .cloned()
                        .collect();
                    for g in gone {
                        self.dirs.retain(|p, _| !p.starts_with(&g));
                        self.files.retain(|p, _| !p.starts_with(&g));
                    }
                    let Ok(entries) = std::fs::read_dir(dir) else {
                        continue;
                    };
                    for entry in entries.flatten() {
                        let path = entry.path();
                        if hidden(&path) {
                            continue;
                        }
                        let Ok(metadata) = std::fs::symlink_metadata(&path) else {
                            continue;
                        };
                        if metadata.is_dir() {
                            if !self.dirs.contains_key(&path) {
                                self.dirs.insert(path.clone(), stat(&metadata));
                                self.walk(&path);
                            }
                        } else if metadata.is_file() && media(&path) {
                            self.files.insert(path, stat(&metadata));
                        }
                    }
                }
            }
        }
    }
}

/// A linked folder as the project records it.
#[derive(Clone, Debug, PartialEq)]
pub struct Linked {
    pub id: String,
    pub name: String,
    pub parent: Option<String>,
    pub path: PathBuf,
    pub ino: u64,
    pub dev: u64,
}

/// The project's linked folders, and which of them are linked roots (a
/// linked folder not inside another linked folder).
pub fn linked(project: &Value) -> (BTreeMap<String, Linked>, Vec<String>) {
    let mut out = BTreeMap::new();
    if let Some(folders) = project.get("assetFolders").and_then(Value::as_object) {
        for (id, f) in folders {
            let Some(path) = f["link"]["path"].as_str().filter(|p| !p.is_empty()) else {
                continue;
            };
            out.insert(
                id.clone(),
                Linked {
                    id: id.clone(),
                    name: f["name"].as_str().unwrap_or_default().to_owned(),
                    parent: f["parent"].as_str().map(str::to_owned),
                    path: PathBuf::from(path),
                    ino: f["link"]["ino"].as_u64().unwrap_or(0),
                    dev: f["link"]["dev"].as_u64().unwrap_or(0),
                },
            );
        }
    }
    let roots = out
        .values()
        .filter(|f| f.parent.as_ref().is_none_or(|p| !out.contains_key(p)))
        .map(|f| f.id.clone())
        .collect();
    (out, roots)
}

/// The folders on disk of every linked root: what to watch.
pub fn roots(project: &Value) -> Vec<(String, PathBuf)> {
    let (folders, roots) = linked(project);
    roots
        .into_iter()
        .map(|id| (id.clone(), folders[&id].path.clone()))
        .collect()
}

/// What a sync changes in the project.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Plan {
    /// New linked folders, parents first: (id, name, parent, path, ino).
    pub new_folders: Vec<(String, String, Option<String>, PathBuf, u64)>,
    /// Linked folders found elsewhere (renamed or moved on disk):
    /// (id, new path, ino, new parent, new name when it followed the disk).
    pub moved_folders: Vec<(String, PathBuf, u64, Option<String>, Option<String>)>,
    /// Linked folders whose directory is gone and that hold nothing now.
    pub removed_folders: Vec<String>,
    /// Files to add as assets, in the folder mirroring their directory.
    pub new_files: Vec<(PathBuf, String)>,
    /// Assets whose file was renamed or moved: (asset, new path, identity,
    /// new folder when it followed the file, new name when it followed the file).
    pub moved_assets: Vec<(String, PathBuf, Stat, Option<String>, Option<String>)>,
    /// Assets whose file was saved again since they read it.
    pub changed_assets: Vec<(String, PathBuf, Stat)>,
    /// Assets whose file is gone: they stay, and show as Missing.
    pub missing: Vec<String>,
}

impl Plan {
    pub fn is_empty(&self) -> bool {
        self.new_folders.is_empty()
            && self.moved_folders.is_empty()
            && self.removed_folders.is_empty()
            && self.new_files.is_empty()
            && self.moved_assets.is_empty()
            && self.changed_assets.is_empty()
    }
}

fn base(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Reconciles the linked root `root` with what is on disk. Pure: reads only
/// `project` and `tree`. `next_id` names new folders.
pub fn plan(project: &Value, root: &str, tree: &Tree, next_id: &mut dyn FnMut() -> String) -> Plan {
    let (folders, _) = linked(project);
    let mut plan = Plan::default();
    let Some(top) = folders.get(root) else {
        return plan;
    };
    if tree.root != top.path {
        let name = (top.name == base(&top.path)).then(|| base(&tree.root));
        if let Some(stat) = tree.dirs.get(&tree.root) {
            plan.moved_folders.push((
                root.into(),
                tree.root.clone(),
                stat.ino,
                top.parent.clone(),
                name,
            ));
        }
    }
    // The linked folders of this root.
    let within = |id: &str| {
        let mut at = Some(id.to_owned());
        let mut guard = 0;
        while let Some(id) = at {
            if id == root {
                return true;
            }
            guard += 1;
            if guard > 4096 {
                return false;
            }
            at = folders.get(&id).and_then(|f| f.parent.clone());
        }
        false
    };
    let directory_ids: BTreeSet<_> = tree.dirs.values().map(|s| (s.dev, s.ino)).collect();
    let directory_inodes: BTreeSet<_> = tree.dirs.values().map(|s| s.ino).collect();
    let mine: BTreeMap<String, Linked> = folders
        .iter()
        .filter(|(id, f)| {
            within(id)
                || (f.ino != 0
                    && (directory_ids.contains(&(f.dev, f.ino))
                        || (f.dev == 0 && directory_inodes.contains(&f.ino))))
        })
        .map(|(id, f)| (id.clone(), f.clone()))
        .collect();
    // Directory → folder, from the recorded paths; then follow moved folders by inode.
    let mut dir_folder: HashMap<PathBuf, String> = HashMap::new();
    dir_folder.insert(tree.root.clone(), root.to_owned());
    for f in mine.values() {
        if f.id != root
            && tree
                .dirs
                .get(&f.path)
                .is_some_and(|s| f.ino == s.ino && (f.dev == 0 || f.dev == s.dev))
        {
            dir_folder.insert(f.path.clone(), f.id.clone());
        }
    }
    let lost: Vec<&Linked> = mine
        .values()
        .filter(|f| f.id != root && !dir_folder.values().any(|id| id == &f.id))
        .collect();
    let by_ino: HashMap<u64, &PathBuf> = tree
        .dirs
        .iter()
        .filter(|(p, _)| !dir_folder.contains_key(*p))
        .map(|(p, s)| (s.ino, p))
        .collect();
    let mut gone_folders = vec![];
    let mut moved_dirs: Vec<(String, PathBuf, u64)> = vec![];
    for f in lost {
        match by_ino.get(&f.ino).filter(|_| f.ino != 0) {
            Some(path) if f.dev == 0 || tree.dirs[*path].dev == f.dev => {
                dir_folder.insert((*path).clone(), f.id.clone());
                moved_dirs.push((f.id.clone(), (*path).clone(), f.ino));
            }
            _ => gone_folders.push(f.id.clone()),
        }
    }
    // New directories, parents first (BTreeMap order puts a parent first).
    // One with no media anywhere inside waits until it has some.
    let holding: BTreeSet<&Path> = tree
        .files
        .keys()
        .flat_map(|file| file.ancestors().skip(1).take_while(|p| *p != tree.root))
        .collect();
    for (dir, s) in &tree.dirs {
        if dir_folder.contains_key(dir) || !holding.contains(dir.as_path()) {
            continue;
        }
        let parent = dir.parent().and_then(|p| dir_folder.get(p)).cloned();
        let Some(parent) = parent else { continue };
        let id = next_id();
        dir_folder.insert(dir.clone(), id.clone());
        plan.new_folders
            .push((id, base(dir), Some(parent), dir.clone(), s.ino));
    }
    for (id, path, ino) in moved_dirs {
        let f = &mine[&id];
        let parent = path.parent().and_then(|p| dir_folder.get(p)).cloned();
        let name = (f.name == base(&f.path) && base(&path) != f.name).then(|| base(&path));
        plan.moved_folders.push((id, path, ino, parent, name));
    }
    // Assets: every asset reading a file under this root, wherever the
    // person filed it, claims its file; the rest are new.
    let identities: BTreeSet<_> = tree.files.values().map(|s| (s.dev, s.ino)).collect();
    let assets = project.get("assets").and_then(Value::as_object);
    let mut claimed: BTreeSet<PathBuf> = BTreeSet::new();
    let mut lost_assets = vec![];
    let mut holds: HashMap<String, usize> = HashMap::new();
    for (id, a) in assets.into_iter().flatten() {
        let folder = a["folder"].as_str().map(str::to_owned);
        if let Some(f) = &folder {
            *holds.entry(f.clone()).or_default() += 1;
        }
        // An item that plays its own copy of a file never follows the file.
        if a.get("originalVersion").is_some()
            || project["nativeMediaVersions"]["owners"].get(id).is_some()
        {
            continue;
        }
        let Some(path) = a["sourcePath"].as_str().map(PathBuf::from) else {
            continue;
        };
        let in_tree = folder.as_ref().is_some_and(|f| mine.contains_key(f));
        let identity = (
            a["sourceFile"]["dev"].as_u64().unwrap_or(0),
            a["sourceFile"]["ino"].as_u64().unwrap_or(0),
        );
        if !path.starts_with(&tree.root)
            && !(in_tree && a.get("sourceFile").is_some())
            && !identities.contains(&identity)
        {
            continue;
        }
        if let Some(s) = tree
            .files
            .get(&path)
            .filter(|s| (s.dev, s.ino) == identity || !identities.contains(&identity))
        {
            if s.newer_than(a) {
                plan.changed_assets.push((id.clone(), path.clone(), *s));
            } else if a["sourceFile"]["ino"].as_u64() != Some(s.ino)
                || a["sourceFile"]["dev"].as_u64() != Some(s.dev)
            {
                plan.moved_assets
                    .push((id.clone(), path.clone(), *s, None, None));
            }
            claimed.insert(path);
        } else {
            lost_assets.push((id.clone(), a, path, folder));
        }
    }
    let unclaimed_by_ino: HashMap<(u64, u64), PathBuf> = tree
        .files
        .iter()
        .filter(|(p, _)| !claimed.contains(*p))
        .map(|(p, s)| ((s.dev, s.ino), p.clone()))
        .collect();
    for (id, a, old, folder) in lost_assets {
        let identity = (
            a["sourceFile"]["dev"].as_u64().unwrap_or(0),
            a["sourceFile"]["ino"].as_u64().unwrap_or(0),
        );
        match unclaimed_by_ino.get(&identity).filter(|_| identity.1 != 0) {
            Some(path) if !claimed.contains(path) => {
                claimed.insert(path.clone());
                let s = tree.files[path];
                // The asset follows its file's folder only when it was in
                // the folder mirroring the file's old directory.
                let old_folder = old.parent().and_then(|p| {
                    folders
                        .values()
                        .find(|f| f.path == p)
                        .map(|f| f.id.clone())
                        .or_else(|| (p == top.path).then(|| root.to_owned()))
                });
                let new_folder = path.parent().and_then(|p| dir_folder.get(p)).cloned();
                let follow = (folder.is_some() && folder == old_folder && new_folder != folder)
                    .then_some(new_folder)
                    .flatten();
                let name = a["name"].as_str().unwrap_or_default();
                let rename = (name == base(&old) && base(path) != name).then(|| base(path));
                if let Some(f) = &folder
                    && follow.is_some()
                    && let Some(n) = holds.get_mut(f)
                {
                    *n -= 1;
                }
                if s.newer_than(a) {
                    plan.changed_assets.push((id.clone(), path.clone(), s));
                }
                plan.moved_assets
                    .push((id.clone(), path.clone(), s, follow, rename));
            }
            _ => plan.missing.push(id.clone()),
        }
    }
    for path in tree.files.keys() {
        if claimed.contains(path) {
            continue;
        }
        if let Some(folder) = path.parent().and_then(|p| dir_folder.get(p)) {
            plan.new_files.push((path.clone(), folder.clone()));
        }
    }
    // A linked folder whose directory is gone goes when nothing is left in
    // it: no asset (a missing file keeps it) and no folder.
    let mut removed: BTreeSet<String> = BTreeSet::new();
    loop {
        let before = removed.len();
        for id in &gone_folders {
            if removed.contains(id) {
                continue;
            }
            let has_assets = holds.get(id).copied().unwrap_or(0) > 0;
            let has_folders = folders.values().any(|f| {
                let parent = plan
                    .moved_folders
                    .iter()
                    .find(|(fid, ..)| fid == &f.id)
                    .map(|(_, _, _, parent, _)| parent.as_deref())
                    .unwrap_or(f.parent.as_deref());
                parent == Some(id.as_str()) && !removed.contains(&f.id)
            }) || project
                .get("assetFolders")
                .and_then(Value::as_object)
                .is_some_and(|all| {
                    all.iter().any(|(fid, f)| {
                        f["parent"].as_str() == Some(id) && !folders.contains_key(fid)
                    })
                });
            if !has_assets && !has_folders {
                removed.insert(id.clone());
            }
        }
        if removed.len() == before {
            break;
        }
    }
    plan.removed_folders = removed.into_iter().collect();
    plan
}

/// An asset record for a linked file: what the panel and layers read, the
/// path it is read from in place, and its identity for following renames.
pub fn asset_record(path: &Path, folder: &str, s: Stat) -> Result<Value, String> {
    // Its times address the file's presentation, as every new import's do.
    let mut asset = crate::media_import::probe(path, pm_media::clip::ClipTiming::Presentation)?;
    if matches!(asset["kind"].as_str(), Some("video" | "audio")) {
        asset["timing"] = json!(pm_media::clip::ClipTiming::imported());
    }
    crate::media_import::mark_new_video(&mut asset, pm_render::footage::detected_camera_log(path));
    asset["folder"] = json!(folder);
    asset["sourceFile"] = s.record();
    Ok(asset)
}

/// What `asset` reads from its file, read again now that the file was saved
/// again. Its name, folder and the person's settings are not among them.
fn reread(asset: &Value, path: &Path, s: Stat) -> Result<Vec<(&'static str, Value)>, String> {
    let timing = crate::media_import::asset_timing(Some(asset));
    let now = crate::media_import::probe(path, timing)?;
    let mut fields = vec![("sourceFile", s.record())];
    for key in [
        "size", "dur", "w", "h", "channels", "sampleRate", "hasAudio", "audioDur",
    ] {
        if let Some(value) = now.get(key) {
            fields.push((key, value.clone()));
        }
    }
    // The same tracks keep which of them the person switched off.
    let tracks = |a: &Value| a["audioStreams"].as_array().map_or(0, Vec::len);
    if tracks(&now) != tracks(asset) {
        fields.push(("audioStreams", now["audioStreams"].clone()));
    }
    Ok(fields)
}

/// What a sync did.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Synced {
    pub failed: Vec<(String, String)>,
    pub added: usize,
    pub moved: usize,
    pub changed: usize,
    pub missing: usize,
    pub folders: usize,
    /// The new files' assets.
    pub assets: Vec<String>,
}

const ATTEMPTS: usize = 40;
const WAIT: std::time::Duration = std::time::Duration::from_millis(100);

fn path_of(parts: &[&str]) -> Vec<pm_model::PathPart> {
    parts
        .iter()
        .map(|p| pm_model::PathPart::Key((*p).into()))
        .collect()
}

/// One member of the project to write (`None`: to remove).
type Write = (Vec<String>, Option<Value>);
/// Reads a new file as an asset ([`asset_record`]).
type Reader<'a> = dyn FnMut(&Path, &str, Stat) -> Result<Value, String> + 'a;

/// What `plan` writes in the project, reading the new and the changed files.
fn writes(
    project: &Value,
    plan: &Plan,
    tree: &Tree,
    cancel: &AtomicBool,
    read: &mut Reader,
    done: &mut Synced,
) -> Result<Vec<Write>, String> {
    let mut out: Vec<Write> = vec![];
    let mut set = |parts: &[&str], value: Value| {
        out.push((parts.iter().map(|p| (*p).to_owned()).collect(), Some(value)));
    };
    for (id, name, parent, path, ino) in &plan.new_folders {
        set(
            &["assetFolders", id],
            json!({"id": id, "name": name, "parent": parent,
                "link": {"path": path.to_string_lossy(), "ino": ino, "dev": tree.dirs[path].dev}}),
        );
        done.folders += 1;
    }
    for (id, path, ino, parent, name) in &plan.moved_folders {
        set(
            &["assetFolders", id, "link"],
            json!({"path": path.to_string_lossy(), "ino": ino, "dev": tree.dirs[path].dev}),
        );
        if let Some(parent) = parent {
            set(&["assetFolders", id, "parent"], json!(parent));
        }
        if let Some(name) = name {
            set(&["assetFolders", id, "name"], json!(name));
        }
        done.folders += 1;
    }
    for (id, path, s, folder, name) in &plan.moved_assets {
        set(&["assets", id, "sourcePath"], json!(path.to_string_lossy()));
        // One that was also saved again keeps the version it read until it
        // is read again below.
        if !plan.changed_assets.iter().any(|(changed, ..)| changed == id) {
            set(&["assets", id, "sourceFile"], s.record());
        }
        if let Some(folder) = folder {
            set(&["assets", id, "folder"], json!(folder));
        }
        if let Some(name) = name {
            set(&["assets", id, "name"], json!(name));
        }
        done.moved += 1;
    }
    for (id, path, s) in &plan.changed_assets {
        if cancel.load(Ordering::Acquire) {
            return Err("Cancelled".into());
        }
        // A file still being written fails to read; its last write brings it.
        if let Ok(fields) = reread(&project["assets"][id], path, *s) {
            for (key, value) in fields {
                set(&["assets", id, key], value);
            }
            done.changed += 1;
        }
    }
    for (path, folder) in &plan.new_files {
        if cancel.load(Ordering::Acquire) {
            return Err("Cancelled".into());
        }
        let mut record = match read(path, folder, tree.files[path]) {
            Ok(record) => record,
            Err(error) => {
                done.failed.push((base(path), error));
                continue;
            }
        };
        let id = pm_kernel::new_id("a");
        record["id"] = json!(id);
        set(&["assets", &id], record);
        done.assets.push(id);
        done.added += 1;
    }
    for id in &plan.removed_folders {
        out.push((vec!["assetFolders".into(), id.clone()], None));
    }
    Ok(out)
}

impl Builtins {
    fn project_json(
        &self,
        document: u64,
    ) -> Result<(std::sync::Arc<pm_kernel::Published>, Value), String> {
        let published = self
            .broker
            .kernel
            .published(&self.broker.project)
            .ok_or("The project closed")?;
        if published.snapshot.doc_id != document {
            return Err("Another project is open".into());
        }
        let root = published
            .snapshot
            .document
            .to_value()
            .ok_or("The project could not be read")?;
        let wire = crate::data::wire(&root);
        Ok((published, wire))
    }

    /// Links folders on disk into the project: Import Folder… and folders
    /// dropped on the window. One Undo step. Blocks for reading their files;
    /// run it on a worker. A folder the project already links is not linked
    /// twice.
    pub(crate) fn link_folders(
        &self,
        document: u64,
        paths: &[PathBuf],
        into: Option<&str>,
        progress: &crate::media_import::ImportProgress,
        cancel: &AtomicBool,
    ) -> Result<crate::media_import::Outcome, String> {
        let mut trees = vec![];
        let mut unread = vec![];
        for path in paths {
            match path.canonicalize().ok().and_then(|root| Tree::scan(&root)) {
                Some(tree) => trees.push(tree),
                None => unread.push((base(path), "The folder can’t be read".to_owned())),
            }
        }
        let total = trees.iter().map(|tree| tree.files.len()).sum();
        // What was read is kept: a busy project is tried again, its files are not.
        let mut records: HashMap<PathBuf, Result<Value, String>> = HashMap::new();
        for attempt in 0..ATTEMPTS {
            let (published, mut project) = self.project_json(document)?;
            if published.entry.is_some() {
                std::thread::sleep(WAIT);
                continue;
            }
            if into.is_some_and(|into| project["assetFolders"].get(into).is_none()) {
                return Err("The folder to import into is gone".into());
            }
            for map in ["assetFolders", "assets"] {
                if !project[map].is_object() {
                    project[map] = json!({});
                }
            }
            let mut outcome = crate::media_import::Outcome {
                failed: unread.clone(),
                ..Default::default()
            };
            let mut names = vec![];
            for tree in &trees {
                let name = base(&tree.root);
                let s = tree.dirs[&tree.root];
                let (known, _) = linked(&project);
                if known.values().any(|f| f.path == tree.root) {
                    outcome.notes.push(format!("“{name}” is already in sync with {SYNCED}"));
                    continue;
                }
                let id = pm_kernel::new_id("f");
                project["assetFolders"][&id] = json!({"id": id, "name": name, "parent": into,
                    "link": {"path": tree.root.to_string_lossy(), "ino": s.ino, "dev": s.dev}});
                let plan = plan(&project, &id, tree, &mut || pm_kernel::new_id("f"));
                let mut done = Synced::default();
                let mut read = |path: &Path, folder: &str, s: Stat| {
                    if !records.contains_key(path) {
                        progress.set(records.len(), total, &base(path));
                        records.insert(path.to_path_buf(), asset_record(path, folder, s));
                    }
                    let mut record = records[path].clone()?;
                    record["folder"] = json!(folder);
                    Ok(record)
                };
                let writes = match writes(&project, &plan, tree, cancel, &mut read, &mut done) {
                    Ok(writes) => writes,
                    Err(_) => {
                        outcome.cancelled = true;
                        outcome.imported.clear();
                        outcome.assets.clear();
                        outcome.notes.clear();
                        return Ok(outcome);
                    }
                };
                for (parts, value) in writes {
                    let (last, parents) = parts.split_last().ok_or("Nothing to write")?;
                    let mut at = &mut project;
                    for part in parents {
                        at = &mut at[part.as_str()];
                    }
                    match value {
                        Some(value) => at[last.as_str()] = value,
                        None => {
                            at.as_object_mut().and_then(|map| map.remove(last));
                        }
                    }
                }
                for id in &done.assets {
                    let name = project["assets"][id]["name"].as_str().unwrap_or_default();
                    outcome.imported.push(name.to_owned());
                }
                outcome.assets.extend(done.assets);
                outcome.failed.extend(done.failed);
                outcome.notes.push(format!("“{name}” stays in sync with {SYNCED}"));
                names.push(name);
            }
            progress.set(total, total, "");
            if names.is_empty() {
                return Ok(outcome);
            }
            let label = match names.as_slice() {
                [name] => format!("Import Folder “{name}”"),
                _ => "Import Folders".into(),
            };
            let restore = Call::Restore {
                fonts: None,
                project: crate::data::model(&project)?,
                label,
                expected_revision: published.revision(),
                expected_document: document,
            };
            let reply = self
                .broker
                .kernel
                .call(
                    &self.broker.project,
                    Request::new(Caller::native(), restore),
                )
                .wait()
                .ok_or("The project closed")?;
            match reply.map(|ack| ack.reply) {
                Ok(Reply::Throw(_)) | Err(_) if attempt + 1 < ATTEMPTS => std::thread::sleep(WAIT),
                Ok(Reply::Throw(error)) => return Err(error.to_string()),
                Err(error) => return Err(error.to_string()),
                Ok(_) => return Ok(outcome),
            }
        }
        Err("Finish the current edit, then import the folder again".into())
    }

    /// Syncs the linked root `root` with `tree`, outside Undo history.
    /// Blocks for probing new files; run it on a worker.
    pub fn sync_linked(
        &self,
        document: u64,
        root: &str,
        tree: &Tree,
        cancel: &AtomicBool,
    ) -> Result<Synced, String> {
        for _ in 0..ATTEMPTS {
            let (published, project) = self.project_json(document)?;
            // Never fold into the person's open edit (it would become part
            // of their Undo step): wait for it to close.
            if published.entry.is_some() {
                std::thread::sleep(WAIT);
                continue;
            }
            let plan = plan(&project, root, tree, &mut || pm_kernel::new_id("f"));
            let mut done = Synced {
                missing: plan.missing.len(),
                ..Default::default()
            };
            if plan.is_empty() {
                return Ok(done);
            }
            let writes = writes(&project, &plan, tree, cancel, &mut asset_record, &mut done)?;
            // A file still being copied in fails to read, and its last write
            // brings it: only a model's own fault is worth saying.
            done.failed.retain(|(file, _)| {
                crate::media_import::classify(Path::new(file)).is_some_and(|(kind, _)| kind == "model")
            });
            let ops = writes
                .iter()
                .map(|(parts, value)| {
                    let path = path_of(&parts.iter().map(String::as_str).collect::<Vec<_>>());
                    Ok(pm_model::Op::Leaf(match value {
                        Some(value) => pm_model::Patch::set(path, crate::data::model(value)?),
                        None => pm_model::Patch::delete(path),
                    }))
                })
                .collect::<Result<Vec<_>, String>>()?;
            if ops.is_empty() {
                return Ok(done);
            }
            let reply = self
                .broker
                .kernel
                .call(
                    &self.broker.project,
                    Request::new(Caller::native(), Call::DirectWrite { ops })
                        .with_document(document)
                        .outside_revision(published.revision()),
                )
                .wait()
                .ok_or("The project closed")?;
            match reply.map(|ack| ack.reply) {
                Ok(Reply::Throw(_)) | Err(_) => std::thread::sleep(WAIT),
                Ok(_) => return Ok(done),
            }
        }
        Err("The project stayed busy".into())
    }
}

#[cfg(target_os = "linux")]
#[path = "linked_folders/linux.rs"]
pub mod watch;

#[cfg(target_os = "macos")]
pub mod watch {
    //! FSEvents on a folder tree, delivered on a private dispatch queue.
    use std::ffi::{CStr, c_char, c_void};
    use std::path::PathBuf;

    type Ref = *mut c_void;
    #[repr(C)]
    struct Context {
        version: isize,
        info: *mut c_void,
        retain: *const c_void,
        release: *const c_void,
        copy_description: *const c_void,
    }
    type Callback = extern "C" fn(Ref, *mut c_void, usize, *mut c_void, *const u32, *const u64);
    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        static kCFTypeArrayCallBacks: c_void;
        fn CFStringCreateWithBytes(a: Ref, b: *const u8, n: isize, enc: u32, ext: u8) -> Ref;
        fn CFArrayCreate(a: Ref, v: *const Ref, n: isize, cb: *const c_void) -> Ref;
        fn CFRelease(r: Ref);
    }
    #[link(name = "CoreServices", kind = "framework")]
    unsafe extern "C" {
        fn FSEventStreamCreate(
            a: Ref,
            cb: Callback,
            ctx: *mut Context,
            paths: Ref,
            since: u64,
            latency: f64,
            flags: u32,
        ) -> Ref;
        fn FSEventStreamSetDispatchQueue(s: Ref, q: Ref);
        fn FSEventStreamStart(s: Ref) -> u8;
        fn FSEventStreamStop(s: Ref);
        fn FSEventStreamInvalidate(s: Ref);
        fn FSEventStreamRelease(s: Ref);
    }
    unsafe extern "C" {
        fn dispatch_queue_create(label: *const c_char, attr: Ref) -> Ref;
        fn dispatch_release(q: Ref);
        fn dispatch_sync_f(q: Ref, context: Ref, work: extern "C" fn(Ref));
    }
    const UTF8: u32 = 0x0800_0100;
    const SINCE_NOW: u64 = u64::MAX;
    const NO_DEFER: u32 = 0x2;
    const WATCH_ROOT: u32 = 0x4;
    const FILE_EVENTS: u32 = 0x10;
    /// The event's subtree must be read again (events were coalesced or dropped).
    pub const MUST_SCAN: u32 = 0x1 | 0x2 | 0x4;
    /// The watched folder itself moved or went.
    pub const ROOT_CHANGED: u32 = 0x20;

    /// One change: the path and its FSEvents flags.
    pub type Event = (PathBuf, u32);
    type Sink = Box<dyn Fn(Vec<Event>) + Send>;

    /// Watches folders until dropped. Events arrive on the stream's own
    /// queue, never the UI thread, `latency` seconds after the first of a
    /// burst (FSEvents coalesces them).
    pub struct Watch {
        stream: Ref,
        queue: Ref,
        sink: *mut Sink,
    }
    unsafe impl Send for Watch {}

    extern "C" fn deliver(
        _: Ref,
        info: *mut c_void,
        count: usize,
        paths: *mut c_void,
        flags: *const u32,
        _: *const u64,
    ) {
        // SAFETY: FSEvents passes `count` C strings and flags (no CF types
        // flag); `info` is the sink this watch owns until it is released.
        let events = unsafe {
            let paths = std::slice::from_raw_parts(paths as *const *const c_char, count);
            let flags = std::slice::from_raw_parts(flags, count);
            paths
                .iter()
                .zip(flags)
                .map(|(p, f)| {
                    (
                        PathBuf::from(CStr::from_ptr(*p).to_string_lossy().into_owned()),
                        *f,
                    )
                })
                .collect()
        };
        let sink = unsafe { &*(info as *const Sink) };
        sink(events);
    }

    impl Watch {
        pub fn new(
            paths: &[PathBuf],
            latency: f64,
            sink: impl Fn(Vec<Event>) + Send + 'static,
        ) -> Option<Self> {
            if paths.is_empty() {
                return None;
            }
            // SAFETY: plain CoreFoundation/FSEvents calls; every created
            // object is released here or in Drop.
            unsafe {
                let strings: Vec<Ref> = paths
                    .iter()
                    .map(|p| {
                        let s = p.to_string_lossy();
                        CFStringCreateWithBytes(
                            std::ptr::null_mut(),
                            s.as_ptr(),
                            s.len() as isize,
                            UTF8,
                            0,
                        )
                    })
                    .collect();
                let array = CFArrayCreate(
                    std::ptr::null_mut(),
                    strings.as_ptr(),
                    strings.len() as isize,
                    &kCFTypeArrayCallBacks,
                );
                for s in strings {
                    CFRelease(s);
                }
                let sink: *mut Sink = Box::into_raw(Box::new(Box::new(sink)));
                let mut context = Context {
                    version: 0,
                    info: sink as *mut c_void,
                    retain: std::ptr::null(),
                    release: std::ptr::null(),
                    copy_description: std::ptr::null(),
                };
                let stream = FSEventStreamCreate(
                    std::ptr::null_mut(),
                    deliver,
                    &mut context,
                    array,
                    SINCE_NOW,
                    latency,
                    NO_DEFER | WATCH_ROOT | FILE_EVENTS,
                );
                CFRelease(array);
                if stream.is_null() {
                    drop(Box::from_raw(sink));
                    return None;
                }
                let queue = dispatch_queue_create(
                    c"com.powermove.linked-folders".as_ptr(),
                    std::ptr::null_mut(),
                );
                FSEventStreamSetDispatchQueue(stream, queue);
                if FSEventStreamStart(stream) == 0 {
                    FSEventStreamInvalidate(stream);
                    FSEventStreamRelease(stream);
                    dispatch_release(queue);
                    drop(Box::from_raw(sink));
                    return None;
                }
                Some(Self {
                    stream,
                    queue,
                    sink,
                })
            }
        }
    }

    extern "C" fn drained(_: Ref) {}

    impl Drop for Watch {
        fn drop(&mut self) {
            // SAFETY: Stop + Invalidate guarantee no callback runs after
            // they return, so the sink can be freed.
            unsafe {
                FSEventStreamStop(self.stream);
                FSEventStreamInvalidate(self.stream);
                dispatch_sync_f(self.queue, std::ptr::null_mut(), drained);
                FSEventStreamRelease(self.stream);
                dispatch_release(self.queue);
                drop(Box::from_raw(self.sink));
            }
        }
    }
}

/// The directories to read again for `events` under `root`: an event names
/// a file or folder, so its parent is read (and the folder itself, when it
/// is one). `None`: read the whole tree again.
pub fn dirty_dirs(root: &Path, events: &[(PathBuf, u32)]) -> Option<BTreeSet<PathBuf>> {
    #[cfg(target_os = "macos")]
    let (must, root_changed) = (watch::MUST_SCAN, watch::ROOT_CHANGED);
    #[cfg(not(target_os = "macos"))]
    let (must, root_changed) = (0x7, 0x20);
    let mut dirs = BTreeSet::new();
    for (path, flags) in events {
        if flags & (must | root_changed) != 0 {
            return None;
        }
        if !path.starts_with(root) {
            continue;
        }
        if path.is_dir() {
            dirs.insert(path.clone());
        }
        if let Some(parent) = path.parent().filter(|p| p.starts_with(root)) {
            dirs.insert(parent.to_path_buf());
        }
    }
    Some(dirs)
}

#[cfg(test)]
mod tests;
