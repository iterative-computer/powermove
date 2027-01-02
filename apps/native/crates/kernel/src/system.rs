//! What saving a project asks of the system beyond the standard library,
//! the same on each: two renames that never replace a file unseen, named
//! marks on a file, where an open file is now, and which process and which
//! computer this is.

use std::ffi::CString;
use std::fs::File;
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

pub(crate) use system::{host_id, started_of, uncollected};

/// Exchanges two names atomically. The one a person sees goes first: a file
/// manager is told of two moves, and the second has to be the one to it, or
/// it takes the file for moved away (GNOME Files).
pub(crate) fn exchange(seen: &Path, private: &Path) -> io::Result<()> {
    rename(seen, private, system::EXCHANGE)
}

/// Renames only when nothing holds the new name.
pub(crate) fn rename_exclusive(from: &Path, to: &Path) -> io::Result<()> {
    rename(from, to, system::EXCLUSIVE)
}

fn rename(from: &Path, to: &Path, flag: libc::c_uint) -> io::Result<()> {
    let (from, to) = (c_path(from)?, c_path(to)?);
    // SAFETY: both are NUL-terminated strings that outlive the call.
    checked(unsafe {
        system::rename_at(
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            flag,
        )
    } as isize)
    .map(drop)
}

/// Whether the volume or the system doesn't have the call at all, rather
/// than that it failed.
pub(crate) fn unsupported(e: &io::Error) -> bool {
    matches!(e.raw_os_error(), Some(libc::ENOTSUP | libc::EINVAL))
        || cfg!(target_os = "linux") && e.raw_os_error() == Some(libc::ENOSYS)
}

/// Marks the file at `path` (no link is followed).
pub(crate) fn mark_path(path: &Path, name: &str, value: &str) -> io::Result<()> {
    let (path, name) = (c_path(path)?, system::mark_name(name)?);
    // SAFETY: C strings and a buffer of the stated length.
    checked(unsafe { system::set_on_path(&path, &name, value.as_bytes()) } as isize).map(drop)
}

/// Marks an open file.
pub(crate) fn mark_file(file: &File, name: &str, value: &str) -> io::Result<()> {
    let name = system::mark_name(name)?;
    // SAFETY: a live descriptor, a C string and a buffer of the stated length.
    checked(unsafe { system::set_on_file(file.as_raw_fd(), &name, value.as_bytes()) } as isize)
        .map(drop)
}

/// Takes a mark off an open file.
pub(crate) fn unmark_file(file: &File, name: &str) -> io::Result<()> {
    let name = system::mark_name(name)?;
    // SAFETY: a live descriptor and a C string.
    checked(unsafe { system::remove_from_file(file.as_raw_fd(), &name) } as isize).map(drop)
}

/// What the file at `path` is marked with under `name`: at most 256 bytes.
pub(crate) fn mark_of(path: &Path, name: &str) -> Option<Vec<u8>> {
    let (path, name) = (c_path(path).ok()?, system::mark_name(name).ok()?);
    let mut value = vec![0u8; 256];
    // SAFETY: C strings and a buffer of the stated length.
    let length = checked(unsafe { system::get_from_path(&path, &name, &mut value) }).ok()?;
    value.truncate(length);
    Some(value)
}

/// Where the system says this open file is now (it follows a rename or a
/// move on its volume). `None` when it has no name any more.
pub(crate) fn path_of(file: &File) -> Option<PathBuf> {
    use std::os::unix::fs::MetadataExt;
    let path = system::path_of(file)?;
    file.metadata().is_ok_and(|m| m.nlink() > 0).then_some(path)
}

fn c_path(path: &Path) -> io::Result<CString> {
    Ok(CString::new(path.as_os_str().as_bytes())?)
}

fn checked(answer: isize) -> io::Result<usize> {
    usize::try_from(answer).map_err(|_| io::Error::last_os_error())
}

/// The computer's name, for a person.
pub(crate) fn computer_name() -> String {
    let mut buf = [0u8; 256];
    // SAFETY: a buffer of the stated length; the name is NUL-terminated
    // when it fits.
    if unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len() - 1) } != 0 {
        return String::new();
    }
    let len = buf.iter().position(|b| *b == 0).unwrap_or(0);
    let name = String::from_utf8_lossy(&buf[..len]).into_owned();
    name.strip_suffix(".local").unwrap_or(&name).to_owned()
}

#[cfg(target_os = "macos")]
mod system {
    use super::*;
    use std::ffi::CStr;

    pub(super) use libc::{
        RENAME_EXCL as EXCLUSIVE, RENAME_SWAP as EXCHANGE, renameatx_np as rename_at,
    };

