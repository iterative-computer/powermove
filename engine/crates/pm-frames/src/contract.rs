//! The folder a Mac sends for one export, and how it is read
//! (`docs/engine/sent-folder.md`): `manifest.json`, which says what is drawn,
//! and `files/<sha256>`, everything it is drawn from.
//!
//! A reader treats it as a stranger's. Every size, count, name and hash is
//! checked here, before anything is opened as what it claims to be.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use pm_media::image::sequence;
use pm_protocol::priority::ExportSettings;
use pm_protocol::snapshot::CompatSource;
use pm_protocol::validate::Validate;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::Stop;

/// The format. Whoever changes what a folder holds, or what a field of it
/// means, counts it up.
pub const VERSION: u32 = 2;

/// The engine this was built from. Both machines have to be the same one: the
/// text of a folder is found by the exact numbers it was laid out for. A
/// release names itself with `PM_ENGINE_BUILD`.
pub const ENGINE: &str = match option_env!("PM_ENGINE_BUILD") {
    Some(build) => build,
    None => "development",
};

pub const MANIFEST: &str = "manifest.json";
pub const FILES: &str = "files";

/// What a folder may hold at most.
pub mod limits {
    pub const MANIFEST_BYTES: u64 = 64 << 20;
    /// The project, its definitions, its text and its layers' list: each is
    /// read whole into memory.
    pub const PART_BYTES: u64 = 512 << 20;
    pub const FILES: usize = 200_000;
    pub const ASSETS: usize = 20_000;
    pub const NAME_BYTES: usize = 1024;
    /// Everything together: the machine's disk also takes the finished video.
    pub const BYTES: u64 = 150 << 30;
    /// The longest side of the finished picture.
    pub const SIDE: u32 = 8192;
}

/// The SHA-256 of a file's bytes, as 64 lowercase hexadecimal digits: the
/// only name a file has here.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Hash(String);

impl Hash {
    pub fn of(bytes: &[u8]) -> Hash {
        let mut hasher = Hasher::default();
        hasher.update(bytes);
        hasher.finish()
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Where the file is in `folder`.
    pub fn path(&self, folder: &Path) -> PathBuf {
        folder.join(FILES).join(&self.0)
    }
}

impl std::fmt::Display for Hash {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::fmt::Debug for Hash {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl TryFrom<String> for Hash {
    type Error = String;
    fn try_from(text: String) -> Result<Hash, String> {
        let digit = |b| matches!(b, b'0'..=b'9' | b'a'..=b'f');
        if text.len() == 64 && text.bytes().all(digit) {
            Ok(Hash(text))
        } else {
            Err("a name that isn't a SHA-256".into())
        }
    }
}

impl From<Hash> for String {
    fn from(hash: Hash) -> String {
        hash.0
    }
}

#[derive(Default)]
pub(crate) struct Hasher(Sha256);

impl Hasher {
    pub fn update(&mut self, bytes: &[u8]) {
        self.0.update(bytes);
    }

    pub fn finish(self) -> Hash {
        Hash(self.0.finalize().iter().map(|b| format!("{b:02x}")).collect())
    }
}

/// One export: everything that decides its picture and its sound.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Manifest {
    pub version: u32,
    /// [`ENGINE`] of the Mac that packed it.
    pub engine: String,
    /// The composition that is exported.
    pub composition: String,
    /// The app that saved the project: it decides which revision of an effect
    /// an old project draws.
    pub saving_app_version: Option<String>,
    pub settings: ExportSettings,
    pub solid: Solid,
    /// The project: canonical JSON of the compositions and assets the export
    /// reaches.
    pub project: Hash,
    /// The definitions of the extensions it uses (a list of
    /// `DefinitionSnapshot`).
    pub definitions: Option<Hash>,
    /// Its text, laid out (`docs/engine/text-lines.md`).
    pub text: Hash,
    /// The layers extensions drew on the Mac (`crate::layers`).
    pub layers: Option<Hash>,
    /// The media, by the asset's id.
    pub assets: BTreeMap<String, Asset>,
    /// Assets without a file that the person exports without.
    pub left_out: BTreeSet<String>,
    /// Every file named above or by the list of layers, with its length.
    pub files: BTreeMap<Hash, u64>,
}

/// How the 3D in it is drawn, beyond what the project says.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Solid {
    /// A quality chosen for this export: a preset's name, or the settings
    /// that differ from the project's.
    pub quality: Option<serde_json::Value>,
    /// The size it is drawn at, against the picture's: above 0 and at most 1.
    pub scale: f32,
}

impl Default for Solid {
    fn default() -> Self {
        Solid { quality: None, scale: 1. }
    }
}

/// An asset's media.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum Asset {
    File {
        file: Hash,
        /// How the Mac read it: what the other machine has to read too.
        reads: crate::reading::Reading,
    },
    Sequence(Sequence),
}

