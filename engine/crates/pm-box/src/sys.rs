//! What the walls ask of the kernel, as functions that fail with its error.

use std::ffi::{CString, c_char, c_int, c_long, c_ulong};
use std::io::{Error, Result};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::ptr;

pub fn ok(result: impl Into<i64>) -> Result<i64> {
    match result.into() {
        -1 => Err(Error::last_os_error()),
        n => Ok(n),
    }
}

pub fn text(path: impl AsRef<Path>) -> CString {
    CString::new(path.as_ref().as_os_str().as_bytes()).expect("a path without a NUL")
}

/// Mounts `source` of `kind` at `target`.
pub fn mount(source: &Path, target: &Path, kind: &str, flags: c_ulong, options: &str) -> Result<()> {
    let (source, target) = (text(source), text(target));
    let (kind, options) = (text(kind), text(options));
    // SAFETY: four strings that end with a NUL and outlive the call.
    let done = unsafe {
        libc::mount(source.as_ptr(), target.as_ptr(), kind.as_ptr(), flags, options.as_ptr().cast())
    };
    ok(done).map(drop)
}

/// Shows `source` at `target` too. The flags of a bind only count when it is
/// mounted again.
pub fn bind(source: &Path, target: &Path, flags: c_ulong) -> Result<()> {
    mount(source, target, "", libc::MS_BIND, "")?;
    mount(Path::new(""), target, "", libc::MS_BIND | libc::MS_REMOUNT | flags, "")
}

pub fn unmount(target: &Path) -> Result<()> {
    let target = text(target);
    // SAFETY: a string that ends with a NUL.
    ok(unsafe { libc::umount2(target.as_ptr(), libc::MNT_DETACH) }).map(drop)
}

pub fn unshare(what: c_int) -> Result<()> {
    // SAFETY: a number.
    ok(unsafe { libc::unshare(what) }).map(drop)
}

pub fn limit(resource: c_int, most: u64) -> Result<()> {
    let most = libc::rlimit { rlim_cur: most as _, rlim_max: most as _ };
    // SAFETY: an initialized limit.
    ok(unsafe { libc::setrlimit(resource as _, &most) }).map(drop)
}

/// No dump is made of this process and what it starts: it would write what is
/// in memory where others read it.
pub fn no_dumps() -> Result<()> {
    // No limit says so of one that goes through a socket.
    let dumps = std::fs::read_to_string("/proc/sys/kernel/core_pattern")?;
    if dumps.starts_with('@') {
        return Err(Error::other("dumps go through a socket"));
    }
    // 0 still hands one to a program, 1 doesn't, and is too small for a file.
    limit(libc::RLIMIT_CORE as c_int, 1)
}

pub fn prctl(what: c_int, value: c_ulong) -> Result<()> {
    const NONE: c_ulong = 0;
    // SAFETY: only options that take numbers are asked for.
    ok(unsafe { libc::prctl(what, value, NONE, NONE, NONE) }).map(drop)
}

/// Two connected sockets, closed when a program is started.
pub fn pair(kind: c_int) -> Result<(OwnedFd, OwnedFd)> {
    let mut ends = [0; 2];
    // SAFETY: room for the two handles, which nobody else has.
    unsafe {
        ok(libc::socketpair(libc::AF_UNIX, kind | libc::SOCK_CLOEXEC, 0, ends.as_mut_ptr()))?;
        Ok((OwnedFd::from_raw_fd(ends[0]), OwnedFd::from_raw_fd(ends[1])))
    }
}

/// `count` pairs that belong to no network of this machine. A socket keeps the
/// network it was made in and answers for it, whoever holds it. The thread
/// that makes them is gone when this returns.
pub fn pairs_apart(count: usize) -> Result<Vec<(OwnedFd, OwnedFd)>> {
    let made = std::thread::spawn(move || {
        unshare(libc::CLONE_NEWNET)?;
        (0..count).map(|_| pair(libc::SOCK_STREAM)).collect()
    });
    made.join().unwrap_or_else(|_| Err(Error::other("no pairs")))
}

/// How many addresses the network that `socket` belongs to has.
pub fn addresses(socket: RawFd) -> Result<usize> {
    // SAFETY: valid when zero, and room for as many as it says there is.
    unsafe {
        let mut all: [libc::ifreq; 8] = std::mem::zeroed();
        let mut ask: libc::ifconf = std::mem::zeroed();
        ask.ifc_len = size_of_val(&all) as c_int;
        ask.ifc_ifcu.ifcu_req = all.as_mut_ptr();
        ok(libc::ioctl(socket, libc::SIOCGIFCONF as _, &mut ask))?;
        Ok(ask.ifc_len as usize / size_of::<libc::ifreq>())
    }
}

