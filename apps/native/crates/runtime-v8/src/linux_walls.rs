//! The walls on Linux. None needs more rights than the person has, and each of
//! these must stand, or the extension doesn't run:
//!
//! - **Files:** Landlock, with nothing allowed at all. From kernel 6.7 on it
//!   refuses TCP as well, from 6.12 on signals and abstract sockets that lead
//!   out.
//! - **Calls:** a list of the system calls V8 needs once it runs, and of the
//!   arguments they may have. None of them names a file, makes a socket, a
//!   process or a descriptor, or reaches another process. Once the helper's
//!   threads run, there are no more threads either.
//! - **Descriptors:** its pipe and its standard error. Every other is closed.
//! - **Limits:** on memory. No process is dumped, and when the machine has no
//!   memory left the kernel takes the helper first.
//! - **Its end:** the kernel ends it with the app.
//!
//! A network of its own is there where the system lets a program make one. It
//! isn't needed: no socket can be made in it.
use super::*;
use libc::{
    BPF_ABS, BPF_ALU, BPF_AND, BPF_JEQ, BPF_JMP, BPF_JSET, BPF_K, BPF_LD, BPF_RET, BPF_W, c_int,
    c_ulong,
};
use std::io::Error as IoError;

const NO_LANDLOCK: Error = Error::Invalid(
    "Store extensions can’t run here: keeping them away from your files needs Linux 5.13 or newer with Landlock turned on",
);
const NO_SECCOMP: Error = Error::Invalid(
    "Store extensions can’t run here: this system doesn’t let Powermove limit what they may ask of it (seccomp)",
);

/// Everything a helper may map to write: its heap, the largest answer it may
/// get while it is read, and the stacks.
const MEMORY: u64 = 2 * 1024 * 1024 * 1024;
/// All it may map, which bounds what the kernel keeps about it. V8 sets aside
/// some 50 GB that it never fills.
const ADDRESSES: u64 = 64 * 1024 * 1024 * 1024;

pub fn require_walls() -> Result<()> {
    if landlock_version() < 1 {
        return Err(NO_LANDLOCK);
    }
    let kills = libc::SECCOMP_RET_KILL_PROCESS;
    // SAFETY: the kernel reads one number.
    if unsafe { libc::syscall(libc::SYS_seccomp, libc::SECCOMP_GET_ACTION_AVAIL, 0, &kills) } != 0 {
        return Err(NO_SECCOMP);
    }
    Ok(())
}

/// A wall that could not be put up, with the kernel's reason.
fn missing(wall: &str) -> Error {
    Error::Host(format!(
        "Store extensions can’t run here: {wall} failed ({})",
        IoError::last_os_error()
    ))
}
fn ok(result: impl Into<i64>, wall: &str) -> Result<i64> {
    match result.into() {
        -1 => Err(missing(wall)),
        n => Ok(n),
    }
}

impl StoreSandbox for PlatformStoreSandbox {
    /// What a thread can only put up for itself and those it starts, so before
    /// V8 starts its own.
    fn prepare(&self) -> Result<()> {
        std::fs::write("/proc/self/oom_score_adj", "1000")
            .map_err(|_| missing("limiting their memory"))?;
        // SAFETY: numbers, and structures that outlive their call.
        unsafe {
            for (resource, most) in [
                (libc::RLIMIT_DATA, MEMORY),
                (libc::RLIMIT_AS, ADDRESSES),
                (libc::RLIMIT_CORE, 0),
            ] {
                let most = libc::rlimit {
                    rlim_cur: most,
                    rlim_max: most,
                };
                ok(libc::setrlimit(resource, &most), "limiting their memory")?;
            }
            own_network();
            ok(
                libc::syscall(libc::SYS_close_range, 3, c_int::MAX, 0),
                "closing what they were left",
            )?;
            // Another helper could otherwise look into this one.
            ok(prctl(libc::PR_SET_DUMPABLE, 0), "hiding their memory")?;
            // After the two above, which make the kernel forget it. An app that
            // ended before this never sent any of the extension's code.
            ok(
                prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL as c_ulong),
                "ending them with Powermove",
            )?;
            ok(
                prctl(libc::PR_SET_NO_NEW_PRIVS, 1),
                "keeping them from more rights",
            )?;
        }
        no_files()?;
        // V8 would read /dev/urandom, and guess from the clock without it.
        v8::V8::set_entropy_source(|bytes: &mut [u8]| {
            bytes.chunks_mut(256).all(|part| {
                // SAFETY: writes only to `part`. Up to 256 bytes come whole.
                unsafe {
                    libc::getrandom(part.as_mut_ptr().cast(), part.len(), 0) == part.len() as isize
                }
            })
        });
        Ok(())
    }
    fn confine(&self) -> Result<Value> {
        only(&calls(std::process::id()))?;
        // Asked once, since some systems take a list and don't keep to it.
        // SAFETY: a string that ends with a NUL.
        let opened = unsafe { libc::open(c"/".as_ptr(), libc::O_RDONLY) };
        if opened != -1 || IoError::last_os_error().raw_os_error() != Some(libc::EPERM) {
            return Err(NO_SECCOMP);
        }
        Ok(json!({"platform":"linux", "walls":true}))
    }
    fn settle(&self) -> Result<()> {
        only(&[
            load(0),
            step(IS, libc::SYS_clone as u32, 1, 0),
            step(IS, libc::SYS_seccomp as u32, 0, 1),
            answer(REFUSED),
            answer(libc::SECCOMP_RET_ALLOW),
        ])
    }
}

