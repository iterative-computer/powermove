//! Media tests on real AVFoundation, ImageIO, Quick Look and WebKit. They
//! run with the main thread's run loop turning, as the app's always is:
//! AVFoundation posts its players' state to the main queue and WebKit lives
//! on the main thread. Each test runs on a worker thread while the main
//! thread turns the run loop (`Test::Worker`), or on the main thread itself
//! (`Test::Main`). Arguments filter tests by name, as libtest's do.
#![cfg(target_os = "macos")]

mod files;
mod html;
mod images;
mod player;
mod stills;
mod support;
mod youtube;

use std::time::{Duration, Instant};

pub enum Test {
    Worker(fn()),
    Main(fn(objc2::MainThreadMarker)),
}

fn tests() -> Vec<(&'static str, Test)> {
    let mut all = vec![];
    all.extend(player::tests());
    all.extend(stills::tests());
    all.extend(images::tests());
    all.extend(files::tests());
    all.extend(html::tests());
    all.extend(youtube::tests());
    all
}

fn main() {
    let mtm = objc2::MainThreadMarker::new().expect("tests run on the main thread");
    let filters: Vec<String> = std::env::args()
        .skip(1)
        .filter(|a| !a.starts_with('-'))
        .collect();
    let list = std::env::args().any(|a| a == "--list");
    let chosen: Vec<_> = tests()
        .into_iter()
        .filter(|(name, _)| filters.is_empty() || filters.iter().any(|f| name.contains(f.as_str())))
        .collect();
    if list {
        for (name, _) in &chosen {
            println!("{name}: test");
        }
        return;
    }
    println!("\nrunning {} tests", chosen.len());
    let mut failed = vec![];
    let started = Instant::now();
    for (name, test) in chosen {
        let began = Instant::now();
        let result = match test {
            Test::Worker(f) => {
                let handle = std::thread::Builder::new()
                    .name(name.into())
                    .spawn(f)
                    .expect("test thread");
                while !handle.is_finished() {
                    support::turn(Duration::from_millis(5));
                }
                handle.join()
            }
            Test::Main(f) => std::panic::catch_unwind(move || f(mtm)),
        };
        let took = began.elapsed().as_secs_f64();
        match result {
            Ok(()) => println!("test {name} ... ok ({took:.2} s)"),
            Err(panic) => {
                let message = panic
                    .downcast_ref::<String>()
                    .cloned()
                    .or_else(|| panic.downcast_ref::<&str>().map(|s| s.to_string()))
                    .unwrap_or_default();
                println!("test {name} ... FAILED ({took:.2} s)\n    {message}");
                failed.push(name);
            }
        }
    }
    support::remove_scratch();
    println!(
        "\ntest result: {}. {} failed; finished in {:.1} s",
        if failed.is_empty() { "ok" } else { "FAILED" },
        failed.len(),
        started.elapsed().as_secs_f64()
    );
    if !failed.is_empty() {
        for name in &failed {
            println!("    {name}");
        }
        std::process::exit(101);
    }
}
