//! Linux: a hung main thread is found where it hangs, and goes on.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]
use pm_telemetry::main_thread::{DEPTH, install, sample};
use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

static GO_ON: AtomicBool = AtomicBool::new(false);

#[inline(never)]
fn busy() -> u64 {
    let mut turns = 0u64;
    while !GO_ON.load(Ordering::Relaxed) {
        turns = std::hint::black_box(turns + 1);
    }
    turns
}
#[inline(never)]
fn asleep() -> Duration {
    let began = Instant::now();
    std::thread::sleep(Duration::from_millis(600));
    std::hint::black_box(began.elapsed())
}

#[test]
fn a_hung_main_thread_says_where_and_goes_on() {
    let main = std::thread::spawn(|| {
        install();
        (busy(), asleep())
    });
    std::thread::sleep(Duration::from_millis(100));
    let finds = |place: usize| {
        let mut out = [0; DEPTH];
        let depth = sample(&mut out);
        let place = place as u64;
        assert!(depth > 2, "{depth} frames");
        assert!(out[..depth].iter().any(|a| (place..place + 400).contains(a)), "{place:x} in {:x?}", &out[..depth]);
    };
    for _ in 0..50 {
        finds(busy as *const () as usize);
    }
    GO_ON.store(true, Ordering::Relaxed);
    std::thread::sleep(Duration::from_millis(200));
    finds(asleep as *const () as usize);
    let (turns, slept) = main.join().unwrap();
    assert!(turns > 0);
    assert!(slept >= Duration::from_millis(600), "a signal cut its sleep short: {slept:?}");
    // It is gone: nobody answers, and nobody waits for it.
    assert_eq!(sample(&mut [0; DEPTH]), 0);
}
