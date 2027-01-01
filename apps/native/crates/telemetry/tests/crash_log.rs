//! Each crash happens in a process of its own: this test program again.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]
use std::{
    ffi::c_void,
    os::unix::process::ExitStatusExt,
    process::{Command, Output},
    sync::atomic::{AtomicU32, Ordering},
};

#[inline(never)]
fn write_to(address: usize) {
    unsafe { std::ptr::with_exposed_provenance_mut::<u64>(address).write_volatile(1) };
    std::hint::black_box(address);
}
#[inline(never)]
fn deeper(n: u64) -> u64 {
    let room = std::hint::black_box([n; 64]);
    if n == u64::MAX { 0 } else { deeper(n + 1) + room[3] }
}
static ASKED: AtomicU32 = AtomicU32::new(0);
/// As the JavaScript engine's: it takes one fault for its own (and moves past
/// it), and gives the next one back to the handler before it.
extern "C" fn engines(signal: i32, _: *mut libc::siginfo_t, context: *mut c_void) {
    if ASKED.fetch_add(1, Ordering::Relaxed) == 0 {
        unsafe {
            let context = &mut *context.cast::<libc::ucontext_t>();
            context.uc_mcontext.gregs[libc::REG_RIP as usize] += 2; // ud2
        }
        return;
    }
    unsafe { libc::sigaction(signal, *BEFORE.0.get(), std::ptr::null_mut()) };
}
struct Before(std::cell::UnsafeCell<*const libc::sigaction>);
unsafe impl Sync for Before {}
static BEFORE: Before = Before(std::cell::UnsafeCell::new(std::ptr::null()));

/// Runs only as the child of the tests below.
#[test]
fn child() {
    let (Ok(case), Ok(folder)) = (std::env::var("CRASH_CASE"), std::env::var("CRASH_FOLDER")) else {
        return;
    };
    pm_telemetry::crash_log::install(folder.as_ref(), "1.2.3", "abc123");
    eprintln!("own {:x}", write_to as *const () as usize);
    eprintln!("deeper {:x}", deeper as *const () as usize);
    let crash = move || unsafe {
        match &*case {
            "own" => write_to(8),
            "library" => drop(std::hint::black_box(libc::strlen(std::ptr::without_provenance(16)))),
            "abort" => std::process::abort(),
            "illegal" => std::arch::asm!("ud2"),
            "sent" => drop(libc::kill(libc::getpid(), libc::SIGBUS)),
            "stack" => drop(std::hint::black_box(deeper(1))),
            "nowhere" => {
                let nothing = std::hint::black_box(0usize);
                std::arch::asm!("call {}", in(reg) nothing);
            }
            "files" => {
                while let Ok(file) = std::fs::File::open("/dev/null") {
                    std::mem::forget(file);
                }
                write_to(8);
            }
            "allocator" => {
                // As a crash under the allocator's lock: nothing may ask it.
                extern "C" fn nested(_: i32) {
                    write_to(8);
                }
                libc::signal(libc::SIGALRM, nested as *const () as usize);
                let here = libc::pthread_self();
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(200));
                    libc::pthread_kill(here, libc::SIGALRM)
                });
                loop {
                    drop(std::hint::black_box(Vec::<u8>::with_capacity(5000)));
                }
            }
            "engine" => {
                let mut action: libc::sigaction = std::mem::zeroed();
                let mut before = Box::new(action);
                action.sa_sigaction = engines as *const () as usize;
                action.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK;
                libc::sigaction(libc::SIGILL, &action, &mut *before);
                *BEFORE.0.get() = Box::leak(before);
                std::arch::asm!("ud2");
                eprintln!("the engine's own fault is over");
                std::arch::asm!("ud2");
            }
            "read" => {
                // As whoever looks up names does: the program's file once more.
                let file = std::fs::File::open("/proc/self/exe").unwrap();
                let length = file.metadata().unwrap().len() as usize;
                let descriptor = std::os::fd::AsRawFd::as_raw_fd(&file);
                let at = libc::mmap(std::ptr::null_mut(), length, libc::PROT_READ, libc::MAP_PRIVATE, descriptor, 0);
                assert_ne!(at, libc::MAP_FAILED);
                write_to(8);
            }
            "two" => {
                std::thread::spawn(|| write_to(8));
                write_to(8);
            }
            other => panic!("{other}"),
        }
    };
    std::thread::Builder::new().name("drawing".into()).spawn(crash).unwrap().join().unwrap();
}

