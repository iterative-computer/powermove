//! A downloaded archive: its signature over every byte first, then what is in
//! it, file by file, into an empty folder and nowhere else.
use crate::{Error, Result, feed::Offer, fetch::MARGIN, free};
use ed25519_dalek::VerifyingKey;
use std::{
    fs::{self, File, Permissions},
    io::{self, Read, Seek as _},
    os::{fd::AsRawFd as _, unix::fs::PermissionsExt as _},
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

/// The archive's one folder.
const TOP: &str = "Powermove";
/// More than any version of Powermove takes.
const MAX_UNPACKED: u64 = 4 << 30;
const MAX_ENTRIES: usize = 50_000;
/// An archive holds some three times its size; the room asked for is more.
const GROWS: u64 = 5;

/// What the package says about itself: the Mac's Info.plist, by its keys.
pub const INFO: &str = "share/powermove/info.json";
pub fn info(root: &Path) -> Option<serde_json::Value> {
    serde_json::from_slice(&fs::read(root.join(INFO)).ok()?).ok()
}
pub fn version(root: &Path) -> Option<String> {
    info(root)?["CFBundleShortVersionString"].as_str().map(str::to_owned)
}

/// Unpacks `archive` into the new folder `into`, whose files are on the disk
/// for good once this returns. Of an archive that isn't `offer`'s, or not
/// whole, nothing is unpacked; of one that can't be, nothing stays.
pub fn unpack(archive: &Path, offer: &Offer, key: &VerifyingKey, into: &Path, cancel: &AtomicBool) -> Result<()> {
    // Checked and read through one handle: what is unpacked is what was signed.
    let mut file = File::open(archive)?;
    check(&mut file, offer, key, cancel)?;
    file.rewind()?;
    room(into.parent().ok_or(Error::Full)?, offer)?;
    fs::create_dir(into)?;
    let unpacked = files(file, into, cancel).and_then(|()| match version(into) {
        Some(version) if version == offer.version => Ok(()),
        _ => Err(Error::Unverified("the package is another version than the feed says")),
    });
    let kept = unpacked.and_then(|()| {
        // SAFETY: a plain call on a handle that is open.
        match unsafe { libc::syncfs(File::open(into)?.as_raw_fd()) } {
            0 => Ok(()),
            _ => Err(io::Error::last_os_error().into()),
        }
    });
    if kept.is_err() {
        let _ = fs::remove_dir_all(into);
    }
    kept
}

/// Whether `folder`'s disk has room for what `offer` holds.
pub(crate) fn room(folder: &Path, offer: &Offer) -> Result<()> {
    match free(folder)? < offer.size * GROWS + MARGIN {
        true => Err(Error::Full),
        false => Ok(()),
    }
}

fn check(file: &mut File, offer: &Offer, key: &VerifyingKey, cancel: &AtomicBool) -> Result<()> {
    let bad = |_| Error::Unverified("the archive's signature");
    if file.metadata()?.len() != offer.size {
        return Err(Error::Unverified("the archive's length"));
    }
    let mut signed = key.verify_stream(&offer.signature).map_err(bad)?;
    let mut piece = vec![0; 1 << 20];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(Error::Cancelled);
        }
        match file.read(&mut piece)? {
            0 => break,
            read => signed.update(&piece[..read]),
        }
    }
    signed.finalize_and_verify().map_err(bad)
}

fn files(archive: File, into: &Path, cancel: &AtomicBool) -> Result<()> {
    let bad = Error::Unverified;
    fs::set_permissions(into, Permissions::from_mode(0o755))?;
    let whole = liblzma::read::XzDecoder::new(archive).take(MAX_UNPACKED);
    let mut left = MAX_ENTRIES;
    for entry in tar::Archive::new(whole).entries()? {
        if cancel.load(Ordering::Relaxed) {
            return Err(Error::Cancelled);
        }
        let mut entry = entry?;
        left = left.checked_sub(1).ok_or(bad("the package has too many files"))?;
        let Some(path) = inside(&entry.path()?) else {
            return Err(bad("the package has a file outside its folder"));
        };
        let path = into.join(path);
        match entry.header().entry_type() {
            tar::EntryType::Directory if path == into => {}
            tar::EntryType::Directory => {
                fs::create_dir(&path)?;
                fs::set_permissions(&path, Permissions::from_mode(0o755))?;
            }
            tar::EntryType::Regular => {
                let runs = entry.header().mode()? & 0o100 != 0;
                let mut file = File::create_new(&path)?;
                io::copy(&mut entry, &mut file)?;
                file.set_permissions(Permissions::from_mode(if runs { 0o755 } else { 0o644 }))?;
            }
            // Ours has neither links nor devices.
            _ => return Err(bad("the package has something that is no file")),
        }
    }
    Ok(())
}
/// Where a file goes in the package's folder; None for any that would leave it.
fn inside(path: &Path) -> Option<PathBuf> {
    let mut parts = path.components();
    (parts.next()? == Component::Normal(TOP.as_ref())).then_some(())?;
    parts.map(|part| matches!(part, Component::Normal(_)).then_some(part)).collect()
}
