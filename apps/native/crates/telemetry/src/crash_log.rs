//! Linux: a crash in machine code (ours, the graphics driver's, any C
//! library's) leaves `<profile>/crashes/crash-<time>-<pid>.log`, as a
//! panic leaves `last-panic.log`. `tools/linux/trace.py` names its addresses.
//! It never leaves this computer, and holds file names without their folders.
//! What a report of it may say is in `live::crash`.
//!
//! The handler runs wherever the crash was, perhaps with the allocator or the
//! loader locked. So it makes system calls only, on a stack of its own, and
//! what it needs was made in [`install`]. Then the signal goes to whoever had
//! it before, and in the end to the system, which makes its own report.
use libc::{c_int, c_void};
use std::{
    cell::UnsafeCell,
    os::{fd::IntoRawFd, unix::fs::OpenOptionsExt},
    path::Path,
    sync::{
        OnceLock,
        atomic::{AtomicBool, Ordering},
    },
};

const SIGNALS: [(c_int, &str); 5] = [
    (libc::SIGSEGV, "SIGSEGV"),
    (libc::SIGBUS, "SIGBUS"),
    (libc::SIGILL, "SIGILL"),
    (libc::SIGFPE, "SIGFPE"),
    (libc::SIGABRT, "SIGABRT"),
];
/// Logs that stay, the next one included.
const KEPT: usize = 5;
const MAX_FRAMES: usize = 128;

struct Ready {
    folder: c_int,
    /// Closed for the log and for reading the libraries: a crash may come from
    /// having no descriptor left.
    spare: [c_int; 2],
    build: String,
    /// When this process started and which build it is, as a line.
    process: String,
    program: Vec<u8>,
    start: u64,
    before: [libc::sigaction; SIGNALS.len()],
}
// SAFETY: written once, before the handler is there; then only read.
unsafe impl Sync for Ready {}
unsafe impl Send for Ready {}
static READY: OnceLock<Ready> = OnceLock::new();

#[repr(C, align(16))]
struct Stack(UnsafeCell<[u8; 64 * 1024]>);
// SAFETY: only the first thread that crashes uses it.
unsafe impl Sync for Stack {}
static STACK: Stack = Stack(UnsafeCell::new([0; 64 * 1024]));

/// Call once, before the JavaScript engine and the graphics driver start: a
/// handler they add then asks ours only for what isn't theirs.
pub fn install(folder: &Path, version: &str, build: &str) {
    // The profile itself is never made here.
    let _ = std::fs::create_dir(folder);
    let mut old: Vec<_> = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            name.starts_with("crash-") && name.ends_with(".log")
        })
        .collect();
    old.sort();
    for path in old.iter().rev().skip(KEPT - 1) {
        let _ = std::fs::remove_file(path);
    }
    let directory = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY)
        .open(folder);
    let spare = || std::fs::File::open("/dev/null");
    let (Ok(directory), Ok(one), Ok(two)) = (directory, spare(), spare()) else {
        return;
    };
    let program = std::env::current_exe().unwrap_or_default();
    let image = crate::process::program();
    let id = image.iter().flat_map(|p| &p.build_id).map(|b| format!("{b:02x}")).collect::<String>();
    let started = crate::process::started().unwrap_or(0.);
    // SAFETY: plain calls with memory of their own. Asking the unwinder once
    // lets it set itself up now rather than in the crash.
    unsafe {
        let mut before: [libc::sigaction; SIGNALS.len()] = std::mem::zeroed();
        for (before, (signal, _)) in before.iter_mut().zip(SIGNALS) {
            libc::sigaction(signal, std::ptr::null(), before);
        }
        let ready = Ready {
            folder: directory.into_raw_fd(),
            spare: [one.into_raw_fd(), two.into_raw_fd()],
            build: format!(" version={version} build={build} pid="),
            program: program.file_name().unwrap_or_default().as_encoded_bytes().to_vec(),
            process: format!("\nprogram: started={started:.2} id={id}"),
            start: image.map_or(0, |p| p.start),
            before,
        };
        if READY.set(ready).is_err() {
            return;
        }
        extern "C" fn nothing(_: *mut c_void, _: *mut c_void) -> c_int {
            0
        }
        _Unwind_Backtrace(nothing, std::ptr::null_mut());
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = crashed as *const () as usize;
        action.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK;
        libc::sigemptyset(&mut action.sa_mask);
        for (signal, _) in SIGNALS {
            libc::sigaddset(&mut action.sa_mask, signal);
        }
        for (signal, _) in SIGNALS {
            libc::sigaction(signal, &action, std::ptr::null_mut());
        }
    }
}

