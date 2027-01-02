//! The files a shared project names (footage, fonts, comment files), where
//! this Mac has them to send, and where a pull puts them.
//!
//! A hash is not access. What a pull needs is asked of the cloud first, by
//! project, and only for what it says is this project's is anything on this
//! Mac looked at.
use pm_environment::here;
use super::{lock::FONTS, small};
use crate::{
    Error, FileError, Problem, Result,
    transfer::{Outgoing, Source},
    wire::Sha256,
};
use pm_model::{
    JsString, Map, Value,
    container::{self, ReadOptions},
    json::parse_bytes,
    shared_tree::{self, Files, Media, Sequence},
};
use pm_project_history::{Brought, ProjectHistory};
use pm_text::{
    font::FontBytes,
    project_fonts::{FontSet, FontsLock, LockedFace, MAX_FONT_BYTES},
};
use sha2::{Digest, Sha256 as Sha256Hasher};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs,
    path::{Path, PathBuf},
};

/// A file a version of the project names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Named {
    /// As the person knows it.
    pub name: String,
    pub size: Option<u64>,
    pub kind: Kind,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Footage,
    /// A small copy of footage.
    Small,
    Font,
    Comment,
}
/// Whether every asset of `files`, and every file kept with a comment, says
/// which bytes it is.
pub(super) fn all_said(files: &Files) -> Result<bool> {
    let assets = files.keys().filter(|path| path.starts_with("assets/")).count();
    let said = |path: &String| {
        let thread = value(files, path);
        let kept = thread.as_ref().and_then(|t| Some(t.get("files")?.as_array()?.len()));
        kept.unwrap_or(0) == comment_files(thread.as_ref()).len()
    };
    Ok(assets == shared_tree::media(files).map_err(here)?.len()
        && files.keys().filter(|path| path.starts_with("comments/")).all(said))
}
/// Every file `files` names, by its hash: the ones the server asks for.
pub fn named(files: &Files) -> Result<BTreeMap<Sha256, Named>> {
    let mut out = BTreeMap::new();
    let mut add = |sha256: &str, name: String, size, kind| -> Result<()> {
        let sha256 = Sha256::new(sha256).ok_or_else(unreadable)?;
        let name = crate::wire::shown(&name);
        out.entry(sha256).or_insert(Named { name, size, kind });
        Ok(())
    };
    let mut small = shared_tree::proxies(files).map_err(here)?;
    for (id, media) in shared_tree::media(files).map_err(here)? {
        let asset = asset(files, &id);
        let name = asset.as_ref().and_then(|a| a.get("name")?.as_str().map(str::to_owned));
        let name = name.unwrap_or_else(|| "Untitled".into());
        let small = small.remove(&id).filter(|(small, _)| !small::itself(&media, small));
        if let Some((sha256, length)) = small {
            add(&sha256, name.clone(), Some(length), Kind::Small)?;
        }
        match media {
            Media::Bytes { sha256, length } => add(&sha256, name, Some(length), Kind::Footage)?,
            Media::Sequence(sequence) => {
                for (n, sha256, length) in &sequence.frames {
                    add(sha256, format!("{name} {n}"), Some(*length), Kind::Footage)?;
                }
            }
        }
    }
    for (sha256, length) in originals(files) {
        add(&sha256, "Untitled".into(), Some(length), Kind::Footage)?;
    }
    for (_, _, face) in fonts(files)?.files() {
        let name = face.descriptors.postscript_name.clone();
        add(&face.sha256, name, None, Kind::Font)?;
    }
    for path in files.keys().filter(|p| p.starts_with("comments/")) {
        for file in comment_files(value(files, path).as_ref()) {
            add(&file.sha256, file.name, Some(file.length), Kind::Comment)?;
        }
    }
    Ok(out)
}
/// The originals the project's versions of its media name.
pub(super) fn originals(files: &Files) -> BTreeMap<String, u64> {
    let versions = value(files, "media-versions.json");
    let records = versions.as_ref().and_then(|v| v.get("originals")?.as_object());
    (records.into_iter().flat_map(|records| records.values()))
        .filter_map(|record| {
            let length = record.get("length")?.as_f64()? as u64;
            Some((record.get("sha256")?.as_str()?.to_owned(), length))
        })
        .collect()
}
pub fn fonts(files: &Files) -> Result<FontsLock> {
    let Some(bytes) = files.get(FONTS) else {
        return Ok(FontsLock::default());
    };
    let value = serde_json::from_slice(bytes).map_err(|_| unreadable())?;
    Ok(FontsLock::from_value(&value).0)
}
/// Whether the file at `path` is a font text can be set in, as one of the
/// faces `lock` says `sha256` has.
pub(super) fn is_font(lock: &FontsLock, sha256: &Sha256, path: &Path) -> bool {
    let mut its = FontsLock::default();
    for (family, style, face) in lock.files().filter(|(_, _, face)| face.sha256 == sha256.as_str()) {
        its.insert(family, style, LockedFace::File(face.clone()));
    }
    let read = |_: &str| {
        let size = path.metadata().ok()?.len();
        (size <= MAX_FONT_BYTES as u64).then(|| fs::read(path).ok().map(FontBytes::new))?
    };
    FontSet::load(&its, read).0.is_some_and(|set| !set.faces().is_empty())
}
/// The record in one file of the tree.
fn value(files: &Files, path: &str) -> Option<Value> {
    let mut file = parse_bytes(files.get(path)?).ok()?;
    file.as_object_mut()?.remove("value")
}
/// The record of the asset `id`.
pub(super) fn asset(files: &Files, id: &str) -> Option<Value> {
    value(files, &format!("assets/{}.json", shared_tree::encode_name(&JsString::from(id))))
}
/// The files kept with the comments of the open `project`.
pub(super) fn kept_with_comments(project: &Value) -> impl Iterator<Item = &Value> {
    let threads = project.get("comments").and_then(Value::as_array).into_iter().flatten();
    threads.filter_map(|thread| thread.get("files")?.as_array()).flatten()
}
struct CommentFile {
    sha256: String,
    length: u64,
    name: String,
}
fn comment_files(thread: Option<&Value>) -> Vec<CommentFile> {
    let files = thread.and_then(|t| t.get("files")?.as_array());
    (files.into_iter().flatten())
        .filter_map(|file| {
            Some(CommentFile {
                sha256: file.get("sha256")?.as_str()?.to_owned(),
                length: file.get("length")?.as_f64()? as u64,
                name: file.get("name")?.as_str()?.to_owned(),
            })
        })
        .collect()
}
fn unreadable() -> Error {
    Error::Here("The shared project can’t be read.".into())
}
pub(super) fn here(e: impl std::fmt::Display) -> Error {
    Error::Here(e.to_string())
}

