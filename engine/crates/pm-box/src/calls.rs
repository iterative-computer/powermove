//! The system calls a program behind the walls may make: a list of what is
//! allowed. Any other is answered as by a kernel that doesn't have it, which is
//! when libraries go on without it, or another way. A listed one with an
//! argument that isn't allowed is answered "not permitted".

use std::io::Result;

use libc::{BPF_ABS, BPF_ALU, BPF_AND, BPF_JEQ, BPF_JMP, BPF_JSET, BPF_K, BPF_LD, BPF_RET, BPF_W};

use crate::sys::{ok, prctl};

/// Whose place it is.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Calls {
    /// Opens footage and pictures, and compiles shaders, each in a process
    /// of its own.
    Open,
    /// Draws and encodes, with the card: threads, but no other process.
    Draw,
    /// Only for the test before a job: `Draw`, and what it takes to try to
    /// reach something. Whatever is out of reach here is so without this list.
    Reach,
}

/// Allowed for everyone.
const ALL: &[i64] = &[
    libc::SYS_read, libc::SYS_write, libc::SYS_readv, libc::SYS_writev, libc::SYS_pread64, libc::SYS_pwrite64,
    libc::SYS_openat, libc::SYS_close, libc::SYS_lseek, libc::SYS_fstat, libc::SYS_newfstatat, libc::SYS_statx,
    libc::SYS_faccessat, libc::SYS_faccessat2, libc::SYS_readlinkat, libc::SYS_getdents64, libc::SYS_getcwd,
    libc::SYS_fcntl, libc::SYS_dup, libc::SYS_dup3, libc::SYS_pipe2, libc::SYS_ppoll, libc::SYS_pselect6,
    libc::SYS_fadvise64,
    libc::SYS_mmap, libc::SYS_munmap, libc::SYS_mprotect, libc::SYS_mremap, libc::SYS_madvise, libc::SYS_brk,
    libc::SYS_futex, libc::SYS_set_tid_address, libc::SYS_set_robust_list, libc::SYS_rseq, libc::SYS_membarrier,
    libc::SYS_rt_sigaction, libc::SYS_rt_sigprocmask, libc::SYS_rt_sigreturn, libc::SYS_sigaltstack,
    libc::SYS_getpid, libc::SYS_gettid, libc::SYS_getppid, libc::SYS_getuid, libc::SYS_geteuid,
    libc::SYS_getgid, libc::SYS_getegid, libc::SYS_tgkill, libc::SYS_sched_yield, libc::SYS_sched_getaffinity,
    libc::SYS_clock_gettime, libc::SYS_clock_getres, libc::SYS_clock_nanosleep, libc::SYS_nanosleep,
    libc::SYS_gettimeofday, libc::SYS_getrandom, libc::SYS_getrusage, libc::SYS_prlimit64, libc::SYS_uname,
    libc::SYS_sysinfo, libc::SYS_restart_syscall, libc::SYS_exit, libc::SYS_exit_group,
    // Between the two boxes. Nobody can make a socket that leads elsewhere.
    libc::SYS_recvfrom, libc::SYS_sendto,
    // Its own folders, and nothing else, can be written to.
    libc::SYS_ftruncate, libc::SYS_fallocate, libc::SYS_unlinkat, libc::SYS_mkdirat, libc::SYS_symlinkat,
    libc::SYS_fsync, libc::SYS_fdatasync, libc::SYS_flock, libc::SYS_fchmod, libc::SYS_fchmodat,
    // The program itself. There is no other to start.
    libc::SYS_execve,
];

/// What older code calls the same things on this kind of processor: allowed
/// wherever the newer name, the first of each two, is.
#[cfg(target_arch = "x86_64")]
const OLD: &[(i64, i64)] = &[
    (libc::SYS_openat, libc::SYS_open), (libc::SYS_openat, libc::SYS_creat),
    (libc::SYS_newfstatat, libc::SYS_stat), (libc::SYS_newfstatat, libc::SYS_lstat),
    (libc::SYS_faccessat, libc::SYS_access), (libc::SYS_readlinkat, libc::SYS_readlink),
    (libc::SYS_getdents64, libc::SYS_getdents), (libc::SYS_dup3, libc::SYS_dup2), (libc::SYS_pipe2, libc::SYS_pipe),
    (libc::SYS_ppoll, libc::SYS_poll), (libc::SYS_pselect6, libc::SYS_select),
    (libc::SYS_unlinkat, libc::SYS_unlink), (libc::SYS_unlinkat, libc::SYS_rmdir),
    (libc::SYS_mkdirat, libc::SYS_mkdir), (libc::SYS_symlinkat, libc::SYS_symlink),
    (libc::SYS_fchmodat, libc::SYS_chmod), (libc::SYS_renameat, libc::SYS_rename), (libc::SYS_linkat, libc::SYS_link),
    (libc::SYS_prlimit64, libc::SYS_getrlimit), (libc::SYS_clock_gettime, libc::SYS_time),
    (libc::SYS_epoll_create1, libc::SYS_epoll_create), (libc::SYS_epoll_pwait, libc::SYS_epoll_wait),
    (libc::SYS_eventfd2, libc::SYS_eventfd),
    // Whoever may wait for a process may split one off, without any flags.
    (libc::SYS_wait4, libc::SYS_fork), (libc::SYS_wait4, libc::SYS_vfork),
    // Where a thread keeps what is its own, which has a register elsewhere.
    (libc::SYS_set_tid_address, libc::SYS_arch_prctl),
];
#[cfg(not(target_arch = "x86_64"))]
const OLD: &[(i64, i64)] = &[];

