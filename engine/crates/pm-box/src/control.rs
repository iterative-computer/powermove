//! What the fetcher asks of `pm-machine`, which alone has root's rights, and
//! what it is answered. A message is a line of text of its own on a socket
//! between the two. Nothing of a box comes this way.
//!
//! | Asked | Answered |
//! | --- | --- |
//! | `room <bytes> <video>` | `ready`, or `full` |
//! | `try <address:port>...` | `ready`, `out <n>`, or `wall <n>` |
//! | `draw <engine> <seconds>` | `ready`, or `wall <n>`, `wall 7` before a `try` that was `ready`; and when it is over `ended <who> <how> <n>`, with the video when there is one |

use std::io::{Error, ErrorKind, Result};
use std::mem::{size_of, zeroed};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::ptr;

use crate::sys;

/// The handles the fetcher is started with.
pub const SOCKET: RawFd = 3;
/// The lines of the box that draws.
pub const LINES: RawFd = 4;

/// The folder the fetcher fills, and the user it is.
pub const INPUT: &str = "/run/powermove/in";
pub const FETCHER: u32 = 61001;

/// The longest message.
const MOST: usize = 4096;
/// Room for one handle beside a message.
const BESIDE: usize = 64;

/// Sends `line`, and `handle` with it.
pub fn send(socket: &impl AsRawFd, line: &str, handle: Option<&OwnedFd>) -> Result<()> {
    let mut data = libc::iovec { iov_base: line.as_ptr().cast_mut().cast(), iov_len: line.len() };
    let mut beside = [0u64; BESIDE / 8];
    // SAFETY: the message points to `data` and `beside`, which outlive it, and
    // `beside` has room for one handle and its header.
    unsafe {
        let mut message: libc::msghdr = zeroed();
        (message.msg_iov, message.msg_iovlen) = (&mut data, 1);
        if let Some(handle) = handle {
            message.msg_control = beside.as_mut_ptr().cast();
            message.msg_controllen = libc::CMSG_SPACE(size_of::<RawFd>() as u32) as _;
            let header = libc::CMSG_FIRSTHDR(&message);
            (*header).cmsg_level = libc::SOL_SOCKET;
            (*header).cmsg_type = libc::SCM_RIGHTS;
            (*header).cmsg_len = libc::CMSG_LEN(size_of::<RawFd>() as u32) as _;
            ptr::write_unaligned(libc::CMSG_DATA(header).cast(), handle.as_raw_fd());
        }
        sys::ok(libc::sendmsg(socket.as_raw_fd(), &message, libc::MSG_NOSIGNAL) as i64).map(drop)
    }
}

/// The next message, and the handle that came with it. An error when the
/// other end is gone.
pub fn receive(socket: &impl AsRawFd) -> Result<(String, Option<OwnedFd>)> {
    let mut line = vec![0u8; MOST];
    let mut data = libc::iovec { iov_base: line.as_mut_ptr().cast(), iov_len: line.len() };
    let mut beside = [0u64; BESIDE / 8];
    // SAFETY: as in `send`; a handle that came is nobody else's.
    let (length, handle) = unsafe {
        let mut message: libc::msghdr = zeroed();
        (message.msg_iov, message.msg_iovlen) = (&mut data, 1);
        message.msg_control = beside.as_mut_ptr().cast();
        message.msg_controllen = BESIDE as _;
        let length = loop {
            match sys::ok(libc::recvmsg(socket.as_raw_fd(), &mut message, libc::MSG_CMSG_CLOEXEC) as i64) {
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                done => break done?,
            }
        };
        let header = libc::CMSG_FIRSTHDR(&message);
        let handle = (!header.is_null() && (*header).cmsg_type == libc::SCM_RIGHTS)
            .then(|| OwnedFd::from_raw_fd(ptr::read_unaligned(libc::CMSG_DATA(header).cast())));
        if message.msg_flags & (libc::MSG_TRUNC | libc::MSG_CTRUNC) != 0 {
            return Err(ErrorKind::InvalidData.into());
        }
        (length as usize, handle)
    };
    if length == 0 {
        return Err(ErrorKind::UnexpectedEof.into());
    }
    line.truncate(length);
    String::from_utf8(line).map(|line| (line, handle)).map_err(Error::other)
}
