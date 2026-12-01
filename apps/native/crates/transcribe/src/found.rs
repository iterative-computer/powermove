//! Speech models other apps on this Mac already downloaded, so a person who
//! has Parakeet in Handy or Hex doesn't download it a second time.
//!
//! Only known places are looked at, never the whole disk, and never an app's
//! sandbox container (`~/Library/Containers`), which could raise a privacy
//! prompt:
//!
//!   Handy  the Hugging Face hub cache it downloads into
//!          (`$HF_HUB_CACHE`, else `$HF_HOME/hub`, else `~/.cache/huggingface/hub`):
//!          `models--handy-computer--<id>-gguf/snapshots/<commit>/<file>`, a
//!          symlink to `../../blobs/<sha256>`; and its mirror fallback,
//!          `~/Library/Application Support/com.pais.handy/models/<file>`
//!   Hex    `~/Library/Application Support/hex/models/<file>`, flat
//!
//! Both publish the same GGUF files our catalog pins (`handy-computer/*-gguf`
//! at the same commits), so a file there with our name and size is offered.
//! It is never used in place: [`crate::store`] clones it (APFS `clonefile`,
//! no extra space) into its own folder and checks the clone's SHA-256 before
//! it becomes a model. Nothing here writes, moves or deletes outside our own
//! folder; another app's files are only read.
use crate::store::{File, Model};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::{OsStr, OsString},
    path::{Path, PathBuf},
};

/// A copy of one catalog file another app keeps.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    /// The app the person knows it from: "Handy", "Hex", or "Hugging Face"
    /// for the hub cache when Handy isn't on this Mac.
    pub app: &'static str,
    pub path: PathBuf,
}

/// Where to look: a home folder and the hub cache variables, read once.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Places {
    home: PathBuf,
    hf_hub_cache: Option<PathBuf>,
    hf_home: Option<PathBuf>,
}
const HANDY_SUPPORT: &str = "Library/Application Support/com.pais.handy";
const HEX_MODELS: &str = "Library/Application Support/hex/models";

impl Places {
    /// This user's places: `HOME`, `HF_HUB_CACHE` and `HF_HOME`.
    pub fn from_env() -> Option<Self> {
        Self::with_env(|name| std::env::var_os(name))
    }
    /// As [`Self::from_env`] with the variables `env` gives (tests pass a
    /// scratch HOME and never see the real one).
    pub fn with_env(env: impl Fn(&str) -> Option<OsString>) -> Option<Self> {
        let var = |name: &str| env(name).filter(|v| !v.is_empty()).map(PathBuf::from);
        Some(Self {
            home: var("HOME").filter(|h| h.is_absolute())?,
            hf_hub_cache: var("HF_HUB_CACHE"),
            hf_home: var("HF_HOME"),
        })
    }
    /// The hub caches Handy may have used, most specific first.
    fn hubs(&self) -> Vec<PathBuf> {
        let mut hubs: Vec<PathBuf> = [
            self.hf_hub_cache.clone(),
            self.hf_home.as_ref().map(|h| h.join("hub")),
            Some(self.home.join(".cache/huggingface/hub")),
        ]
        .into_iter()
        .flatten()
        .collect();
        hubs.dedup();
        hubs
    }
    fn handy(&self) -> bool {
        self.home.join(HANDY_SUPPORT).is_dir()
    }
    /// A copy of `file` with its name and size, or `None`. `skip` holds copies
    /// that already failed verification. Unreadable places are passed over
    /// quietly.
    pub fn find(&self, file: &File, skip: &BTreeSet<PathBuf>) -> Option<Found> {
        let usable = |path: &Path| {
            !skip.contains(path)
                && std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() == file.size)
        };
        let hub_app = if self.handy() {
            "Handy"
        } else {
            "Hugging Face"
        };
        let mut candidates: Vec<(&'static str, PathBuf)> = vec![];
        if let Some((repo, commit)) = hub_repo(&file.url) {
            for hub in self.hubs() {
                let snapshots = hub
                    .join(format!("models--{}", repo.replace('/', "--")))
                    .join("snapshots");
                // The pinned commit first, then any other the cache holds.
                let mut dirs = vec![snapshots.join(commit)];
                if let Ok(entries) = std::fs::read_dir(&snapshots) {
                    let mut more: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
                    more.sort();
                    dirs.extend(more.into_iter().filter(|d| !d.ends_with(commit)));
                }
                for dir in dirs {
                    let path = dir.join(&file.name);
                    // The hub names a blob by its SHA-256: a link to another
                    // blob is another file, whatever its size.
                    if let Ok(target) = std::fs::read_link(&path)
                        && target.parent().and_then(Path::file_name) == Some(OsStr::new("blobs"))
                        && target.file_name() != Some(OsStr::new(&file.sha256))
                    {
                        continue;
                    }
                    candidates.push((hub_app, path));
                }
            }
        }
        candidates.push((
            "Handy",
            self.home
                .join(HANDY_SUPPORT)
                .join("models")
                .join(&file.name),
        ));
        candidates.push(("Hex", self.home.join(HEX_MODELS).join(&file.name)));
        candidates
            .into_iter()
            .find(|(_, path)| usable(path))
            .map(|(app, path)| Found { app, path })
    }
}