unsafe extern "C" {
    pub(crate) fn _Unwind_Backtrace(
        each: extern "C" fn(*mut c_void, *mut c_void) -> c_int,
        argument: *mut c_void,
    ) -> c_int;
    pub(crate) fn _Unwind_GetIP(frame: *mut c_void) -> usize;
    fn pm_crash_on_stack(crash: *mut c_void, top: *mut u8, run: extern "C" fn(*mut c_void));
}
// Runs `run` on another stack. Its frame is found through rbp, which stays on
// the old one, so the unwinder walks across.
std::arch::global_asm!(
    ".pushsection .text.pm_crash_on_stack,\"ax\",@progbits",
    ".globl pm_crash_on_stack",
    ".hidden pm_crash_on_stack",
    ".type pm_crash_on_stack,@function",
    "pm_crash_on_stack:",
    ".cfi_startproc",
    "push rbp",
    ".cfi_def_cfa_offset 16",
    ".cfi_offset rbp, -16",
    "mov rbp, rsp",
    ".cfi_def_cfa_register rbp",
    "mov rsp, rsi",
    "call rdx",
    "mov rsp, rbp",
    "pop rbp",
    ".cfi_def_cfa rsp, 8",
    "ret",
    ".cfi_endproc",
    ".size pm_crash_on_stack, .-pm_crash_on_stack",
    ".popsection",
);

struct Crash {
    signal: c_int,
    code: c_int,
    address: u64,
    /// Where it was, and its stack.
    at: u64,
    stack: u64,
    out: Out,
    frames: usize,
}

extern "C" fn crashed(signal: c_int, info: *mut libc::siginfo_t, context: *mut c_void) {
    static FIRST: AtomicBool = AtomicBool::new(true);
    static WRITTEN: AtomicBool = AtomicBool::new(false);
    let Some(ready) = READY.get() else { return };
    // SAFETY: the kernel gives both pointers; the rest are system calls.
    unsafe {
        let code = (*info).si_code;
        if FIRST.swap(false, Ordering::AcqRel) {
            let registers = &(*context.cast::<libc::ucontext_t>()).uc_mcontext.gregs;
            let mut crash = Crash {
                signal,
                code,
                address: (*info).si_addr() as u64,
                at: registers[libc::REG_RIP as usize] as u64,
                stack: registers[libc::REG_RSP as usize] as u64,
                out: Out::new(-1),
                frames: 0,
            };
            let top = STACK.0.get().cast::<u8>().add(size_of::<Stack>());
            pm_crash_on_stack((&raw mut crash).cast(), top, write);
            WRITTEN.store(true, Ordering::Release);
        } else {
            // Another thread is writing, and this one's end would be its end.
            let moment = libc::timespec { tv_sec: 0, tv_nsec: 10_000_000 };
            for _ in 0..300 {
                if WRITTEN.load(Ordering::Acquire) {
                    break;
                }
                libc::nanosleep(&moment, std::ptr::null_mut());
            }
        }
        // All of them: who had this one may end the program with another.
        for (before, (each, _)) in ready.before.iter().zip(SIGNALS) {
            libc::sigaction(each, before, std::ptr::null_mut());
        }
        // A fault happens again when this returns. A signal that was sent
        // doesn't, and is sent again, to the system: it is nobody's fault to
        // handle. It waits until this returns.
        if code <= 0 {
            libc::signal(signal, libc::SIG_DFL);
            libc::syscall(libc::SYS_tgkill, libc::getpid(), libc::gettid(), signal);
        }
    }
}

