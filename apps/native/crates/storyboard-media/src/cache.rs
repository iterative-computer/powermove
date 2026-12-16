//! The disk cache for pictures that cost a decode to make (skimming strips,
//! posters, Quick Look thumbnails, HTML snapshots). It lives in a folder the
//! caller owns (`<profile>/caches/storyboard/`); entries are named for the
//! file they picture (its path, size and modification time) and what was
//! made of it, so an edited or replaced file is never shown stale, and are
//! written whole or not at all.
use sha2::{Digest, Sha256};
use std::io;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

/// A file as it is now: its path, size and modification time. Two
/// identities are equal only while the file is unchanged.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FileIdentity {
    pub path: PathBuf,
    pub size: u64,
    /// Modification time, nanoseconds since 1970.
    pub modified: i128,
}

impl FileIdentity {
    pub fn of(path: &Path) -> io::Result<Self> {
        let metadata = std::fs::metadata(path)?;
        let modified = metadata
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_nanos() as i128);
        Ok(Self {
            path: std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf()),
            size: metadata.len(),
            modified,
        })
    }

    /// A file name for `what` was made of this file (`"strip-32-320"`):
    /// 32 hex digits of a SHA-256 of the identity and `what`.
    pub fn key(&self, what: &str) -> String {
        let mut hash = Sha256::new();
        hash.update(b"pm-storyboard-media 1\0");
        hash.update(self.path.as_os_str().as_encoded_bytes());
        hash.update(b"\0");
        hash.update(self.size.to_le_bytes());
        hash.update(self.modified.to_le_bytes());
        hash.update(b"\0");
        hash.update(what.as_bytes());
        hash.finalize()[..16]
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }
}

/// A folder of cached pictures, one subfolder per kind.
#[derive(Clone, Debug)]
pub struct DiskCache {
    root: PathBuf,
}

impl DiskCache {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Where the entry `kind/key.extension` lives (it may not exist).
    pub fn path(&self, kind: &str, key: &str, extension: &str) -> PathBuf {
        self.root.join(kind).join(format!("{key}.{extension}"))
    }

    /// Writes an entry whole: to a temporary file beside it, then renamed
    /// over it, so a reader sees the old entry, the new one, or none. Each
    /// write has a temporary file of its own, so writers of one entry never
    /// mix their bytes or remove each other's, and the last to finish wins.
    pub fn write(
        &self,
        path: &Path,
        write: impl FnOnce(&Path) -> io::Result<()>,
    ) -> io::Result<()> {
        let dir = path.parent().ok_or_else(|| io::Error::other("no parent"))?;
        std::fs::create_dir_all(dir)?;
        let partial = dir.join(format!(
            ".{}.{}.partial",
            path.file_name()
                .map(|n| n.to_string_lossy())
                .unwrap_or_default(),
            crate::unique()
        ));
        let result = write(&partial).and_then(|()| std::fs::rename(&partial, path));
        if result.is_err() {
            let _ = std::fs::remove_file(&partial);
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_follow_the_file_and_what_was_made() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clip.mov");
        std::fs::write(&path, b"one").unwrap();
        let a = FileIdentity::of(&path).unwrap();
        assert_eq!(a.size, 3);
        assert_eq!(a.key("strip-32-320").len(), 32);
        assert_eq!(
            a.key("strip-32-320"),
            FileIdentity::of(&path).unwrap().key("strip-32-320")
        );
        assert_ne!(a.key("strip-32-320"), a.key("strip-32-640"));
        // A rewrite of the same length changes the modification time.
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(&path, b"two").unwrap();
        let b = FileIdentity::of(&path).unwrap();
        assert_ne!(a, b);
        assert_ne!(a.key("strip-32-320"), b.key("strip-32-320"));
        // Another file of the same size and time is another key.
        let other = FileIdentity {
            path: dir.path().join("other.mov"),
            ..b.clone()
        };
        assert_ne!(other.key("poster"), b.key("poster"));
    }

    #[test]
    fn entries_are_written_whole_or_not_at_all() {
        let dir = tempfile::tempdir().unwrap();
        let cache = DiskCache::new(dir.path());
        let path = cache.path("posters", "abc", "jpg");
        assert_eq!(path, dir.path().join("posters/abc.jpg"));
        cache
            .write(&path, |p| std::fs::write(p, b"picture"))
            .unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"picture");
        let failed = cache.write(&path, |p| {
            std::fs::write(p, b"half")?;
            Err(io::Error::other("encoder failed"))
        });
        assert!(failed.is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"picture");
        let names: Vec<_> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, vec![std::ffi::OsString::from("abc.jpg")]);
    }

    #[test]
    fn writers_of_one_entry_never_mix_or_remove_each_others_bytes() {
        use std::io::Write;
        use std::sync::Barrier;
        let dir = tempfile::tempdir().unwrap();
        let cache = DiskCache::new(dir.path());
        let path = cache.path("posters", "abc", "jpg");
        // Two writers of the entry, each halfway through and then done
        // before either finishes: what one writes, the other never sees.
        let race = |a: (&'static [u8], bool), b: (&'static [u8], bool)| {
            let (halfway, written) = (Barrier::new(2), Barrier::new(2));
            std::thread::scope(|s| {
                let writer = |(half, fails): (&'static [u8], bool)| {
                    let (cache, path, halfway, written) = (&cache, &path, &halfway, &written);
                    s.spawn(move || {
                        cache.write(path, |p| {
                            let written_half = std::fs::write(p, half);
                            halfway.wait();
                            let appended = written_half.and_then(|()| {
                                std::fs::OpenOptions::new()
                                    .append(true)
                                    .open(p)?
                                    .write_all(half)
                            });
                            written.wait();
                            appended?;
                            if fails {
                                Err(io::Error::other("encoder failed"))
                            } else {
                                Ok(())
                            }
                        })
                    })
                };
                let (a, b) = (writer(a), writer(b));
                (a.join().unwrap(), b.join().unwrap())
            })
        };
        let entries = || {
            std::fs::read_dir(path.parent().unwrap())
                .unwrap()
                .map(|e| e.unwrap().file_name())
                .collect::<Vec<_>>()
        };
        let (kept, failed) = race((b"kept", false), (b"lost", true));
        kept.unwrap();
        assert!(failed.is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"keptkept");
        assert_eq!(entries(), vec![std::ffi::OsString::from("abc.jpg")]);
        let (one, other) = race((b"one!", false), (b"two!", false));
        one.unwrap();
        other.unwrap();
        let whole = std::fs::read(&path).unwrap();
        assert!(
            whole == b"one!one!" || whole == b"two!two!",
            "the last whole write wins: {:?}",
            String::from_utf8_lossy(&whole)
        );
        assert_eq!(entries(), vec![std::ffi::OsString::from("abc.jpg")]);
    }
}