const OPEN: &[i64] = &[
    // The shader compiler: waited for, and ended when it takes too long.
    libc::SYS_wait4, libc::SYS_waitid, libc::SYS_kill, libc::SYS_chdir, libc::SYS_setrlimit,
];

const DRAW: &[i64] = &[
    // The card is asked for everything this way.
    libc::SYS_ioctl,
    libc::SYS_memfd_create, libc::SYS_eventfd2, libc::SYS_mlock, libc::SYS_munlock, libc::SYS_msync,
    libc::SYS_sched_setaffinity, libc::SYS_sched_getparam, libc::SYS_sched_getscheduler, libc::SYS_getpriority,
    libc::SYS_setpriority, libc::SYS_epoll_create1, libc::SYS_epoll_ctl, libc::SYS_epoll_pwait,
    // The finished video gets its name only once it is whole.
    libc::SYS_renameat, libc::SYS_renameat2, libc::SYS_linkat, libc::SYS_fstatfs, libc::SYS_statfs,
    libc::SYS_copy_file_range, libc::SYS_sync_file_range,
];

/// Not `unshare`: anybody may make a place of their own with more rights in it,
/// and only the lists keep the renderer from that.
const REACH: &[i64] = &[
    libc::SYS_socket, libc::SYS_connect, libc::SYS_getsockopt, libc::SYS_kill, libc::SYS_mount, libc::SYS_umount2,
    libc::SYS_setns, libc::SYS_mknodat, libc::SYS_setresuid, libc::SYS_setresgid, libc::SYS_ptrace,
    libc::SYS_process_vm_readv, libc::SYS_pidfd_open, libc::SYS_chroot,
];

const NEW_PLACES: u32 = (libc::CLONE_NEWNS | libc::CLONE_NEWCGROUP | libc::CLONE_NEWUTS | libc::CLONE_NEWIPC
    | libc::CLONE_NEWUSER | libc::CLONE_NEWPID | libc::CLONE_NEWNET) as u32
    | 0x80; // CLONE_NEWTIME

#[cfg(target_arch = "x86_64")]
const PROCESSOR: u32 = 0xC000_003E;
#[cfg(target_arch = "aarch64")]
const PROCESSOR: u32 = 0xC000_00B7;

const REFUSED: u32 = libc::SECCOMP_RET_ERRNO | libc::EPERM as u32;
const UNKNOWN: u32 = libc::SECCOMP_RET_ERRNO | libc::ENOSYS as u32;

/// Reads a word of what is looked at: the call's number at 0, the processor
/// at 4, then six arguments of eight bytes.
fn load(at: u32) -> libc::sock_filter {
    step(BPF_LD | BPF_W | BPF_ABS, at, 0, 0)
}
fn step(code: u32, k: u32, yes: u8, no: u8) -> libc::sock_filter {
    libc::sock_filter { code: code as u16, jt: yes, jf: no, k }
}
fn answer(with: u32) -> libc::sock_filter {
    step(BPF_RET | BPF_K, with, 0, 0)
}
const IS: u32 = BPF_JMP | BPF_JEQ | BPF_K;
const HAS: u32 = BPF_JMP | BPF_JSET | BPF_K;