fn crash(case: &str) -> (Output, String) {
    let folder = tempfile::tempdir().unwrap();
    let logs = folder.path().join("diagnostics");
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "child", "--nocapture"])
        .env("CRASH_CASE", case)
        .env("CRASH_FOLDER", &logs)
        .output()
        .unwrap();
    let mut files: Vec<_> = std::fs::read_dir(&logs).unwrap().map(|f| f.unwrap().path()).collect();
    assert_eq!(files.len(), 1, "{case}: {}", String::from_utf8_lossy(&output.stderr));
    let log = std::fs::read_to_string(files.pop().unwrap()).unwrap();
    println!("== {case}: {}\n{log}", output.status);
    assert!(log.contains(" version=1.2.3 build=abc123 pid="), "{log}");
    let (_, id) = log.split_once("\nprogram: started=").unwrap().1.split_once(" id=").unwrap();
    assert!(id.find(|c: char| !c.is_ascii_hexdigit()).is_some_and(|n| n >= 16), "{log}");
    assert!(log.contains(" libc.so.6\n") && log.contains(" crash_log-"), "{log}");
    assert!(!log.contains('/'), "a folder's name is in it: {log}");
    (output, log)
}
fn frames(log: &str) -> Vec<u64> {
    let (_, frames) = log.split_once("crashed at ").unwrap();
    frames.lines().skip(1).map(|l| hex(l.split_once(": 0x").unwrap().1)).collect()
}
fn hex(text: &str) -> u64 {
    u64::from_str_radix(text, 16).unwrap()
}
fn place(output: &Output, name: &str) -> u64 {
    let text = String::from_utf8_lossy(&output.stderr);
    hex(text.lines().find_map(|l| l.strip_prefix(&format!("{name} "))).unwrap())
}

#[test]
fn a_crash_in_our_code_names_the_place_and_ends_as_it_would_have() {
    for case in ["own", "files", "allocator", "two"] {
        let (output, log) = crash(case);
        assert_eq!(output.status.signal(), Some(libc::SIGSEGV), "{case}");
        assert!(log.contains("signal: SIGSEGV code 1 address 0x8\n"), "{log}");
        let own = place(&output, "own");
        assert!((own..own + 200).contains(&frames(&log)[0]), "{case} {own:x}");
        assert!(frames(&log).len() > 3);
        if case != "two" {
            assert!(log.contains("thread=\"drawing\""));
        }
    }
}
#[test]
fn the_program_read_as_a_file_is_not_part_of_the_program() {
    let (_, log) = crash("read");
    let (_, libraries) = log.split_once("\nlibraries:\n").unwrap();
    let (range, _) = libraries.lines().find_map(|l| l.split_once(" crash_log-")).unwrap();
    let (from, to) = range.split_once('-').unwrap();
    let size = hex(&to[2..]) - hex(&from[2..]);
    assert!(size < 1 << 32, "{size:#x}\n{log}");
}
#[test]
fn a_crash_in_a_library_is_followed_back_into_our_code() {
    let (output, log) = crash("library");
    assert_eq!(output.status.signal(), Some(libc::SIGSEGV));
    let (at, all) = (frames(&log)[0], frames(&log));
    let range = |name: &str| {
        let line = log.lines().find(|l| l.contains(name) && l.contains('-')).unwrap();
        let (from, to) = line.split_once(' ').unwrap().0.split_once('-').unwrap();
        hex(from.trim_start_matches("0x"))..hex(to.trim_start_matches("0x"))
    };
    assert!(range(" libc.so.6").contains(&at), "{log}");
    assert!(all.iter().any(|a| range(" crash_log-").contains(a)), "{log}");
}
#[test]
fn every_signal_is_written_and_handed_on() {
    for (case, signal, name) in [
        ("abort", libc::SIGABRT, "SIGABRT"),
        ("illegal", libc::SIGILL, "SIGILL"),
        ("sent", libc::SIGBUS, "SIGBUS"),
    ] {
        let (output, log) = crash(case);
        assert_eq!(output.status.signal(), Some(signal), "{case}");
        assert!(log.contains(&format!("signal: {name} ")), "{log}");
        assert!(frames(&log).len() > 2, "{log}");
    }
}
#[test]
fn a_full_stack_is_written_and_rust_still_says_so() {
    let (output, log) = crash("stack");
    assert!(String::from_utf8_lossy(&output.stderr).contains("overflowed its stack"));
    assert_eq!(output.status.signal(), Some(libc::SIGABRT));
    let deeper = place(&output, "deeper");
    assert!(frames(&log).iter().filter(|a| (deeper..deeper + 600).contains(*a)).count() > 50);
}
#[test]
fn a_call_to_nowhere_names_its_caller() {
    let (_, log) = crash("nowhere");
    assert_eq!(frames(&log)[0], 0);
    assert!(frames(&log)[1] > 0x1000, "{log}");
}
#[test]
fn a_fault_the_javascript_engine_handles_is_no_crash() {
    let (output, log) = crash("engine");
    assert!(String::from_utf8_lossy(&output.stderr).contains("own fault is over"));
    assert_eq!(output.status.signal(), Some(libc::SIGILL));
    assert!(log.contains("signal: SIGILL"));
}
#[test]
fn the_last_few_logs_stay() {
    let folder = tempfile::tempdir().unwrap();
    for time in 100..109 {
        std::fs::write(folder.path().join(format!("crash-{time}-1.log")), "").unwrap();
    }
    std::fs::write(folder.path().join("last-panic.log"), "").unwrap();
    pm_telemetry::crash_log::install(folder.path(), "", "");
    let mut names: Vec<_> = std::fs::read_dir(folder.path())
        .unwrap()
        .map(|f| f.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(
        names,
        ["crash-105-1.log", "crash-106-1.log", "crash-107-1.log", "crash-108-1.log", "last-panic.log"]
    );
}
