//! One stack of the main thread, which walks it itself in a signal's handler:
//! Linux gives no other thread a look at it. Asked only of a main thread that
//! has not answered for seconds.
use super::DEPTH;
use crate::crash_log::{_Unwind_Backtrace, _Unwind_GetIP};
use libc::{c_int, c_void};
use std::{
    sync::{
        Mutex,
        atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering},
    },
    time::Duration,
};

/// Nobody gets this one unasked, and by default it does nothing.
const SIGNAL: c_int = libc::SIGURG;
/// How long the walk may take.
const WAIT: Duration = Duration::from_millis(200);

/// The number of the sample asked for, and of the last one that is whole.
static ASKED: AtomicU32 = AtomicU32::new(0);
static WHOLE: AtomicU32 = AtomicU32::new(0);
static LENGTH: AtomicUsize = AtomicUsize::new(0);
static FRAMES: [AtomicU64; DEPTH] = [const { AtomicU64::new(0) }; DEPTH];

/// Returns the calling thread's id.
pub(super) fn install() -> u32 {
    extern "C" fn nothing(_: *mut c_void, _: *mut c_void) -> c_int {
        0
    }
    // SAFETY: plain calls with memory of their own. Asking the unwinder once
    // lets it set itself up now rather than in the handler.
    unsafe {
        _Unwind_Backtrace(nothing, std::ptr::null_mut());
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = walk as *const () as usize;
        action.sa_flags = libc::SA_SIGINFO | libc::SA_RESTART;
        libc::sigemptyset(&mut action.sa_mask);
        libc::sigaction(SIGNAL, &action, std::ptr::null_mut());
        libc::gettid() as u32
    }
}

/// The unwinder begins with the handler's own frames: those before the place
/// the signal came at are left out.
struct Walk {
    at: u64,
    length: usize,
}
impl Walk {
    fn frame(&mut self, address: u64) {
        FRAMES[self.length].store(address, Ordering::Relaxed);
        self.length += 1;
    }
}
extern "C" fn each(frame: *mut c_void, walk: *mut c_void) -> c_int {
    // SAFETY: `walk` passes its own value, the unwinder its frame.
    let (walk, address) = unsafe { (&mut *walk.cast::<Walk>(), _Unwind_GetIP(frame) as u64) };
    if address == walk.at || walk.length > 0 && address != 0 {
        walk.frame(address);
    }
    c_int::from(walk.length == DEPTH)
}

extern "C" fn walk(_: c_int, _: *mut libc::siginfo_t, context: *mut c_void) {
    let asked = ASKED.load(Ordering::Acquire);
    if asked == WHOLE.load(Ordering::Relaxed) {
        return;
    }
    // SAFETY: the kernel gives the context; the value outlives the walk; what
    // was interrupted finds its `errno` as it left it.
    unsafe {
        let error = *libc::__errno_location();
        let registers = &(*context.cast::<libc::ucontext_t>()).uc_mcontext.gregs;
        let mut walk = Walk { at: registers[libc::REG_RIP as usize] as u64, length: 0 };
        _Unwind_Backtrace(each, (&raw mut walk).cast());
        if walk.length == 0 {
            walk.frame(walk.at);
        }
        LENGTH.store(walk.length, Ordering::Relaxed);
        *libc::__errno_location() = error;
    }
    WHOLE.store(asked, Ordering::Release);
}

pub(super) fn sample(thread: u32, out: &mut [u64; DEPTH]) -> usize {
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let asked = ASKED.fetch_add(1, Ordering::Release) + 1;
    // SAFETY: sends a signal to a thread of this process, which handles it.
    if unsafe { libc::syscall(libc::SYS_tgkill, libc::getpid(), thread, SIGNAL) } != 0 {
        return 0;
    }
    let began = std::time::Instant::now();
    while WHOLE.load(Ordering::Acquire) != asked {
        if began.elapsed() > WAIT {
            return 0;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    let length = LENGTH.load(Ordering::Relaxed);
    for (out, frame) in out.iter_mut().zip(&FRAMES[..length]) {
        *out = frame.load(Ordering::Relaxed);
    }
    length
}