unsafe fn prctl(what: c_int, value: c_ulong) -> c_int {
    const NONE: c_ulong = 0;
    // SAFETY: only options that take numbers are asked for.
    unsafe { libc::prctl(what, value, NONE, NONE, NONE) }
}

/// A network and shared memory of its own, where that is allowed: Ubuntu, and
/// most containers, keep some or all of it from a program. The rights that come
/// with it are given up at once.
fn own_network() {
    #[repr(C)]
    struct Header {
        version: u32,
        pid: c_int,
    }
    let header = Header {
        version: 0x2008_0522,
        pid: 0,
    };
    // SAFETY: numbers, and the two structures `capset` reads.
    unsafe {
        if libc::unshare(libc::CLONE_NEWUSER | libc::CLONE_NEWNET | libc::CLONE_NEWIPC) == 0 {
            libc::syscall(libc::SYS_capset, &header, &[0u32; 6]);
        }
    }
}

fn landlock_version() -> i64 {
    const VERSION: u32 = 1;
    // SAFETY: with this flag the kernel only answers with a number.
    unsafe {
        libc::syscall(
            libc::SYS_landlock_create_ruleset,
            std::ptr::null::<u8>(),
            0,
            VERSION,
        )
    }
}

/// From here on this thread, and those it starts, open nothing by name.
fn no_files() -> Result<()> {
    /// `landlock_ruleset_attr`.
    #[repr(C)]
    struct Handled {
        files: u64,
        network: u64,
        scopes: u64,
    }
    let version = landlock_version();
    let since = |first: i64, rights: u64| if version >= first { rights } else { 0 };
    // What is handled and has no rule is refused. An older kernel knows less.
    let handled = Handled {
        files: since(1, 0x1fff) | since(2, 1 << 13) | since(3, 1 << 14) | since(5, 1 << 15),
        network: since(4, 0b11),
        scopes: since(6, 0b11),
    };
    // SAFETY: a structure the kernel copies, and a descriptor that is ours.
    let confined = unsafe {
        let size = size_of::<Handled>();
        let rules = libc::syscall(libc::SYS_landlock_create_ruleset, &handled, size, 0);
        let confined =
            rules != -1 && libc::syscall(libc::SYS_landlock_restrict_self, rules, 0) == 0;
        libc::close(rules as c_int);
        confined
    };
    let refused = std::fs::read_dir("/").is_err_and(|e| e.raw_os_error() == Some(libc::EACCES));
    if confined && refused {
        Ok(())
    } else {
        Err(NO_LANDLOCK)
    }
}

/// Every thread of this process makes only the calls `program` lets through.
fn only(program: &[libc::sock_filter]) -> Result<()> {
    let program = libc::sock_fprog {
        len: program.len() as u16,
        filter: program.as_ptr().cast_mut(),
    };
    let (set, all) = (
        libc::SECCOMP_SET_MODE_FILTER,
        libc::SECCOMP_FILTER_FLAG_TSYNC,
    );
    // SAFETY: the kernel copies the program before it returns. It answers with
    // a thread's number when that one can't follow.
    match unsafe { libc::syscall(libc::SYS_seccomp, set, all, &program) } {
        0 => Ok(()),
        _ => Err(NO_SECCOMP),
    }
}

/// Needed whenever V8 runs, whatever the arguments.
#[rustfmt::skip]
const ALWAYS: [i64; 22] = [
    libc::SYS_madvise, libc::SYS_munmap, libc::SYS_mprotect, libc::SYS_pkey_mprotect,
    libc::SYS_mremap, libc::SYS_brk, libc::SYS_getpid, libc::SYS_gettid, libc::SYS_getrandom, libc::SYS_sched_yield,
    libc::SYS_rt_sigprocmask, libc::SYS_rt_sigaction, libc::SYS_rt_sigreturn, libc::SYS_sigaltstack,
    libc::SYS_set_robust_list, libc::SYS_rseq, libc::SYS_sysinfo, libc::SYS_gettimeofday, libc::SYS_time,
    libc::SYS_restart_syscall, libc::SYS_exit, libc::SYS_exit_group,
];
/// Answered here, without the kernel. The first two as if it didn't know them,
/// for which the C library has another way: what `clone3` may do is behind a
/// pointer, where nobody can look, and the others tell of any process. Those
/// say of each that it is an ordinary one, as the helper's threads are.
#[rustfmt::skip]
const ANSWERED: [(i64, i32); 4] = [
    (libc::SYS_clone3, libc::ENOSYS), (libc::SYS_sched_getaffinity, libc::ENOSYS),
    (libc::SYS_sched_getscheduler, 0), (libc::SYS_sched_getparam, 0),
];
/// How the C library starts a thread. A process, or a place with rights of its
/// own, has other flags.
const THREAD: i32 = libc::CLONE_VM
    | libc::CLONE_FS
    | libc::CLONE_FILES
    | libc::CLONE_SIGHAND
    | libc::CLONE_THREAD
    | libc::CLONE_SYSVSEM
    | libc::CLONE_SETTLS
    | libc::CLONE_PARENT_SETTID
    | libc::CLONE_CHILD_CLEARTID;