pub fn pipe() -> Result<(OwnedFd, OwnedFd)> {
    let mut ends = [0; 2];
    // SAFETY: as in `pair`.
    unsafe {
        ok(libc::pipe2(ends.as_mut_ptr(), libc::O_CLOEXEC))?;
        Ok((OwnedFd::from_raw_fd(ends[0]), OwnedFd::from_raw_fd(ends[1])))
    }
}

/// Splits this process, which has one thread, with `flags` of `clone`.
/// Nothing in the new one, a number in the old one.
pub fn split(flags: c_int) -> Result<Option<i32>> {
    let flags = c_long::from(flags | libc::SIGCHLD);
    // SAFETY: without a stack of its own it goes on here, as after a fork.
    // The other arguments are only read with flags nobody passes.
    let pid = ok(unsafe { libc::syscall(libc::SYS_clone, flags, 0, 0, 0, 0) })?;
    Ok((pid != 0).then_some(pid as i32))
}

/// Makes `handles` this process's handles 0, 1, 2 and so on, then `last`, and
/// closes every other. Returns the number `last` has now.
pub fn hand_over(handles: &[RawFd], last: RawFd) -> Result<RawFd> {
    let all = handles.iter().chain([&last]);
    // Out of the way first, or one could land on another.
    let aside: Vec<RawFd> = all
        // SAFETY: numbers only; a handle that isn't one is an error.
        .map(|&handle| ok(unsafe { libc::fcntl(handle, libc::F_DUPFD, 200) }).map(|n| n as RawFd))
        .collect::<Result<_>>()?;
    for (number, handle) in aside.iter().enumerate() {
        // SAFETY: as above.
        ok(unsafe { libc::dup2(*handle, number as RawFd) })?;
    }
    let last = handles.len() as RawFd;
    // SAFETY: as above.
    unsafe {
        ok(libc::fcntl(last, libc::F_SETFD, libc::FD_CLOEXEC))?;
        ok(libc::syscall(libc::SYS_close_range, last + 1, c_int::MAX, 0))?;
    }
    Ok(last)
}

/// Becomes the user `id` and nobody else, with none of root's rights left.
pub fn become_user(id: u32) -> Result<()> {
    // SAFETY: numbers, and an empty list of groups.
    unsafe {
        for right in 0.. {
            if libc::prctl(libc::PR_CAPBSET_DROP, right as c_ulong, 0, 0, 0) != 0 {
                match Error::last_os_error().raw_os_error() {
                    // The first one the kernel doesn't know.
                    Some(libc::EINVAL) if right > 0 => break,
                    _ => return Err(Error::last_os_error()),
                }
            }
        }
        ok(libc::setgroups(0, ptr::null()))?;
        ok(libc::setresgid(id, id, id))?;
        ok(libc::setresuid(id, id, id))?;
    }
    prctl(libc::PR_SET_NO_NEW_PRIVS, 1)?;
    // Ends with whoever started it. Becoming another user forgets this.
    prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL as c_ulong)
}

/// Turns into `run`, a program and its arguments. Only returns when it can't.
pub fn start(run: &[String], environment: &[String]) -> Error {
    let own = |all: &[String]| all.iter().map(text).collect::<Vec<_>>();
    let (run, environment) = (own(run), own(environment));
    let list = |all: &[CString]| -> Vec<*const c_char> {
        all.iter().map(|one| one.as_ptr()).chain([ptr::null()]).collect()
    };
    let (arguments, variables) = (list(&run), list(&environment));
    // SAFETY: lists that end with a null, of strings that outlive the call.
    unsafe { libc::execve(arguments[0], arguments.as_ptr(), variables.as_ptr()) };
    Error::last_os_error()
}

pub fn kill(pid: i32, signal: c_int) -> Result<()> {
    // SAFETY: numbers.
    ok(unsafe { libc::kill(pid, signal) }).map(drop)
}

/// Whether there is something to read, or the other end is gone, within
/// `millis`.
pub fn ready(handle: &impl AsRawFd, millis: c_int) -> Result<bool> {
    let mut ask = libc::pollfd { fd: handle.as_raw_fd(), events: libc::POLLIN, revents: 0 };
    // SAFETY: one initialized question.
    match ok(unsafe { libc::poll(&mut ask, 1, millis) }) {
        Ok(n) => Ok(n > 0),
        Err(e) if e.raw_os_error() == Some(libc::EINTR) => Ok(false),
        Err(e) => Err(e),
    }
}