/// Where this Mac has a project's files.
pub(super) struct Places<'a> {
    history: &'a ProjectHistory,
    profile: &'a Path,
    /// Inside the project file: by hash, where and how much.
    embedded: HashMap<String, (PathBuf, u64, u64)>,
    brought: Brought,
    /// By hash, what the person put in the project or the cloud gave it.
    ours: BTreeSet<String>,
    /// The asset ids whose bytes the project file has, with their hash.
    pub in_file: BTreeMap<String, String>,
    /// Footage the project links to and comment files, by hash.
    linked: HashMap<String, PathBuf>,
    /// Named by someone who never gave them, so never looked for.
    not_ours: BTreeSet<String>,
}
impl<'a> Places<'a> {
    pub fn look(profile: &'a Path, history: &'a ProjectHistory, open: &Value) -> Result<Self> {
        let small = || {
            let all = history.small_copies().into_iter();
            all.filter_map(|(of, copy)| copy.filter(|copy| copy.sha256 != of))
        };
        let mut out = Self {
            history,
            profile,
            embedded: HashMap::new(),
            brought: history.brought(),
            // Those are made here, of what is theirs.
            ours: small().map(|copy| copy.sha256).collect(),
            in_file: BTreeMap::new(),
            linked: placed(profile, history.id())
                .chain(small().map(|copy| (copy.sha256, copy.path)))
                .chain(history.pending_media().linked())
                .collect(),
            not_ours: history.not_ours().map_err(here)?,
        };
        if let Some(saved) = history.sidecar().map_err(here)?.file
            && let Ok(file) = fs::File::open(&saved.path)
        {
            // What is sent is hashed on its way.
            let options = ReadOptions { verify_media: false };
            let read = container::read_container(&file, options).map_err(here)?;
            for item in read.media.iter().chain(&read.archived_media) {
                if let (Some(id), Some(sha256)) = (item.id.as_str(), &item.sha256) {
                    let at = (saved.path.clone(), item.offset, item.length);
                    out.embedded.insert(sha256.clone(), at);
                    if out.brought.embedded(Some(id), sha256) {
                        out.ours.insert(sha256.clone());
                    }
                    out.in_file.insert(id.to_owned(), sha256.clone());
                }
            }
        }
        for file in kept_with_comments(open) {
            let text = |name| file.get(name).and_then(Value::as_str);
            if let (Some(sha256), Some(path)) = (text("sha256"), text("path")) {
                out.linked.entry(sha256.to_owned()).or_insert_with(|| path.into());
            }
        }
        Ok(out)
    }
    /// Whether it may leave this Mac.
    pub fn ours(&self, sha256: &Sha256) -> bool {
        let hash = sha256.as_str();
        !self.not_ours.contains(hash) && (self.ours.contains(hash) || self.brought.files.contains(hash))
    }
    /// Whether the frames the file with these bytes points to may.
    pub fn sequence(&self, says: &[u8]) -> bool {
        self.brought.sequence(says)
    }
    /// Whether the person said to share the project without it.
    pub fn left(&self, sha256: &Sha256) -> bool {
        !self.ours(sha256) && self.brought.left.contains(sha256.as_str())
    }
    /// Where `sha256` is, and its size, when it may leave this Mac.
    pub fn find(&self, sha256: &Sha256) -> Option<(Source, u64)> {
        self.ours(sha256).then(|| self.somewhere(sha256))?
    }
    /// The same for a file that may not.
    pub fn somewhere(&self, sha256: &Sha256) -> Option<(Source, u64)> {
        let hash = sha256.as_str();
        if self.not_ours.contains(hash) {
            return None;
        }
        (self.history.pending_media().path(hash).and_then(file))
            .or_else(|| {
                let (path, offset, size) = self.embedded.get(hash)?.clone();
                Some((Source::Within { path, offset }, size))
            })
            .or_else(|| file(self.linked.get(hash)?.clone()))
            .or_else(|| file(self.whole(sha256)?))
            .or_else(|| file(font(self.profile, sha256)))
    }
    /// A whole file of its own that has the bytes.
    pub fn whole(&self, sha256: &Sha256) -> Option<PathBuf> {
        let cached = || cached(self.profile, sha256);
        let retained = Some(retained(self.profile, sha256)).filter(|path| path.is_file());
        retained.or_else(cached)
    }
    /// Whether it is a file of the person's own, whose disk may be away.
    pub fn persons(&self, sha256: &Sha256, downloaded: &BTreeSet<String>) -> bool {
        !self.not_ours.contains(sha256.as_str()) && !downloaded.contains(sha256.as_str())
    }
    /// The same for a file nobody asked the cloud about just now, or that it
    /// can't give: only one that is the project's own.
    pub fn own(&self, sha256: &Sha256) -> Option<PathBuf> {
        let linked = || self.linked.get(sha256.as_str()).filter(|path| path.is_file()).cloned();
        self.ours(sha256).then(|| self.whole(sha256).or_else(linked))?
    }
    /// The file to send for `sha256`.
    pub fn outgoing(&self, sha256: &Sha256, named: &Named) -> Result<Outgoing> {
        let missing = || {
            Error::File(FileError {
                name: named.name.clone(),
                problem: Problem::Missing,
            })
        };
        let (source, size) = self.find(sha256).ok_or_else(missing)?;
        if named.size.is_some_and(|said| said != size) {
            return Err(missing());
        }
        Ok(Outgoing {
            sha256: sha256.clone(),
            size,
            name: named.name.clone(),
            source,
        })
    }
}