/// Numbered pictures. A number between the first and the last that isn't in
/// `frames` is a missing one: an export that comes to it stops.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Sequence {
    pub first: i64,
    pub last: i64,
    /// Frames a second, `[num, den]`.
    pub rate: [u32; 2],
    pub frames: BTreeMap<i64, Hash>,
}

impl Asset {
    pub fn files(&self) -> Vec<&Hash> {
        match self {
            Asset::File { file, .. } => vec![file],
            Asset::Sequence(sequence) => sequence.frames.values().collect(),
        }
    }
}

impl Manifest {
    /// The file: the same export gives the same bytes.
    pub fn to_bytes(&self) -> Vec<u8> {
        serde_json::to_vec(self).expect("a manifest is JSON")
    }

    /// The manifest of the folder at `root`.
    pub fn open(root: &Path) -> Result<Manifest, Stop> {
        let bytes = whole(&root.join(MANIFEST), limits::MANIFEST_BYTES)
            .map_err(|e| Stop::Folder(format!("{MANIFEST}: {e}")))?;
        Manifest::read(&bytes)
    }

    /// Reads `bytes` and checks everything a manifest says by itself.
    pub fn read(bytes: &[u8]) -> Result<Manifest, Stop> {
        let stop = |why: String| Stop::Folder(format!("{MANIFEST}: {why}"));
        // Its version first: a newer one may look like anything.
        #[derive(Deserialize)]
        struct Version {
            version: u32,
        }
        let version = serde_json::from_slice::<Version>(bytes)
            .map_err(|e| stop(e.to_string()))?
            .version;
        if version != VERSION {
            return Err(stop(format!("format {version}, and this reads {VERSION}")));
        }
        let manifest: Manifest =
            serde_json::from_slice(bytes).map_err(|e| stop(e.to_string()))?;
        // One way to write it: a field given twice, or anything this doesn't
        // know, wouldn't come back the same.
        if manifest.to_bytes() != bytes {
            return Err(stop("not as it is written".into()));
        }
        if manifest.engine != ENGINE {
            return Err(stop(format!("from engine {}, and this is {ENGINE}", manifest.engine)));
        }
        manifest.settings.validate().map_err(|v| stop(v.to_string()))?;
        manifest.check().map_err(stop)?;
        Ok(manifest)
    }

    fn check(&self) -> Result<(), String> {
        let name = |name: &str| {
            let bad = name.is_empty()
                || name.len() > limits::NAME_BYTES
                || name.chars().any(char::is_control);
            if bad { Err("an id that can't be one") } else { Ok(()) }
        };
        name(&self.composition)?;
        self.saving_app_version.as_deref().map(name).transpose()?;
        self.assets.keys().chain(&self.left_out).try_for_each(|id| name(id))?;
        pm_studio_scene::check_export_options(self.solid.quality.as_ref(), self.solid.scale)
            .map_err(|why| format!("3D: {why}"))?;
        let side = self.settings.size.width.max(self.settings.size.height);
        if side > limits::SIDE {
            return Err(format!("a picture {side} pixels wide or tall"));
        }
        if self.assets.len() > limits::ASSETS || self.files.len() > limits::FILES {
            return Err("too many files".into());
        }
        if let Some(id) = self.left_out.iter().find(|id| self.assets.contains_key(*id)) {
            return Err(format!("{id} is there and left out"));
        }
        let total = self.files.values().try_fold(0u64, |sum, len| sum.checked_add(*len));
        if total.is_none_or(|total| total > limits::BYTES) {
            return Err("more than this machine holds".into());
        }
        let parts = [Some(&self.project), self.definitions.as_ref()];
        let parts = parts.into_iter().chain([Some(&self.text), self.layers.as_ref()]).flatten();
        for part in parts.clone() {
            if self.files.get(part).is_some_and(|len| *len > limits::PART_BYTES) {
                return Err(format!("{part} is too large"));
            }
        }
        // Layers of extensions are drawn from the list, and from nothing else.
        let compat = &self.settings.delivery.compat;
        let listed: &[CompatSource] = match self.layers {
            Some(_) => &[CompatSource::RasterOverride],
            None => &[],
        };
        if compat != listed {
            return Err("layers of extensions that aren't listed".into());
        }
        for asset in self.assets.values() {
            if let Asset::Sequence(s) = asset {
                let numbers = s.last.checked_sub(s.first).filter(|n| s.first >= 0 && *n >= 0);
                let most = pm_media::image::sequence::MAX_FRAMES as i64;
                let inside = s.frames.keys().all(|n| (s.first..=s.last).contains(n));
                if numbers.is_none_or(|n| n >= most) || !inside || s.rate.contains(&0) {
                    return Err("a sequence with impossible numbers".into());
                }
            }
        }
        let named = parts.chain(self.assets.values().flat_map(Asset::files));
        for hash in named {
            if !self.files.contains_key(hash) {
                return Err(format!("{hash} is asked for and not listed"));
            }
        }
        Ok(())
    }
}