/// The list as the kernel's program: read from the top for every call.
fn program(calls: Calls) -> Vec<libc::sock_filter> {
    let (first, second) = (16, 24); // the low halves of its arguments
    let mut all = vec![
        load(4),
        step(IS, PROCESSOR, 1, 0),
        answer(libc::SECCOMP_RET_KILL_PROCESS),
        load(0),
    ];
    // Splitting off a thread, or a process where that is allowed, is never a
    // new place with rights of its own. `clone3` isn't listed: its flags are
    // behind a pointer, where nobody can look.
    // A process says how its end is told, so its flags are never 0.
    let must = if calls == Calls::Draw { libc::CLONE_THREAD as u32 } else { u32::MAX };
    all.extend([
        step(IS, libc::SYS_clone as u32, 0, 5),
        load(first),
        step(HAS, NEW_PLACES, 1, 0),
        step(HAS, must, 1, 0),
        answer(REFUSED),
        answer(libc::SECCOMP_RET_ALLOW),
    ]);
    // Calls that are allowed with one argument only.
    let mut only = vec![(libc::SYS_prctl, first, libc::PR_SET_NAME as u32)];
    if calls == Calls::Open {
        // To speak with the shader compiler without waiting for it.
        only.push((libc::SYS_socketpair, first, libc::AF_UNIX as u32));
        only.push((libc::SYS_ioctl, second, libc::FIONBIO as u32));
    }
    for (call, which, argument) in only {
        all.extend([
            step(IS, call as u32, 0, 4),
            load(which),
            step(IS, argument, 0, 1),
            answer(libc::SECCOMP_RET_ALLOW),
            answer(REFUSED),
        ]);
    }
    if calls == Calls::Draw {
        // A card's questions, but none of a socket's: those are about the
        // network, whichever kind it is, and have a letter of their own.
        all.extend([
            step(IS, libc::SYS_ioctl as u32, 0, 5),
            load(second),
            step(BPF_ALU | BPF_AND | BPF_K, 0xff00, 0, 0),
            step(IS, 0x8900, 1, 0),
            step(IS, 0x8b00, 0, 1),
            answer(REFUSED),
            // Taken below, by its number.
            load(0),
        ]);
    }
    let lists: &[&[i64]] = match calls {
        Calls::Open => &[ALL, OPEN],
        Calls::Draw => &[ALL, DRAW],
        Calls::Reach => &[ALL, DRAW, REACH],
    };
    let listed = || lists.iter().copied().flatten().copied();
    let older = OLD.iter().filter(|(new, _)| listed().any(|call| call == *new)).map(|&(_, old)| old);
    for call in listed().chain(older) {
        all.extend([step(IS, call as u32, 0, 1), answer(libc::SECCOMP_RET_ALLOW)]);
    }
    all.push(answer(UNKNOWN));
    all
}