/// What one thread may ask of another's waiting. Left out is a lock whose
/// holder takes over the rank of who waits for it (`FUTEX_LOCK_PI` and those
/// around it): nothing here uses one, and it is the kernel's hardest part.
const WAITING: [i32; 7] = [
    libc::FUTEX_WAIT,
    libc::FUTEX_WAKE,
    libc::FUTEX_REQUEUE,
    libc::FUTEX_CMP_REQUEUE,
    libc::FUTEX_WAKE_OP,
    libc::FUTEX_WAIT_BITSET,
    libc::FUTEX_WAKE_BITSET,
];
/// Memory that the limit doesn't count.
const UNCOUNTED: i32 = libc::MAP_SHARED | libc::MAP_GROWSDOWN | libc::MAP_HUGETLB;

const PROCESSOR: u32 = 0xC000_003E;
const REFUSED: u32 = libc::SECCOMP_RET_ERRNO | libc::EPERM as u32;
const IS: u32 = BPF_JMP | BPF_JEQ | BPF_K;
const HAS: u32 = BPF_JMP | BPF_JSET | BPF_K;

fn step(code: u32, k: u32, yes: u8, no: u8) -> libc::sock_filter {
    libc::sock_filter {
        code: code as u16,
        jt: yes,
        jf: no,
        k,
    }
}
/// A word of what is looked at: the call's number at 0, the processor at 4,
/// then six arguments of eight bytes.
fn load(at: u32) -> libc::sock_filter {
    step(BPF_LD | BPF_W | BPF_ABS, at, 0, 0)
}
fn answer(with: u32) -> libc::sock_filter {
    step(BPF_RET | BPF_K, with, 0, 0)
}

/// The list as the kernel's program, for the process `own`: read from the top
/// for every call, and refused at the end.
fn calls(own: u32) -> Vec<libc::sock_filter> {
    let allow = || answer(libc::SECCOMP_RET_ALLOW);
    let is = |value: u32| vec![step(IS, value, 0, 1), allow()];
    // The time, but of another process or a descriptor: those are negative, and
    // so are this process's threads, which alone have the bit 4.
    let clock = || vec![step(HAS, 1 << 31, 0, 1), step(HAS, 4, 0, 1), allow()];
    // The operation, without the two bits any of them may have.
    let waiting = || {
        let bits = (libc::FUTEX_PRIVATE_FLAG | libc::FUTEX_CLOCK_REALTIME) as u32;
        let mut passes = vec![step(BPF_ALU | BPF_AND | BPF_K, !bits, 0, 0)];
        passes.extend(
            WAITING
                .into_iter()
                .flat_map(|operation| is(operation as u32)),
        );
        passes
    };
    let mut all = vec![
        load(4),
        step(IS, PROCESSOR, 1, 0),
        answer(libc::SECCOMP_RET_KILL_PROCESS),
        load(0),
    ];
    for call in ALWAYS {
        all.extend([step(IS, call as u32, 0, 1), allow()]);
    }
    for (call, error) in ANSWERED {
        all.extend([
            step(IS, call as u32, 0, 1),
            answer(libc::SECCOMP_RET_ERRNO | error as u32),
        ]);
    }
    for (call, argument, passes) in [
        (
            libc::SYS_mmap,
            3,
            vec![step(HAS, UNCOUNTED as u32, 1, 0), allow()],
        ),
        (libc::SYS_futex, 1, waiting()),
        (libc::SYS_clock_gettime, 0, clock()),
        (libc::SYS_clock_nanosleep, 0, clock()),
        (libc::SYS_read, 0, is(0)),
        (libc::SYS_write, 0, [is(1), is(2)].concat()),
        (libc::SYS_clone, 0, is(THREAD as u32)),
        (libc::SYS_prctl, 0, is(libc::PR_SET_NAME as u32)),
        // For `settle`. A list can only be made shorter.
        (
            libc::SYS_seccomp,
            1,
            is(libc::SECCOMP_FILTER_FLAG_TSYNC as u32),
        ),
        // How a process ends itself when something is badly wrong.
        (libc::SYS_tgkill, 0, is(own)),
    ] {
        all.push(step(IS, call as u32, 0, passes.len() as u8 + 2));
        all.push(load(16 + 8 * argument));
        all.extend(passes);
        all.push(answer(REFUSED));
    }
    all.push(answer(REFUSED));
    all
}