fn file(path: PathBuf) -> Option<(Source, u64)> {
    let size = fs::metadata(&path).ok().filter(|m| m.is_file())?.len();
    Some((Source::File(path), size))
}

/// Downloads under way: never where anything reads media.
pub(super) fn incoming(profile: &Path) -> PathBuf {
    profile.join("media-cache/incoming")
}
/// Where the app keeps originals its documents name by version.
pub(super) fn retained(profile: &Path, sha256: &Sha256) -> PathBuf {
    profile.join("media/retained").join(sha256.as_str())
}
pub(super) fn font(profile: &Path, sha256: &Sha256) -> PathBuf {
    profile.join("font-cache").join(sha256.as_str())
}
/// The media cache's own copy: its name is the hash and the file's kind.
fn cached(profile: &Path, sha256: &Sha256) -> Option<PathBuf> {
    let objects = fs::read_dir(profile.join("media-cache/objects")).ok()?;
    (objects.flatten())
        .map(|e| e.path())
        .find(|p| p.file_stem().is_some_and(|name| name == sha256.as_str()) && p.is_file())
}
/// Its place in the media cache: `<hash>.<the original's extension>`.
pub(super) fn object(profile: &Path, sha256: &Sha256, extension: Option<&str>) -> PathBuf {
    let plain = |e: &&str| (1..=8).contains(&e.len()) && e.bytes().all(|b| b.is_ascii_alphanumeric());
    let extension = extension.filter(plain).unwrap_or("media").to_ascii_lowercase();
    profile.join("media-cache/objects").join(format!("{sha256}.{extension}"))
}
/// Its place, by the name the person knows it by.
pub(super) fn footage(profile: &Path, sha256: &Sha256, name: &str) -> PathBuf {
    object(profile, sha256, Path::new(name).extension().and_then(|e| e.to_str()))
}
/// Where project `id`'s image sequences are put together from their frames.
fn sequences(profile: &Path, id: &str) -> PathBuf {
    profile.join("media/sequences").join(id)
}
/// What each frame in such a folder holds.
const FRAMES: &str = "frames.json";
/// The frames there, by hash.
fn placed(profile: &Path, id: &str) -> impl Iterator<Item = (String, PathBuf)> {
    let folders = fs::read_dir(sequences(profile, id)).into_iter().flatten().flatten();
    folders.map(|folder| folder.path()).flat_map(|folder| {
        let there = fs::read(folder.join(FRAMES)).unwrap_or_default();
        let there: BTreeMap<String, String> = serde_json::from_slice(&there).unwrap_or_default();
        there.into_iter().map(move |(name, sha256)| (sha256, folder.join(name)))
    })
}
/// Puts a downloaded file in its place, once: a clone where the disk can, so
/// two places cost the bytes once.
pub(super) fn put(from: &Path, to: &Path) -> std::io::Result<()> {
    if to.is_file() {
        return Ok(());
    }
    let folder = to.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
    fs::create_dir_all(folder)?;
    let bringing = folder.join(format!(".{}.bringing", to.file_name().unwrap_or_default().display()));
    fs::copy(from, &bringing)?;
    fs::File::open(&bringing)?.sync_all()?;
    fs::rename(&bringing, to)
}