extern "C" fn write(crash: *mut c_void) {
    // SAFETY: `crashed` waits for this with the value in place.
    let crash = unsafe { &mut *crash.cast::<Crash>() };
    let Some(ready) = READY.get() else { return };
    // SAFETY: system calls with memory of this frame.
    let (now, pid, thread) = unsafe {
        let mut now: libc::timespec = std::mem::zeroed();
        libc::clock_gettime(libc::CLOCK_REALTIME, &mut now);
        let mut thread = [0u8; 16];
        libc::prctl(libc::PR_GET_NAME, thread.as_mut_ptr());
        (now, libc::getpid() as u64, thread)
    };
    let mut name = Out::new(-1);
    name.text("crash-").decimal(now.tv_sec as u64).text("-").decimal(pid).text(".log\0");
    // SAFETY: the name ends with a zero.
    let file = unsafe {
        for file in ready.spare {
            libc::close(file);
        }
        libc::openat(
            ready.folder,
            name.bytes.as_ptr().cast(),
            libc::O_CREAT | libc::O_EXCL | libc::O_WRONLY | libc::O_CLOEXEC,
            0o600,
        )
    };
    if file < 0 {
        return;
    }
    crash.out.file = file;
    let signal = SIGNALS.iter().find(|(s, _)| *s == crash.signal).map_or("", |(_, n)| n);
    let out = &mut crash.out;
    out.text("=== crash ts_ms=")
        .decimal(now.tv_sec as u64 * 1000 + now.tv_nsec as u64 / 1_000_000)
        .text(&ready.build)
        .decimal(pid)
        .text(" thread=\"");
    for byte in thread.iter().take_while(|b| **b != 0) {
        out.byte(if byte.is_ascii_graphic() { *byte } else { b' ' });
    }
    out.text("\" ===\nsignal: ").text(signal).text(" code ");
    if crash.code < 0 {
        out.text("-");
    }
    out.decimal(u64::from(crash.code.unsigned_abs()));
    if crash.code > 0 {
        out.text(" address ").hex(crash.address);
    }
    out.text(&ready.process).text("\nlibraries:\n");
    libraries(out, &ready.program);
    out.text("backtrace:\nprogram at ").hex(ready.start).text("\ncrashed at ").hex(crash.at).text("\n");
    // What is known so far, should the unwinder crash too.
    out.flush();
    // SAFETY: `each` gets the same crash, which nothing else uses meanwhile.
    unsafe { _Unwind_Backtrace(each, (crash as *mut Crash).cast()) };
    if crash.frames == 0 {
        crash.frame(crash.at);
    }
    // No way back from a call to an address without code: what called it is on
    // top of the stack.
    if crash.frames == 1 && crash.at < 0x1000 && crash.stack.is_multiple_of(8) {
        // SAFETY: the call that led here wrote it.
        crash.frame(unsafe { (crash.stack as *const u64).read_volatile() });
    }
}
/// The unwinder begins with the handler's own frames: those before the crash
/// are left out.
extern "C" fn each(frame: *mut c_void, crash: *mut c_void) -> c_int {
    // SAFETY: `write` passes its crash, the unwinder its frame.
    let (crash, address) = unsafe { (&mut *crash.cast::<Crash>(), _Unwind_GetIP(frame) as u64) };
    if address == crash.at || crash.frames > 0 && address != 0 {
        crash.frame(address);
    }
    c_int::from(crash.frames == MAX_FRAMES)
}
impl Crash {
    fn frame(&mut self, address: u64) {
        let frame = self.frames as u64;
        self.out.text("  ").decimal(frame).text(": ").hex(address).text("\n").flush();
        self.frames += 1;
    }
}

