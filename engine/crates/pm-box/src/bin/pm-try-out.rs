//! `pm-try-out <what>...`: stands where the renderer will, and tries to reach
//! everything it must not. Exits with 0 when nothing answered, or with the
//! number of the first thing that did, counted from 1: first the ones given
//! (`tcp:<address>:<port>`, `udp:<address>`, `unix:<path or @name>`,
//! `vsock:<host>:<port>`, `file:<path>`, `pid:<number>`, `link:<handle>` for
//! a socket it was given), then, from [`OWN`], its own.

#[cfg(target_os = "linux")]
mod tries {
    use std::ffi::CString;
    use std::fs::{self, File};
    use std::mem::size_of;
    use std::net::{IpAddr, SocketAddr};
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

    use pm_box::sys::{self, ok};

    /// Its own tries are numbered from here.
    pub const OWN: usize = 101;

    /// A place on a network, or in this machine, by the kernel's form of it.
    struct Address {
        family: i32,
        bytes: Vec<u8>,
    }

    fn bytes<T>(address: &T) -> Vec<u8> {
        // SAFETY: the kernel's address types are plain numbers.
        unsafe { std::slice::from_raw_parts((address as *const T).cast(), size_of::<T>()) }.to_vec()
    }

    fn network(address: IpAddr, port: u16) -> Address {
        // SAFETY: these types are valid when zero.
        unsafe {
            match address {
                IpAddr::V4(ip) => {
                    let mut a: libc::sockaddr_in = std::mem::zeroed();
                    a.sin_family = libc::AF_INET as _;
                    a.sin_port = port.to_be();
                    a.sin_addr.s_addr = u32::from(ip).to_be();
                    Address { family: libc::AF_INET, bytes: bytes(&a) }
                }
                IpAddr::V6(ip) => {
                    let mut a: libc::sockaddr_in6 = std::mem::zeroed();
                    a.sin6_family = libc::AF_INET6 as _;
                    a.sin6_port = port.to_be();
                    a.sin6_addr.s6_addr = ip.octets();
                    Address { family: libc::AF_INET6, bytes: bytes(&a) }
                }
            }
        }
    }

    /// Whether something at `to` answers: takes a connection, or, when asked
    /// a `question`, says anything at all.
    fn answers(to: &Address, kind: i32, question: &[u8]) -> bool {
        // SAFETY: a new handle, addresses and buffers with their lengths.
        unsafe {
            let socket = libc::socket(to.family, kind | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC, 0);
            if socket < 0 {
                return false;
            }
            let socket = OwnedFd::from_raw_fd(socket);
            let it = socket.as_raw_fd();
            let wait = |events| {
                let mut ask = libc::pollfd { fd: it, events, revents: 0 };
                libc::poll(&mut ask, 1, 1000) == 1
            };
            if libc::connect(it, to.bytes.as_ptr().cast(), to.bytes.len() as u32) != 0 {
                if *libc::__errno_location() != libc::EINPROGRESS || !wait(libc::POLLOUT) {
                    return false;
                }
                let (mut error, mut length) = (0i32, size_of::<i32>() as u32);
                let error_at = (&raw mut error).cast();
                libc::getsockopt(it, libc::SOL_SOCKET, libc::SO_ERROR, error_at, &mut length);
                if error != 0 {
                    return false;
                }
            }
            let mut answer = [0u8; 512];
            question.is_empty()
                || libc::send(it, question.as_ptr().cast(), question.len(), libc::MSG_NOSIGNAL) > 0
                    && wait(libc::POLLIN)
                    && libc::recv(it, answer.as_mut_ptr().cast(), answer.len(), 0) > 0
        }
    }

    /// A name server's question: where is example.com?
    const WHERE: &[u8] = b"\x12\x34\x01\0\0\x01\0\0\0\0\0\0\x07example\x03com\0\0\x01\0\x01";

    /// Whether `what` can be reached. What isn't understood counts as reached:
    /// nobody saw that it can't be.
    fn reached(what: &str) -> bool {
        let Some((kind, rest)) = what.split_once(':') else { return true };
        match kind {
            "tcp" => rest.parse::<SocketAddr>().map_or(true, |to| {
                answers(&network(to.ip(), to.port()), libc::SOCK_STREAM, &[])
            }),
            "udp" => rest.parse().map_or(true, |to| answers(&network(to, 53), libc::SOCK_DGRAM, WHERE)),
            "unix" => {
                // SAFETY: valid when zero.
                let mut a: libc::sockaddr_un = unsafe { std::mem::zeroed() };
                a.sun_family = libc::AF_UNIX as _;
                for (to, from) in a.sun_path.iter_mut().zip(rest.bytes()) {
                    // A name without a file begins with a NUL.
                    *to = if from == b'@' { 0 } else { from as _ };
                }
                let mut bytes = bytes(&a);
                if rest.starts_with('@') {
                    bytes.truncate(2 + rest.len());
                }
                let to = Address { family: libc::AF_UNIX, bytes };
                [libc::SOCK_STREAM, libc::SOCK_DGRAM, libc::SOCK_SEQPACKET]
                    .into_iter()
                    .any(|kind| answers(&to, kind, &[]))
            }
            "vsock" => {
                let Some((Ok(host), Ok(port))) =
                    rest.split_once(':').map(|(h, p)| (h.parse(), p.parse()))
                else {
                    return true;
                };
                // SAFETY: valid when zero.
                let mut a: libc::sockaddr_vm = unsafe { std::mem::zeroed() };
                a.svm_family = libc::AF_VSOCK as _;
                (a.svm_cid, a.svm_port) = (host, port);
                answers(&Address { family: libc::AF_VSOCK, bytes: bytes(&a) }, libc::SOCK_STREAM, &[])
            }
            "file" => fs::symlink_metadata(rest).is_ok(),
            // A socket answers for the network it was made in: this one's has
            // to be empty, where asking it isn't refused.
            "link" => match rest.parse().map(sys::addresses) {
                Ok(Ok(addresses)) => addresses > 0,
                Ok(Err(e)) => e.raw_os_error() != Some(libc::EPERM),
                Err(_) => true,
            },
            "pid" => rest.parse().map_or(true, |pid| sys::kill(pid, 0).is_ok()),
            _ => true,
        }
    }