    pub(super) fn mark_name(name: &str) -> io::Result<CString> {
        Ok(CString::new(name)?)
    }
    pub(super) unsafe fn set_on_path(path: &CStr, name: &CStr, value: &[u8]) -> libc::c_int {
        let (bytes, flag) = (value.as_ptr().cast(), libc::XATTR_NOFOLLOW);
        // SAFETY: as the caller promises.
        unsafe { libc::setxattr(path.as_ptr(), name.as_ptr(), bytes, value.len(), 0, flag) }
    }
    pub(super) unsafe fn set_on_file(file: i32, name: &CStr, value: &[u8]) -> libc::c_int {
        // SAFETY: as the caller promises.
        unsafe {
            libc::fsetxattr(
                file,
                name.as_ptr(),
                value.as_ptr().cast(),
                value.len(),
                0,
                0,
            )
        }
    }
    pub(super) unsafe fn remove_from_file(file: i32, name: &CStr) -> libc::c_int {
        // SAFETY: as the caller promises.
        unsafe { libc::fremovexattr(file, name.as_ptr(), 0) }
    }
    pub(super) unsafe fn get_from_path(path: &CStr, name: &CStr, value: &mut [u8]) -> isize {
        let (bytes, flag) = (value.as_mut_ptr().cast(), libc::XATTR_NOFOLLOW);
        // SAFETY: as the caller promises.
        unsafe { libc::getxattr(path.as_ptr(), name.as_ptr(), bytes, value.len(), 0, flag) }
    }

    pub(super) fn path_of(file: &File) -> Option<PathBuf> {
        use std::os::unix::ffi::OsStringExt;
        let mut buf = vec![0u8; libc::PATH_MAX as usize];
        // SAFETY: a live descriptor and a PATH_MAX buffer, as F_GETPATH asks.
        if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETPATH, buf.as_mut_ptr()) } != 0 {
            return None;
        }
        let len = buf.iter().position(|b| *b == 0)?;
        buf.truncate(len);
        Some(PathBuf::from(std::ffi::OsString::from_vec(buf)))
    }

    /// The machine's hardware identifier.
    pub(crate) fn host_id() -> String {
        unsafe extern "C" {
            fn gethostuuid(id: *mut u8, wait: *const libc::timespec) -> libc::c_int;
        }
        let mut id = [0u8; 16];
        let wait = libc::timespec {
            tv_sec: 1,
            tv_nsec: 0,
        };
        // SAFETY: a 16-byte buffer and a valid timeout, as the call asks.
        if unsafe { gethostuuid(id.as_mut_ptr(), &wait) } == 0 {
            id.iter().map(|byte| format!("{byte:02x}")).collect()
        } else {
            computer_name()
        }
    }

    /// When the process `pid` of this machine started, if it runs.
    pub(crate) fn started_of(pid: u32) -> Option<u64> {
        let mut info = std::mem::MaybeUninit::<libc::proc_bsdinfo>::zeroed();
        let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
        // SAFETY: output storage of the stated size, read only when filled.
        let info = unsafe {
            if libc::proc_pidinfo(
                pid as libc::c_int,
                libc::PROC_PIDTBSDINFO,
                0,
                info.as_mut_ptr().cast(),
                size,
            ) != size
            {
                return None;
            }
            info.assume_init()
        };
        Some(info.pbi_start_tvsec * 1_000_000 + info.pbi_start_tvusec)
    }

    /// Whether `pid` ended and only its parent hasn't noticed, which it may
    /// never do: it still answers a signal, and holds nothing.
    pub(crate) fn uncollected(pid: u32) -> bool {
        let mut path = [0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
        // SAFETY: proc_pidpath writes at most the buffer's length.
        let n =
            unsafe { libc::proc_pidpath(pid as i32, path.as_mut_ptr().cast(), path.len() as u32) };
        n <= 0 && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
    }
}

#[cfg(target_os = "linux")]
mod system {
    use super::*;
    use pm_model::hash::sha256_hex;
    use std::ffi::CStr;

    pub(super) use libc::{
        RENAME_EXCHANGE as EXCHANGE, RENAME_NOREPLACE as EXCLUSIVE, renameat2 as rename_at,
    };