/// Notes that this project needs `files` on this Mac: until the person
/// removes them, no clean-up of the media cache takes them.
pub(super) fn keep<'a>(
    history: &ProjectHistory,
    files: impl Iterator<Item = &'a Sha256>,
) -> Result<()> {
    let mut all = kept(history.dir());
    let before = all.len();
    all.extend(files.map(|sha256| sha256.to_string()));
    if all.len() == before {
        return Ok(());
    }
    let path = history.dir().join(KEPT);
    let writing = path.with_extension("writing");
    let write = || -> std::io::Result<()> {
        fs::write(&writing, serde_json::to_vec(&all)?)?;
        fs::File::open(&writing)?.sync_all()?;
        fs::rename(&writing, &path)
    };
    write().map_err(here)
}
const KEPT: &str = "downloads.json";
pub(super) fn kept(project: &Path) -> BTreeSet<String> {
    let bytes = fs::read(project.join(KEPT)).unwrap_or_default();
    serde_json::from_slice(&bytes).unwrap_or_default()
}
/// The hashes of every file downloaded for a project that is on this Mac.
pub fn kept_files(profile: &Path) -> BTreeSet<String> {
    let projects = fs::read_dir(profile.join(pm_project_history::FOLDER));
    projects.into_iter().flatten().flatten().flat_map(|project| kept(&project.path())).collect()
}

