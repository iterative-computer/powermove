//! Landlock: what a Linux program gives up, for itself and all it starts.
use std::{ffi::c_int, io};

/// What is named here has no exception, so it is refused. The kernel's own
/// `landlock_ruleset_attr`.
#[derive(Default)]
#[repr(C)]
pub struct Landlock {
    pub files: u64,
    pub network: u64,
    pub scopes: u64,
}
impl Landlock {
    /// In `scopes`, from version 6 (Linux 6.12) on: an abstract socket of a
    /// program that didn't give this up too.
    pub const ABSTRACT_SOCKETS: u64 = 1;
    /// Of the running kernel, below 1 without Landlock.
    pub fn version() -> i64 {
        const VERSION: u32 = 1;
        // SAFETY: with this flag the kernel only answers with a number.
        unsafe {
            libc::syscall(libc::SYS_landlock_create_ruleset, std::ptr::null::<u8>(), 0, VERSION)
        }
    }
    /// From now on this thread, which must already have no new privileges. Safe
    /// between fork and exec.
    pub fn refuse(&self) -> io::Result<()> {
        // SAFETY: a structure the kernel copies, and a descriptor that is ours.
        unsafe {
            let rules = libc::syscall(libc::SYS_landlock_create_ruleset, self, size_of::<Self>(), 0);
            if rules == -1 {
                return Err(io::Error::last_os_error());
            }
            let refused = match libc::syscall(libc::SYS_landlock_restrict_self, rules, 0) {
                0 => Ok(()),
                _ => Err(io::Error::last_os_error()),
            };
            libc::close(rules as c_int);
            refused
        }
    }
}