impl Places {
    /// Another app's copy of every file `model` needs (named for the first).
    pub fn model(&self, model: &Model, skip: &BTreeSet<PathBuf>) -> Option<Found> {
        let mut first = None;
        for file in &model.files {
            let found = self.find(file, skip)?;
            first.get_or_insert(found);
        }
        first
    }
    /// The models in `models` another app has, by id: the app's name.
    pub fn scan(
        &self,
        models: &[Model],
        skip: &BTreeSet<PathBuf>,
    ) -> BTreeMap<String, &'static str> {
        models
            .iter()
            .filter_map(|m| Some((m.id.clone(), self.model(m, skip)?.app)))
            .collect()
    }
}

/// `owner/name` and the commit of a Hugging Face `resolve` URL.
fn hub_repo(url: &str) -> Option<(&str, &str)> {
    let rest = url.strip_prefix("https://huggingface.co/")?;
    let mut parts = rest.splitn(5, '/');
    let (owner, name, resolve, commit) =
        (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
    (resolve == "resolve").then_some(())?;
    let repo = &rest[..owner.len() + 1 + name.len()];
    Some((repo, commit))
}

/// How a found file became ours.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Taken {
    /// An APFS clone: shares the other app's blocks, takes no space, and
    /// stays whole if that app deletes or replaces its copy.
    Cloned,
    /// Another volume (or a file system without clones): a plain copy.
    Copied,
}

