//! The managed yt-dlp: the official macOS release (`yt-dlp_macos`, a single
//! self-contained binary), pinned by version, size and SHA-256 and
//! downloaded on first use into the profile's runtimes folder. A download
//! that doesn't match the pin is deleted and never run. Development builds
//! may opt in to the yt-dlp on PATH instead.
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// The pinned yt-dlp release.
pub const YT_DLP_VERSION: &str = "2026.12.12";
pub(crate) const YT_DLP_URL: &str =
    "https://github.com/yt-dlp/yt-dlp/releases/download/2026.12.12/yt-dlp_macos";
/// `yt-dlp_macos`'s SHA-256, as the release's SHA2-256SUMS lists it.
pub(crate) const YT_DLP_SHA256: &str =
    "1f5896e8d8f6a29c97ce1b9831923284cbe852d086a52b9d7286065e5bbed619";
pub(crate) const YT_DLP_SIZE: u64 = 37_929_376;

/// Binaries already checked against the pin in this process.
static CHECKED: Mutex<Option<HashSet<PathBuf>>> = Mutex::new(None);

/// Where yt-dlp comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Runtime {
    dir: PathBuf,
    path: bool,
}

impl Runtime {
    /// The managed runtime kept in `dir` (`<profile>/runtimes/yt-dlp`).
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            path: false,
        }
    }

    /// Lets a development build use a yt-dlp on PATH (or Homebrew's) while
    /// the managed one isn't installed.
    pub fn with_path(mut self, allow: bool) -> Self {
        self.path = allow;
        self
    }

    /// Where the managed binary lives.
    pub fn managed(&self) -> PathBuf {
        self.dir.join(YT_DLP_VERSION).join("yt-dlp_macos")
    }

    /// Whether the managed binary is installed and matches its pin.
    pub fn is_installed(&self) -> bool {
        checked(&self.managed())
    }

    /// The yt-dlp to run, if one is ready: the managed one, or (when
    /// allowed) one on PATH.
    pub fn binary(&self) -> Option<PathBuf> {
        let managed = self.managed();
        if checked(&managed) {
            return Some(managed);
        }
        self.path.then(on_path).flatten()
    }

    pub(crate) fn dir(&self) -> &Path {
        &self.dir
    }
}

/// Whether `binary` exists and matches the pin, hashing it once a process.
fn checked(binary: &Path) -> bool {
    let known = CHECKED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .is_some_and(|set| set.contains(binary));
    if known {
        return binary.is_file();
    }
    let good = verify(binary, YT_DLP_SHA256, YT_DLP_SIZE).unwrap_or(false);
    if good {
        CHECKED
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_or_insert_with(HashSet::new)
            .insert(binary.to_path_buf());
    }
    good
}

pub(crate) fn mark_checked(binary: &Path) {
    CHECKED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(HashSet::new)
        .insert(binary.to_path_buf());
}

/// Whether the file at `path` is `size` bytes with SHA-256 `sha256` (hex).
pub(crate) fn verify(path: &Path, sha256: &str, size: u64) -> io::Result<bool> {
    let mut file = std::fs::File::open(path)?;
    if file.metadata()?.len() != size {
        return Ok(false);
    }
    let mut hash = Sha256::new();
    let mut buffer = vec![0u8; 1 << 16];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hash.update(&buffer[..read]);
    }
    let hex: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    Ok(hex.eq_ignore_ascii_case(sha256))
}

fn on_path() -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    dirs.extend([
        PathBuf::from("/opt/homebrew/bin"),
        PathBuf::from("/usr/local/bin"),
    ]);
    dirs.into_iter().map(|d| d.join("yt-dlp")).find(|p| {
        std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_pinned_bytes_pass() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("yt-dlp_macos");
        std::fs::write(&path, b"abc").unwrap();
        let abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert!(verify(&path, abc, 3).unwrap());
        assert!(verify(&path, &abc.to_uppercase(), 3).unwrap());
        assert!(!verify(&path, abc, 4).unwrap(), "the size is pinned too");
        std::fs::write(&path, b"abd").unwrap();
        assert!(!verify(&path, abc, 3).unwrap());
        assert!(verify(&dir.path().join("missing"), abc, 3).is_err());
    }

    #[test]
    fn the_managed_binary_lives_under_its_version() {
        let runtime = Runtime::new("/profile/runtimes/yt-dlp");
        assert_eq!(
            runtime.managed(),
            Path::new("/profile/runtimes/yt-dlp")
                .join(YT_DLP_VERSION)
                .join("yt-dlp_macos")
        );
        assert!(!runtime.is_installed());
        assert_eq!(runtime.binary(), None, "PATH is opt-in");
    }
}