/// The program and every loaded library: where it begins and ends, and its
/// name without the folder. Other mapped files may be the person's.
fn libraries(out: &mut Out, program: &[u8]) {
    // SAFETY: a system call with a constant path.
    let maps = unsafe { libc::open(c"/proc/self/maps".as_ptr(), libc::O_RDONLY | libc::O_CLOEXEC) };
    if maps < 0 {
        return;
    }
    // start-end, rights, offset, device, inode, path:
    // `7f00-7f10 r-xp 00001000 103:02 1234      /usr/lib/libc.so.6`
    const PATH: usize = 6;
    let (mut column, mut space, mut numbers, mut named) = (0usize, false, [0u64; 3], false);
    let (mut name, mut library) = (Name::default(), Name::default());
    let (mut from, mut to) = (0, 0);
    let mut buffer = [0u8; 4096];
    loop {
        // SAFETY: reads into the buffer, at most its size.
        let read = unsafe { libc::read(maps, buffer.as_mut_ptr().cast(), buffer.len()) };
        if read <= 0 {
            break;
        }
        for &byte in &buffer[..read as usize] {
            match byte {
                b'\n' => {
                    let [start, end, offset] = numbers;
                    let code = name.get().ends_with(b".so")
                        || name.get().windows(4).any(|w| w == b".so.")
                        || name.get() == program;
                    if named && code && offset > 0 && name.get() == library.get() && start >= to {
                        to = end;
                    } else if named && code && offset == 0 {
                        library.line(out, from, to);
                        (library, from, to) = (name, start, end);
                    }
                    (column, space, numbers, named) = (0, false, [0; 3], false);
                    name = Name::default();
                    continue;
                }
                b'/' if column == PATH => {
                    named = true;
                    name = Name::default();
                }
                _ if column == PATH => name.push(byte),
                b' ' if !space => column += 1,
                b'-' if column == 0 => column = 1,
                _ => {
                    let number = [Some(0), Some(1), None, Some(2), None, None][column];
                    if let (Some(number), Some(digit)) = (number, (byte as char).to_digit(16)) {
                        numbers[number] = numbers[number] << 4 | u64::from(digit);
                    }
                }
            }
            space = byte == b' ';
        }
    }
    library.line(out, from, to);
    // SAFETY: opened above.
    unsafe { libc::close(maps) };
}
#[derive(Clone, Copy)]
struct Name([u8; 96], usize);
impl Default for Name {
    fn default() -> Self {
        Self([0; 96], 0)
    }
}
impl Name {
    fn get(&self) -> &[u8] {
        &self.0[..self.1]
    }
    fn push(&mut self, byte: u8) {
        if let Some(place) = self.0.get_mut(self.1) {
            *place = byte;
            self.1 += 1;
        }
    }
    fn line(&self, out: &mut Out, from: u64, to: u64) {
        if self.1 > 0 {
            out.hex(from).text("-").hex(to).text(" ");
            self.get().iter().for_each(|b| out.byte(*b));
            out.text("\n");
        }
    }
}

/// Text for a file without the allocator. Without a file it only keeps it.
struct Out {
    file: c_int,
    bytes: [u8; 512],
    length: usize,
}
impl Out {
    fn new(file: c_int) -> Self {
        Self { file, bytes: [0; 512], length: 0 }
    }
    fn byte(&mut self, byte: u8) {
        if self.length == self.bytes.len() {
            self.flush();
        }
        self.bytes[self.length] = byte;
        self.length += 1;
    }
    fn text(&mut self, text: &str) -> &mut Self {
        text.bytes().for_each(|b| self.byte(b));
        self
    }
    fn number(&mut self, mut number: u64, base: u64) -> &mut Self {
        let mut digits = [0u8; 20];
        let mut first = digits.len();
        loop {
            first -= 1;
            digits[first] = b"0123456789abcdef"[(number % base) as usize];
            number /= base;
            if number == 0 {
                break;
            }
        }
        digits[first..].iter().for_each(|b| self.byte(*b));
        self
    }
    fn decimal(&mut self, number: u64) -> &mut Self {
        self.number(number, 10)
    }
    fn hex(&mut self, number: u64) -> &mut Self {
        self.text("0x").number(number, 16)
    }
    fn flush(&mut self) {
        let mut left = &self.bytes[..self.length];
        while !left.is_empty() {
            // SAFETY: writes from the buffer, at most what is left of it.
            let written = unsafe { libc::write(self.file, left.as_ptr().cast(), left.len()) };
            if written <= 0 {
                break;
            }
            left = &left[written as usize..];
        }
        self.length = 0;
    }
}