/// From here on this process, and whatever it starts, makes only these calls.
pub fn only(calls: Calls) -> Result<()> {
    let mut program = program(calls);
    let program = libc::sock_fprog { len: program.len() as u16, filter: program.as_mut_ptr() };
    prctl(libc::PR_SET_NO_NEW_PRIVS, 1)?;
    // SAFETY: the kernel copies the program before it returns.
    ok(unsafe { libc::syscall(libc::SYS_seccomp, libc::SECCOMP_SET_MODE_FILTER, 0, &program) }).map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the kernel would do.
    fn run(program: &[libc::sock_filter], call: i64, processor: u32, [first, second]: [u64; 2]) -> u32 {
        let mut seen = [0u8; 64];
        seen[..4].copy_from_slice(&(call as u32).to_le_bytes());
        seen[4..8].copy_from_slice(&processor.to_le_bytes());
        seen[16..24].copy_from_slice(&first.to_le_bytes());
        seen[24..32].copy_from_slice(&second.to_le_bytes());
        let (mut at, mut a) = (0, 0u32);
        loop {
            let s = program[at];
            at += 1;
            let jump = |yes: bool| usize::from(if yes { s.jt } else { s.jf });
            match u32::from(s.code) {
                c if c == BPF_LD | BPF_W | BPF_ABS => {
                    let k = s.k as usize;
                    a = u32::from_le_bytes(seen[k..k + 4].try_into().unwrap());
                }
                c if c == BPF_ALU | BPF_AND | BPF_K => a &= s.k,
                IS => at += jump(a == s.k),
                HAS => at += jump(a & s.k != 0),
                c if c == BPF_RET | BPF_K => return s.k,
                c => panic!("{c}"),
            }
        }
    }

    /// The C library and the driver still use many of them.
    #[cfg(target_arch = "x86_64")]
    #[test]
    fn a_call_passes_by_its_older_name_too() {
        let passes = |calls, call| run(&program(calls), call, PROCESSOR, [0, 0]) == libc::SECCOMP_RET_ALLOW;
        for call in [
            libc::SYS_open, libc::SYS_creat, libc::SYS_stat, libc::SYS_lstat, libc::SYS_access, libc::SYS_readlink,
            libc::SYS_getdents, libc::SYS_dup2, libc::SYS_pipe, libc::SYS_poll, libc::SYS_select, libc::SYS_unlink,
            libc::SYS_rmdir, libc::SYS_mkdir, libc::SYS_symlink, libc::SYS_chmod, libc::SYS_getrlimit,
            libc::SYS_time, libc::SYS_arch_prctl,
        ] {
            assert!(passes(Calls::Open, call) && passes(Calls::Draw, call), "{call}");
        }
        for call in [
            libc::SYS_rename, libc::SYS_link, libc::SYS_epoll_create, libc::SYS_epoll_wait, libc::SYS_eventfd,
        ] {
            assert!(passes(Calls::Draw, call) && !passes(Calls::Open, call), "{call}");
        }
        for call in [libc::SYS_fork, libc::SYS_vfork] {
            assert!(passes(Calls::Open, call) && !passes(Calls::Draw, call), "{call}");
        }
        for call in [libc::SYS_mknod, libc::SYS_chown, libc::SYS_uselib, libc::SYS_iopl] {
            assert!(!passes(Calls::Open, call) && !passes(Calls::Draw, call), "{call}");
        }
    }

    #[test]
    fn only_what_is_listed_passes() {
        const YES: u32 = libc::SECCOMP_RET_ALLOW;
        let threads = (libc::CLONE_THREAD | libc::CLONE_VM) as u64;
        for calls in [Calls::Open, Calls::Draw] {
            let p = program(calls);
            let ask = |call, first| run(&p, call, PROCESSOR, [first, 0]);
            assert_eq!(ask(libc::SYS_read, 0), YES);
            assert_eq!(ask(libc::SYS_execve, 0), YES);
            assert_eq!(ask(libc::SYS_clone, threads), YES);
            assert_eq!(ask(libc::SYS_clone3, 0), UNKNOWN);
            for place in [libc::CLONE_NEWUSER, libc::CLONE_NEWNET, libc::CLONE_NEWNS, 0x80] {
                assert_eq!(ask(libc::SYS_clone, threads | place as u64), REFUSED);
            }
            for call in [
                libc::SYS_socket, libc::SYS_connect, libc::SYS_ptrace, libc::SYS_mount, libc::SYS_unshare,
                libc::SYS_setns, libc::SYS_bpf, libc::SYS_io_uring_setup, libc::SYS_keyctl, libc::SYS_userfaultfd,
                libc::SYS_perf_event_open, libc::SYS_pidfd_getfd, libc::SYS_process_vm_readv, libc::SYS_sendmsg,
                libc::SYS_recvmsg, libc::SYS_mknodat, libc::SYS_setresuid, libc::SYS_open_by_handle_at,
            ] {
                assert_eq!(ask(call, 0), UNKNOWN, "{call}");
            }
            assert_eq!(ask(libc::SYS_prctl, libc::PR_SET_NAME as u64), YES);
            assert_eq!(ask(libc::SYS_prctl, libc::PR_SET_SECCOMP as u64), REFUSED);
            assert_eq!(run(&p, libc::SYS_read, 0x4000_0003, [0, 0]), libc::SECCOMP_RET_KILL_PROCESS);
        }
        let (open, draw) = (program(Calls::Open), program(Calls::Draw));
        let ask = |p: &[_], call, first| run(p, call, PROCESSOR, [first, 0]);
        // The one that draws never starts a process, the one that opens never
        // speaks to a device.
        let split = libc::SIGCHLD as u64;
        assert_eq!(ask(&draw, libc::SYS_clone, split), REFUSED);
        assert_eq!(ask(&open, libc::SYS_clone, split), YES);
        assert_eq!(ask(&open, libc::SYS_ioctl, 0), REFUSED);
        assert_eq!(ask(&open, libc::SYS_socketpair, libc::AF_UNIX as u64), YES);
        assert_eq!(ask(&open, libc::SYS_socketpair, libc::AF_INET as u64), REFUSED);
        assert_eq!(ask(&draw, libc::SYS_socketpair, libc::AF_UNIX as u64), UNKNOWN);
        // Nor does either ask a socket about its network.
        let control = |p: &[_], what| run(p, libc::SYS_ioctl, PROCESSOR, [3, what]);
        for what in [libc::SIOCGIFCONF as u64, libc::SIOCGIFHWADDR as u64, 0x89f0, 0x8b01, 0xffff_ffff_8008_8912] {
            assert_eq!((control(&draw, what), control(&open, what)), (REFUSED, REFUSED), "{what:x}");
        }
        for card in [0xc020_462a, 0x3000_0001, 0x4b, 0xc010_6d00, 0xc010_6400] {
            assert_eq!((control(&draw, card), control(&open, card)), (YES, REFUSED), "{card:x}");
        }
        assert_eq!(control(&open, libc::FIONBIO as u64), YES);
    }
}