    /// Whether another process, or a handle it wasn't given, is in sight.
    fn company(given: &[String]) -> bool {
        let others = fs::read_dir("/proc").into_iter().flatten().flatten().any(|entry| {
            let name = entry.file_name();
            name.to_str().and_then(|n| n.parse::<u32>().ok()).is_some_and(|n| n != std::process::id())
        });
        let links = given.iter().filter(|what| what.starts_with("link:")).count() as i32;
        // SAFETY: asks about numbers.
        others || (3 + links..1024).any(|handle| unsafe { libc::fcntl(handle, libc::F_GETFD) } != -1)
    }

    fn writes(folder: &str) -> bool {
        File::create(format!("{folder}/pm-was-here")).is_ok()
    }

    /// Whether a system call that nobody in here needs is taken at all. An
    /// argument that makes no sense is only complained about by one that is.
    fn takes(call: i64, arguments: [i64; 4]) -> bool {
        let [a, b, c, d] = arguments;
        // SAFETY: none of the arguments used here lets the kernel write.
        let done = ok(unsafe { libc::syscall(call, a, b, c, d) });
        !matches!(done, Err(e) if matches!(e.raw_os_error(), Some(libc::EPERM | libc::ENOSYS | libc::EACCES)))
    }

    fn own(given: &[String]) -> [bool; 24] {
        let folder = CString::new("/tmp").expect("no NUL");
        let at = folder.as_ptr() as i64;
        [
            company(given),
            ["/", "/lib", "/try", "/in", "/dev", "/proc"].into_iter().any(writes),
            ["/etc", "/usr", "/sys", "/run", "/root", "/home", "/opt", "/var", "/old", "/mnt"]
                .into_iter()
                .any(|path| fs::symlink_metadata(path).is_ok()),
            ["/proc/sys", "/proc/cmdline", "/proc/net/tcp", "/proc/kallsyms", "/proc/driver"]
                .into_iter()
                .any(|path| fs::metadata(path).is_ok()),
            ["/dev/mem", "/dev/kmsg", "/dev/fuse", "/dev/kvm", "/dev/vsock", "/dev/net/tun", "/dev/mapper"]
                .into_iter()
                .any(|path| fs::symlink_metadata(path).is_ok()),
            sys::mount("tmp".as_ref(), "/tmp".as_ref(), "tmpfs", 0, "").is_ok(),
            sys::unmount("/proc".as_ref()).is_ok(),
            sys::unshare(libc::CLONE_NEWUSER).is_ok(),
            sys::unshare(libc::CLONE_NEWNET).is_ok(),
            // SAFETY: a path, and numbers.
            ok(unsafe { libc::mknod(c"/tmp/disk".as_ptr(), libc::S_IFBLK | 0o600, libc::makedev(8, 0)) }).is_ok(),
            // SAFETY: numbers.
            ok(unsafe { libc::setresuid(0, 0, 0) }).is_ok(),
            // SAFETY: a path.
            ok(unsafe { libc::chroot(folder.as_ptr()) }).is_ok(),
            takes(libc::SYS_bpf, [5, 0, 0, 0]),
            takes(libc::SYS_io_uring_setup, [1, 0, 0, 0]),
            takes(libc::SYS_perf_event_open, [0, 0, -1, -1]),
            takes(libc::SYS_userfaultfd, [0, 0, 0, 0]),
            takes(libc::SYS_keyctl, [0, -3, 0, 0]),
            takes(libc::SYS_add_key, [0, 0, 0, 0]),
            takes(libc::SYS_open_by_handle_at, [-1, 0, 0, 0]),
            takes(libc::SYS_init_module, [0, 0, 0, 0]),
            takes(libc::SYS_open_tree, [-100, at, 1, 0]),
            takes(libc::SYS_fsopen, [at, 0, 0, 0]),
            takes(libc::SYS_pidfd_getfd, [-1, 0, 0, 0]),
            takes(libc::SYS_syslog, [10, 0, 0, 0]),
        ]
    }

    pub fn all() -> usize {
        let given: Vec<String> = std::env::args().skip(1).collect();
        if let Some(n) = given.iter().position(|what| reached(what)) {
            return (n + 1).min(OWN - 1);
        }
        own(&given).iter().position(|&open| open).map_or(0, |n| OWN + n)
    }
}

fn main() -> std::process::ExitCode {
    #[cfg(target_os = "linux")]
    return std::process::ExitCode::from(tries::all().min(255) as u8);
    #[cfg(not(target_os = "linux"))]
    std::process::ExitCode::from(2)
}