/// Makes `to` (which must not exist) a copy of `from`'s contents. `from` is
/// only read: its links are resolved first, so a hub snapshot's blob is what
/// is cloned, and nothing of it changes.
pub fn take(from: &Path, to: &Path) -> std::io::Result<Taken> {
    let from = std::fs::canonicalize(from)?;
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::ffi::OsStrExt;
        let c = |p: &Path| {
            std::ffi::CString::new(p.as_os_str().as_bytes()).map_err(std::io::Error::other)
        };
        let (src, dst) = (c(&from)?, c(to)?);
        // <sys/clonefile.h>: clone a link itself, never follow one; the clone is ours.
        const CLONE_NOFOLLOW: u32 = 0x1;
        const CLONE_NOOWNERCOPY: u32 = 0x2;
        // SAFETY: both are NUL-terminated paths that outlive the call.
        let done = unsafe {
            libc::clonefile(
                src.as_ptr(),
                dst.as_ptr(),
                CLONE_NOFOLLOW | CLONE_NOOWNERCOPY,
            )
        };
        if done == 0 {
            return Ok(Taken::Cloned);
        }
        let error = std::io::Error::last_os_error();
        if !matches!(error.raw_os_error(), Some(libc::EXDEV | libc::ENOTSUP)) {
            return Err(error);
        }
    }
    // Read-only into a new file of ours.
    let mut input = std::fs::File::open(&from)?;
    let mut output = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(to)?;
    std::io::copy(&mut input, &mut output)?;
    Ok(Taken::Copied)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    pub(crate) fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("pm-transcribe-found-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }
    fn places(home: &Path) -> Places {
        let home = home.to_owned();
        Places::with_env(move |name| (name == "HOME").then(|| home.clone().into())).unwrap()
    }
    fn file(bytes: &[u8]) -> File {
        File {
            name: "parakeet-unified-en-0.6b-Q8_0.gguf".into(),
            url: "https://huggingface.co/handy-computer/parakeet-unified-en-0.6b-gguf/resolve/7e948f21b7bdbac698d3318db9d350f1096f3b6c/parakeet-unified-en-0.6b-Q8_0.gguf".into(),
            size: bytes.len() as u64,
            sha256: format!("{:x}", Sha256::digest(bytes)),
        }
    }
    /// Handy's hub cache layout: the snapshot links to its blob.
    pub(crate) fn handy_hub(home: &Path, file: &File, bytes: &[u8]) -> PathBuf {
        let repo = home
            .join(".cache/huggingface/hub/models--handy-computer--parakeet-unified-en-0.6b-gguf");
        let snapshot = repo.join("snapshots/7e948f21b7bdbac698d3318db9d350f1096f3b6c");
        std::fs::create_dir_all(repo.join("blobs")).unwrap();
        std::fs::create_dir_all(&snapshot).unwrap();
        std::fs::write(repo.join("blobs").join(&file.sha256), bytes).unwrap();
        std::os::unix::fs::symlink(
            format!("../../blobs/{}", file.sha256),
            snapshot.join(&file.name),
        )
        .unwrap();
        std::fs::create_dir_all(home.join(HANDY_SUPPORT)).unwrap();
        snapshot.join(&file.name)
    }
    #[test]
    fn finds_handys_hub_cache_handys_folder_and_hexs_folder() {
        let bytes = [9u8; 4096];
        let file = file(&bytes);
        let none = BTreeSet::new();
        // Handy's hub cache.
        let home = scratch("hub");
        let link = handy_hub(&home, &file, &bytes);
        assert_eq!(
            places(&home).find(&file, &none),
            Some(Found {
                app: "Handy",
                path: link.clone()
            })
        );
        // Without Handy's own folder, the same cache is the hub's.
        std::fs::remove_dir_all(home.join(HANDY_SUPPORT)).unwrap();
        assert_eq!(
            places(&home).find(&file, &none).unwrap().app,
            "Hugging Face"
        );
        // A copy that failed verification isn't offered again.
        assert_eq!(places(&home).find(&file, &BTreeSet::from([link])), None);
        // Handy's mirror fallback, and Hex's flat folder.
        for (app, folder) in [
            ("Handy", format!("{HANDY_SUPPORT}/models")),
            ("Hex", HEX_MODELS.into()),
        ] {
            let home = scratch(app);
            std::fs::create_dir_all(home.join(&folder)).unwrap();
            std::fs::write(home.join(&folder).join(&file.name), bytes).unwrap();
            let found = places(&home).find(&file, &none).unwrap();
            assert_eq!(
                (found.app, found.path),
                (app, home.join(&folder).join(&file.name))
            );
            std::fs::remove_dir_all(home).unwrap();
        }
        std::fs::remove_dir_all(home).unwrap();
    }
    #[test]
    fn another_size_or_another_blob_is_not_offered() {
        let bytes = [9u8; 4096];
        let file = file(&bytes);
        let none = BTreeSet::new();
        let home = scratch("mismatch");
        std::fs::create_dir_all(home.join(HEX_MODELS)).unwrap();
        std::fs::write(home.join(HEX_MODELS).join(&file.name), [9u8; 4095]).unwrap();
        assert_eq!(places(&home).find(&file, &none), None);
        // A hub snapshot whose blob is another file of the same size.
        let other = File {
            sha256: "0".repeat(64),
            ..file.clone()
        };
        handy_hub(&home, &other, &bytes);
        assert_eq!(places(&home).find(&file, &none), None);
        // Nothing at all: no folders.
        assert_eq!(places(&scratch("empty")).find(&file, &none), None);
        std::fs::remove_dir_all(home).unwrap();
    }
    #[test]
    fn the_hub_variables_move_the_cache() {
        let bytes = [4u8; 512];
        let file = file(&bytes);
        let home = scratch("hf-home");
        let elsewhere = scratch("hf-home-cache");
        // HF_HOME=<elsewhere>: its `hub` holds the cache.
        handy_hub(&elsewhere, &file, &bytes);
        let cache = elsewhere.join(".cache/huggingface");
        let (h, c) = (home.clone(), cache.clone());
        let places = Places::with_env(move |name| match name {
            "HOME" => Some(h.clone().into()),
            "HF_HOME" => Some(c.clone().into()),
            _ => None,
        })
        .unwrap();
        assert!(
            places
                .find(&file, &BTreeSet::new())
                .unwrap()
                .path
                .starts_with(&cache)
        );
        assert!(Places::with_env(|_| None).is_none());
        std::fs::remove_dir_all(home).unwrap();
        std::fs::remove_dir_all(elsewhere).unwrap();
    }
    #[test]
    fn hub_urls_name_their_repo_and_commit() {
        assert_eq!(
            hub_repo("https://huggingface.co/handy-computer/x-gguf/resolve/abc/x.gguf"),
            Some(("handy-computer/x-gguf", "abc"))
        );
        assert_eq!(hub_repo("file:///tmp/x.gguf"), None);
    }
}