/// Says in `project` where the files that `arrived` are. What the others said
/// of where they had them never came.
pub(super) fn point(
    project: &mut Value,
    files: &Files,
    arrived: &BTreeMap<Sha256, PathBuf>,
    profile: &Path,
    id: &str,
) -> Result<()> {
    let at = |hash: &str| Some(arrived.get(&Sha256::new(hash)?)?.clone());
    let disk = |e: std::io::Error| {
        eprintln!("[cloud] a file can't be put in place: {e}");
        Error::Here(here!("A file of the project can’t be put on this Mac’s disk.").into())
    };
    // The app looks for these among its own.
    let versions = originals(files);
    let (mut sequences, mut footage) = (vec![], HashMap::new());
    for (hash, path) in versions.keys().filter_map(|hash| Some((hash, at(hash)?))) {
        let sha256 = Sha256::new(hash).ok_or_else(unreadable)?;
        // One still on its way is put there when it comes.
        if path.is_file() {
            put(&path, &retained(profile, &sha256)).map_err(disk)?;
        }
    }
    for (asset, media) in shared_tree::media(files).map_err(here)? {
        let sha256 = match media {
            Media::Bytes { sha256, .. } => sha256,
            Media::Sequence(sequence) => {
                sequences.extend(
                    place_sequence(project, &asset, &sequence, &at, profile, id).map_err(disk)?,
                );
                continue;
            }
        };
        let assets = member(project, "assets").and_then(Value::as_object_mut);
        let asset = assets.and_then(|assets| assets.get_mut(&asset)?.as_object_mut());
        let Some(asset) = asset else { continue };
        if let Some(path) = at(&sha256).filter(|_| !versions.contains_key(&sha256)) {
            asset.insert("sourcePath", Value::from(&*path.to_string_lossy()));
        }
        if let Some(path) = asset.get("sourcePath").and_then(Value::as_str) {
            footage.insert(sha256, PathBuf::from(path));
        }
    }
    if !sequences.is_empty() {
        let history = ProjectHistory::open(profile, id)?;
        history.bring(|brought| brought.sequences.extend(sequences))?;
    }
    // Footage the project had here already is where it was.
    point_comments(project, |sha256, there| {
        at(sha256.as_str()).or_else(|| footage.get(sha256.as_str()).filter(|_| !there).cloned())
    });
    Ok(())
}
/// Says in the comments of `project` where their files are, by hash and
/// whether that is said already.
pub(super) fn point_comments(project: &mut Value, at: impl Fn(&Sha256, bool) -> Option<PathBuf>) {
    let threads = member(project, "comments").and_then(Value::as_array_mut);
    for thread in threads.into_iter().flatten() {
        for file in member(thread, "files").and_then(Value::as_array_mut).into_iter().flatten() {
            let sha256 = file.get("sha256").and_then(Value::as_str).and_then(Sha256::new);
            let path = sha256.and_then(|sha256| at(&sha256, file.get("path").is_some()));
            if let (Some(file), Some(path)) = (file.as_object_mut(), path) {
                file.insert("path", Value::from(&*path.to_string_lossy()));
            }
        }
    }
}
/// Gives sequence `asset` a folder with exactly its own frames, when any of
/// them `arrived`, and the file that reads it from there. A folder is never
/// changed for other frames: Undo goes back to it. Returns that file's hash.
fn place_sequence(
    project: &mut Value,
    asset: &str,
    sequence: &Sequence,
    arrived: &dyn Fn(&str) -> Option<PathBuf>,
    profile: &Path,
    id: &str,
) -> std::io::Result<Option<String>> {
    let mut there = BTreeMap::new();
    let mut of = asset.to_owned();
    for (number, sha256, _) in &sequence.frames {
        let name = sequence.file_name(*number);
        of.extend(["\n", &name, " ", sha256]);
        if let Some(from) = arrived(sha256).filter(|from| from.is_file()) {
            there.insert(name, (sha256, from));
        }
    }
    if there.is_empty() {
        return Ok(None);
    }
    let version = shared_tree::use_own_version(project, asset, sequence)
        .or_else(|| shared_tree::version_of(project, asset).map(str::to_owned));
    let folder = sequences(profile, id).join(hash(of.as_bytes()));
    for (name, (_, from)) in &there {
        put(from, &folder.join(name))?;
    }
    let there: BTreeMap<_, _> = there.iter().map(|(name, (sha256, _))| (name, sha256)).collect();
    fs::write(folder.join(FRAMES), serde_json::to_vec(&there)?)?;
    let local = sequence.to_local(&folder.to_string_lossy());
    let sha256 = hash(&local);
    let file = match &version {
        Some(_) => profile.join("media/retained").join(&sha256),
        None => folder.join("sequence.json"),
    };
    if fs::read(&file).ok().as_deref() != Some(&local) {
        fs::create_dir_all(file.parent().unwrap_or(profile))?;
        let writing = file.with_extension("writing");
        fs::write(&writing, &local)?;
        fs::File::open(&writing)?.sync_all()?;
        fs::rename(&writing, &file)?;
    }
    if let Some(version) = version {
        let originals = member(project, "nativeMediaVersions").and_then(|v| member(v, "originals"));
        if let Some(originals) = originals.and_then(Value::as_object_mut) {
            let mut record = Map::new();
            record.insert("sha256", Value::from(sha256.as_str()));
            record.insert("length", Value::from(local.len() as u64));
            record.insert("mime", Value::from(shared_tree::SEQUENCE_MIME));
            originals.insert(version.as_str(), Value::Object(record));
        }
    } else {
        let assets = member(project, "assets").and_then(Value::as_object_mut);
        if let Some(asset) = assets.and_then(|assets| assets.get_mut(asset)?.as_object_mut()) {
            asset.insert("sourcePath", Value::from(&*file.to_string_lossy()));
        }
    }
    Ok(Some(sha256))
}
fn hash(bytes: &[u8]) -> String {
    Sha256Hasher::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}
fn member<'v>(value: &'v mut Value, name: &str) -> Option<&'v mut Value> {
    value.as_object_mut()?.get_mut(name)
}