/// A folder whose files are what its manifest says.
#[derive(Debug)]
pub struct Folder {
    root: PathBuf,
    pub manifest: Manifest,
}

impl Folder {
    /// Reads the manifest and hashes every file it lists. Files it doesn't
    /// list are not looked at.
    pub fn open(root: &Path, cancel: &AtomicBool) -> Result<Folder, Stop> {
        let folder = Folder {
            root: root.to_owned(),
            manifest: Manifest::open(root)?,
        };
        let files: Vec<_> = folder.manifest.files.iter().collect();
        let checked = pm_model::parallel::map(files.len(), |i| {
            let (hash, length) = files[i];
            check_file(&hash.path(root), hash, *length, cancel)
        });
        checked.into_iter().collect::<Result<(), Stop>>()?;
        Ok(folder)
    }

    /// Where a listed file is.
    pub fn path(&self, hash: &Hash) -> Result<PathBuf, Stop> {
        if !self.manifest.files.contains_key(hash) {
            return Err(Stop::Folder(format!("{hash} is asked for and not listed")));
        }
        Ok(hash.path(&self.root))
    }

    /// A listed file's bytes, one of those that are read whole.
    pub fn read(&self, hash: &Hash) -> Result<Vec<u8>, Stop> {
        whole(&self.path(hash)?, limits::PART_BYTES)
            .map_err(|e| Stop::Folder(format!("{hash}: {e}")))
    }
}

fn whole(path: &Path, limit: u64) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let file = std::fs::File::open(path)?;
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(std::io::Error::other("too large"));
    }
    Ok(bytes)
}

/// Writes a file named by its content. One that is there has it already.
pub(crate) fn write_new(files: &Path, bytes: &[u8]) -> std::io::Result<Hash> {
    let hash = Hash::of(bytes);
    let path = files.join(hash.as_str());
    if !path.exists() {
        let part = part(files);
        std::fs::write(&part, bytes)?;
        std::fs::rename(&part, &path)?;
    }
    Ok(hash)
}

/// A name in `files` for one that isn't whole yet, nobody else's.
pub(crate) fn part(files: &Path) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    files.join(format!(".{}-{n}", std::process::id()))
}

/// Whether the engine would open other files by what is written in the one at
/// `path`: a list of numbered frames. Nothing else it reads does that
/// (`docs/engine/sent-folder.md`).
pub(crate) fn leads_away(path: &Path) -> bool {
    !matches!(sequence::Manifest::read(path), Ok(None))
}

/// The file at `path` is a file of its own, as long as it should be, with the
/// bytes its name says, and leads to no other.
fn check_file(path: &Path, hash: &Hash, length: u64, cancel: &AtomicBool) -> Result<(), Stop> {
    let stop = |why: &str| Stop::Folder(format!("{hash} {why}"));
    let meta = std::fs::symlink_metadata(path).map_err(|_| stop("isn't there"))?;
    if !meta.is_file() || meta.len() != length {
        return Err(stop("isn't the file it should be"));
    }
    let mut file = std::fs::File::open(path).map_err(|e| stop(&e.to_string()))?;
    let mut hasher = Hasher::default();
    let mut buffer = vec![0; 1 << 20];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(Stop::Cancelled);
        }
        let n = file.read(&mut buffer).map_err(|e| stop(&e.to_string()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buffer[..n]);
    }
    if hasher.finish() != *hash {
        return Err(stop("holds something else than its name says"));
    }
    if leads_away(path) {
        return Err(stop("leads to other files"));
    }
    Ok(())
}