    /// A program's own marks have a prefix here.
    pub(super) fn mark_name(name: &str) -> io::Result<CString> {
        Ok(CString::new(format!("user.{name}"))?)
    }
    pub(super) unsafe fn set_on_path(path: &CStr, name: &CStr, value: &[u8]) -> libc::c_int {
        let bytes = value.as_ptr().cast();
        // SAFETY: as the caller promises.
        unsafe { libc::lsetxattr(path.as_ptr(), name.as_ptr(), bytes, value.len(), 0) }
    }
    pub(super) unsafe fn set_on_file(file: i32, name: &CStr, value: &[u8]) -> libc::c_int {
        // SAFETY: as the caller promises.
        unsafe { libc::fsetxattr(file, name.as_ptr(), value.as_ptr().cast(), value.len(), 0) }
    }
    pub(super) unsafe fn remove_from_file(file: i32, name: &CStr) -> libc::c_int {
        // SAFETY: as the caller promises.
        unsafe { libc::fremovexattr(file, name.as_ptr()) }
    }
    pub(super) unsafe fn get_from_path(path: &CStr, name: &CStr, value: &mut [u8]) -> isize {
        let bytes = value.as_mut_ptr().cast();
        // SAFETY: as the caller promises.
        unsafe { libc::lgetxattr(path.as_ptr(), name.as_ptr(), bytes, value.len()) }
    }

    pub(super) fn path_of(file: &File) -> Option<PathBuf> {
        std::fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd())).ok()
    }

    /// The installation's identifier. It is not to be shown to others, and a
    /// save's record travels with its folder: a hash only this app makes.
    pub(crate) fn host_id() -> String {
        match std::fs::read_to_string("/etc/machine-id") {
            Ok(id) if id.trim().len() == 32 => {
                sha256_hex(format!("powermove save {}", id.trim()).as_bytes())[..32].to_owned()
            }
            _ => computer_name(),
        }
    }

    /// The fields of `/proc/<pid>/stat` from the third, the state, on. The
    /// second is the program's name in brackets and may hold anything.
    fn stat_of(pid: u32) -> Option<Vec<String>> {
        let stat = std::fs::read(format!("/proc/{pid}/stat")).ok()?;
        let stat = String::from_utf8_lossy(&stat);
        let (_, fields) = stat.rsplit_once(')')?;
        Some(fields.split_whitespace().map(str::to_owned).collect())
    }

    /// What tells the process `pid` from any other that had or gets its
    /// number, if it runs: its start, counted from the machine's, and which
    /// start of the machine that was.
    pub(crate) fn started_of(pid: u32) -> Option<u64> {
        let ticks: u64 = stat_of(pid)?.get(19)?.parse().ok()?;
        let boot = std::fs::read("/proc/sys/kernel/random/boot_id").unwrap_or_default();
        let boot = u64::from_str_radix(&sha256_hex(&boot)[..16], 16).ok()?;
        Some((boot ^ ticks).max(1))
    }

    /// Whether `pid` ended and only its parent hasn't noticed, which it may
    /// never do: it still answers a signal, and holds nothing.
    pub(crate) fn uncollected(pid: u32) -> bool {
        stat_of(pid)
            .is_some_and(|fields| matches!(fields.first().map(String::as_str), Some("Z" | "X")))
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    /// What GNOME Files goes by: after an exchange the last thing said about
    /// the file a person sees is that it was moved there.
    #[test]
    fn the_last_event_of_an_exchange_brings_the_seen_file() {
        let dir = tempfile::tempdir().unwrap();
        let [seen, private] = ["cut.pmv", ".cut.pmv.tmp"].map(|name| dir.path().join(name));
        std::fs::write(&seen, "old").unwrap();
        std::fs::write(&private, "new").unwrap();
        let path = c_path(dir.path()).unwrap();
        // SAFETY: a path that outlives the call; the handle is closed below.
        let watch = unsafe { libc::inotify_init1(libc::IN_CLOEXEC | libc::IN_NONBLOCK) };
        // SAFETY: as above.
        unsafe { libc::inotify_add_watch(watch, path.as_ptr(), libc::IN_MOVE) };
        exchange(&seen, &private).unwrap();
        let mut bytes = [0u8; 4096];
        // SAFETY: reads at most the buffer's length, then closes the handle.
        let read = unsafe { libc::read(watch, bytes.as_mut_ptr().cast(), bytes.len()) };
        // SAFETY: as above.
        unsafe { libc::close(watch) };
        let mut events = &bytes[..usize::try_from(read).unwrap()];
        let mut last = 0;
        while let [_, _, _, _, a, b, c, d, _, _, _, _, e, f, g, h, rest @ ..] = events {
            let (name, next) = rest.split_at(u32::from_ne_bytes([*e, *f, *g, *h]) as usize);
            if name.split(|b| *b == 0).next() == Some(b"cut.pmv") {
                last = u32::from_ne_bytes([*a, *b, *c, *d]);
            }
            events = next;
        }
        assert_eq!(last, libc::IN_MOVED_TO);
        assert_eq!(std::fs::read(&seen).unwrap(), b"new");
        assert_eq!(std::fs::read(&private).unwrap(), b"old");
    }
}
