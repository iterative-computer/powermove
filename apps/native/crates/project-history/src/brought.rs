//! What the person at this Mac put in a project here. A file leaves this Mac
//! only because of that: a project file, a pull or a sequence can name any
//! path or hash, and being named is never enough. Kept beside the history, for
//! this Mac alone, from the moment something is imported; a project whose
//! record can't be read has none, and its person is asked again.
use crate::{ProjectHistory, Result, media, storage, write_whole};
use pm_kernel::project_files::Sources;
use pm_model::shared_tree::Sequence;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Brought {
    /// Originals by SHA-256: imported here, read from a link of theirs, or
    /// given by the cloud as this project's.
    pub files: BTreeSet<String>,
    /// Files it links to, as it says where they are.
    pub links: BTreeSet<PathBuf>,
    /// The small files that say where a sequence's frames are, by SHA-256.
    pub sequences: BTreeSet<String>,
    /// What the app found among its own because the project named it: SHA-256s,
    /// and the ids of assets the library had bytes for.
    pub found: BTreeSet<String>,
    /// What the person said not to share, by its path or SHA-256.
    pub left: BTreeSet<String>,
    /// Whether it was begun on this Mac; a file from elsewhere holds the
    /// words of others from the start. `None`: not known.
    pub made_here: Option<bool>,
}
impl Brought {
    /// Whether the linked file at `path` is theirs to share. One of the app's
    /// own copies is what its name, its hash, is.
    pub fn link(&self, profile: &Path, path: &Path) -> bool {
        self.links.contains(path) || own_copy(profile, path).is_some_and(|sha256| self.files.contains(sha256))
    }
    /// Whether the frames that `bytes` says are somewhere are.
    pub fn sequence(&self, bytes: &[u8]) -> bool {
        self.sequences.contains(&hash(bytes))
    }
    /// Whether an original in the project file is.
    pub fn embedded(&self, id: Option<&str>, sha256: &str) -> bool {
        self.files.contains(sha256)
            || !self.found.contains(sha256) && !id.is_some_and(|id| self.found.contains(id))
    }
    pub(crate) fn add(&mut self, sources: &Sources) {
        self.files.extend(sources.originals.iter().cloned());
        self.links.extend(sources.links.iter().cloned());
        self.sequences.extend(sources.sequences.iter().cloned());
    }
    /// All of what is known of a project, for the one made from it.
    pub(crate) fn join(&mut self, from: Brought) {
        self.files.extend(from.files);
        self.links.extend(from.links);
        self.sequences.extend(from.sequences);
        self.found.extend(from.found);
        self.left.extend(from.left);
    }
    /// Whether each of `sources`, in this project, is theirs to share.
    pub(crate) fn all(&self, sources: &Sources) -> bool {
        sources.originals.iter().all(|x| self.embedded(None, x))
            && sources.links.iter().all(|x| self.links.contains(x))
            && sources.sequences.iter().all(|x| self.sequences.contains(x))
    }
    /// What `sources`, copied out of the project this is about, are in the
    /// one they were put in: as much theirs as they were here.
    pub(crate) fn of(&self, sources: &Sources) -> Brought {
        let some = |all: &BTreeSet<String>, of: &[String]| -> BTreeSet<String> {
            of.iter().filter(|x| all.contains(*x)).cloned().collect()
        };
        Brought {
            files: sources.originals.iter().filter(|x| self.embedded(None, x)).cloned().collect(),
            links: sources.links.iter().filter(|x| self.links.contains(*x)).cloned().collect(),
            sequences: some(&self.sequences, &sources.originals),
            found: some(&self.found, &sources.originals),
            ..Brought::default()
        }
    }
}
/// The hash of the app's own copy at `path`, which is its name.
pub(crate) fn own_copy<'p>(profile: &Path, path: &'p Path) -> Option<&'p str> {
    let own = ["media-cache/objects", "media/retained"];
    let inside = own.iter().any(|dir| path.parent() == Some(&profile.join(dir)));
    path.file_stem()?.to_str().filter(|name| inside && media::is_hash(name))
}
pub(crate) fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

impl ProjectHistory {
    pub fn brought(&self) -> Brought {
        let bytes = fs::read(self.dir().join("brought.json")).unwrap_or_default();
        serde_json::from_slice(&bytes).unwrap_or_default()
    }
    /// Changes the record, whole or not at all. Apart from the history's own
    /// lock: the kernel's thread asks for this one.
    pub fn bring(&self, change: impl FnOnce(&mut Brought)) -> Result<()> {
        fs::create_dir_all(self.dir())?;
        let mut open = fs::OpenOptions::new();
        let held = open.create(true).truncate(false).read(true).write(true);
        let held = held.open(self.dir().join(".brought"))?;
        media::flock(&held, libc::LOCK_EX)?;
        let before = self.brought();
        let mut next = before.clone();
        change(&mut next);
        if next != before {
            let bytes = serde_json::to_vec(&next).map_err(storage)?;
            write_whole(&self.dir().join("brought.json"), &bytes)?;
        }
        Ok(())
    }
    /// Files on this Mac the project's file names that nobody put in it here,
    /// and nobody was asked about yet.
    pub fn unasked(&self) -> Result<Vec<Unasked>> {
        crate::keeper::unasked(self)
    }
    /// The cloud `gave` these files as this project's, and none of the
    /// `named` ones: those are never looked for here.
    pub fn came(&self, gave: &BTreeSet<String>, named: &BTreeSet<String>) -> Result<()> {
        if !gave.is_empty() {
            self.bring(|brought| brought.files.extend(gave.iter().cloned()))?;
        }
        self.change_not_ours(named, gave)
    }
}

/// A file on this Mac the project names and nobody put in it here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unasked {
    /// What the project calls it.
    pub name: String,
    /// Where it really is; for a sequence, its folder and first frame.
    pub path: PathBuf,
    pub size: u64,
    pub at: At,
}
/// How the project names one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum At {
    Link(PathBuf),
    /// The file that says where the frames are, by SHA-256.
    Sequence(String),
    /// Among the app's own, by SHA-256.
    Original(String),
    /// By its name, among the fonts of this Mac: the file, by SHA-256.
    Font(String),
}
impl At {
    /// What it is remembered by once the person said no.
    pub fn key(&self) -> String {
        match self {
            Self::Link(path) => path.to_string_lossy().into_owned(),
            Self::Sequence(sha256) | Self::Original(sha256) | Self::Font(sha256) => sha256.clone(),
        }
    }
    /// The person said to share it.
    pub fn allow(self, brought: &mut Brought) {
        match self {
            Self::Link(path) => _ = brought.links.insert(path),
            Self::Sequence(sha256) => _ = brought.sequences.insert(sha256),
            Self::Original(sha256) | Self::Font(sha256) => _ = brought.files.insert(sha256),
        }
    }
}
/// Whether `path` holds, by its bytes, a sequence read in place.
pub fn is_sequence(path: &Path) -> bool {
    use std::io::Read;
    let mut head = [0; Sequence::LOCAL.len()];
    fs::File::open(path).and_then(|mut file| file.read_exact(&mut head)).is_ok() && head == *Sequence::LOCAL
}
