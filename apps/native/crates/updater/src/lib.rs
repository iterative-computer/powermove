//! Powermove for Linux updates itself: it reads the same kind of appcast as
//! the Mac's Sparkle, signed with the same key, and puts a new folder in the
//! place of its own.
//!
//! - [`feed`] reads the appcast and says what it offers.
//! - [`fetch`] downloads, resuming what an earlier try left.
//! - [`package`] checks the archive's signature, then unpacks it.
//! - [`folder`] keeps the new version beside the app, exchanges the two in one
//!   step, and goes back when the new one doesn't start.
//!
//! Nothing here decides when: that is the app's `updates`.
#![cfg(target_os = "linux")]

pub mod feed;
pub mod fetch;
pub mod folder;
pub mod package;

use std::{fmt, io};

/// Why there is no update.
#[derive(Debug)]
pub enum Error {
    /// No answer, or one that stopped: another try may go on from there.
    Network(String),
    /// Not enough room for the download or the new version.
    Full,
    /// Not signed with Powermove's key, or not what the feed says it is.
    Unverified(&'static str),
    /// The person stopped it.
    Cancelled,
    Io(io::Error),
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Network(why) => write!(f, "no answer: {why}"),
            Self::Full => f.write_str("the disk is full"),
            Self::Unverified(why) => write!(f, "not verified: {why}"),
            Self::Cancelled => f.write_str("cancelled"),
            Self::Io(error) => error.fmt(f),
        }
    }
}
impl std::error::Error for Error {}
impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => Self::Full,
            _ => Self::Io(error),
        }
    }
}
pub type Result<T> = std::result::Result<T, Error>;

/// `2.1.0` in order; anything else is no release's version.
pub fn number(version: &str) -> Option<[u32; 3]> {
    let mut parts = version.split('.').map(|part| {
        let plain = !part.is_empty() && part.len() < 10 && part.bytes().all(|b| b.is_ascii_digit());
        plain.then(|| part.parse().ok()).flatten()
    });
    let number = [parts.next()??, parts.next()??, parts.next()??];
    parts.next().is_none().then_some(number)
}

/// The bytes free for this person on the disk that holds `path`.
fn free(path: &std::path::Path) -> io::Result<u64> {
    use std::os::unix::ffi::OsStrExt as _;
    let path = std::ffi::CString::new(path.as_os_str().as_bytes())?;
    // SAFETY: a plain call that fills the zeroed struct it is given.
    unsafe {
        let mut stat: libc::statvfs = std::mem::zeroed();
        if libc::statvfs(path.as_ptr(), &mut stat) != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(stat.f_bavail.saturating_mul(stat.f_frsize))
    }
}
