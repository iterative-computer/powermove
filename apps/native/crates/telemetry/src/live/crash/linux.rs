//! What our own handler wrote as the program crashed
//! (`<profile>/crashes/crash-<time>-<pid>.log`, `crash_log`).
use super::{MAX_FRAMES, Report, plain_version};
use crate::live::exception::{Frame, Image, Kind, crash_type, debug_id, main_image, properties, resolve};
use std::path::{Path, PathBuf};

pub const EXTENSION: &str = "log";

pub fn reports_folder(profile: &Path) -> Option<PathBuf> {
    Some(profile.join("crashes"))
}

fn hex(text: &str) -> Option<u64> {
    u64::from_str_radix(text.strip_prefix("0x")?, 16).ok()
}

/// The report, if the log is whole as far as its stack.
pub fn parse(text: &str, _: &str) -> Option<Report> {
    let (head, stack) = text.split_once("\nbacktrace:\n")?;
    let (head, libraries) = head.split_once("\nlibraries:\n")?;
    let line = |name: &str| head.lines().find_map(|l| l.strip_prefix(name));
    // The thread's name comes last, and may hold anything.
    let (first, _) = line("=== crash ")?.split_once(" thread=\"")?;
    let field = |line: &'_ str, name: &str| {
        line.split(' ').find_map(|f| f.strip_prefix(name)?.strip_prefix('=')).map(str::to_owned)
    };
    let pid = field(first, "pid")?.parse().ok()?;
    let crashed = field(first, "ts_ms")?.parse::<u64>().ok()? as f64 / 1000.;
    let program = line("program: ")?;
    let launched = field(program, "started")?.parse().ok()?;
    let id = field(program, "id")?;
    let bytes: Vec<u8> = (0..id.len())
        .step_by(2)
        .map_while(|i| u8::from_str_radix(id.get(i..i + 2)?, 16).ok())
        .collect();
    let base = hex(stack.lines().next()?.strip_prefix("program at ")?)?;
    let end = libraries.lines().find_map(|l| {
        let (from, to) = l.split_once(' ')?.0.split_once('-')?;
        (hex(from)? == base).then(|| hex(to)).flatten()
    })?;
    let main = Image {
        base,
        size: end.checked_sub(base)?,
        uuid: debug_id(&bytes),
    };
    let addresses = stack.lines().filter_map(|l| hex(l.trim_start().split_once(": ")?.1));
    let mut frames: Vec<Frame> = addresses.take(MAX_FRAMES).map(|addr| Frame { addr, function: None }).collect();
    // The same build runs again now: it names the calls.
    if let Some(now) = main_image().filter(|now| now.uuid == main.uuid) {
        for frame in frames.iter_mut().filter(|f| main.contains(f.addr)) {
            frame.function = resolve(&[frame.addr - main.base + now.base], Some(&now)).remove(0).function;
        }
    }
    let signal = line("signal: ").and_then(|l| l.split(' ').next());
    let mut properties = properties(
        Kind {
            exception_type: &crash_type(None, signal),
            value: "crash".into(),
            mechanism: "crash",
        },
        &frames,
        Some(&main),
    );
    properties.insert("crash".into(), true.into());
    if let Some(version) = field(first, "version").filter(|v| plain_version(v)) {
        properties.insert("crashed_app_version".into(), version.into());
    }
    Some(Report {
        // One process of one build crashes once in a millisecond.
        incident: super::event_uuid(&format!("{id} {pid} {crashed}")).to_uppercase(),
        pid,
        launched,
        time: crashed,
        properties,
    })
}

#[cfg(test)]
mod tests {
    const LOG: &str = "=== crash ts_ms=1700000011000 version=2.1.3 build=abc123 pid=4242 thread=\"Jane pid=9\" ===
signal: SIGSEGV code 1 address 0x8
program: started=1700000000.25 id=bf739f75084ed12f8d46ba353bd1ee73e9ff4b6b
libraries:
0x5000000000-0x5000100000 powermove-native.bin
0x7f0000000000-0x7f0000200000 libc.so.6
0x7f1000000000-0x7f1000200000 libjane_secret.so
backtrace:
program at 0x5000000000
crashed at 0x7f0000000010
  0: 0x7f0000000010
  1: 0x7f1000000020
  2: 0x5000001000
  3: 0x7f0000000100
";

    #[test]
    fn a_log_leaves_as_offsets_in_our_program_only() {
        let report = super::parse(LOG, "").unwrap();
        assert_eq!((report.pid, report.launched, report.time), (4242, 1700000000.25, 1700000011.));
        let props = &report.properties;
        let e = &props["$exception_list"][0];
        assert_eq!((&e["type"], &e["value"]), (&"SIGSEGV".into(), &"crash".into()));
        assert_eq!(props["crashed_app_version"], "2.1.3");
        let frames = e["stacktrace"]["frames"].as_array().unwrap();
        assert_eq!(frames.len(), 3);
        assert_eq!(frames[1]["instruction_addr"], "0x5000001000");
        assert!(frames[0].get("instruction_addr").is_none() && frames[2].get("instruction_addr").is_none());
        let image = &props["$debug_images"][0];
        assert_eq!((&image["type"], &image["arch"]), (&"elf".into(), &std::env::consts::ARCH.into()));
        // PostHog's own of this build id: its first sixteen bytes, as a
        // little-endian GUID.
        assert_eq!(image["debug_id"], "759f73bf-4e08-2fd1-8d46-ba353bd1ee73");
        let text = serde_json::to_string(props).unwrap();
        for leak in ["Jane", "jane", "libc", "0x7f", "powermove-native"] {
            assert!(!text.contains(leak), "{leak} in {text}");
        }
    }

    #[test]
    fn a_crash_of_the_same_build_names_its_calls() {
        let program = crate::process::program().unwrap();
        let id: String = program.build_id.iter().map(|b| format!("{b:02x}")).collect();
        let here = a_crash_of_the_same_build_names_its_calls as *const () as u64 - program.start;
        // It lay elsewhere in memory then.
        let log = LOG
            .replace("bf739f75084ed12f8d46ba353bd1ee73e9ff4b6b", &id)
            .replace("-0x5000100000", &format!("-{:#x}", 0x5000000000u64 + program.size))
            .replace("0x5000001000", &format!("{:#x}", 0x5000000000u64 + here + 4));
        let report = super::parse(&log, "").unwrap();
        let frame = &report.properties["$exception_list"][0]["stacktrace"]["frames"][1];
        assert!(frame["function"].as_str().unwrap().ends_with("a_crash_of_the_same_build_names_its_calls"));
        assert_eq!(frame["instruction_addr"], format!("{:#x}", 0x5000000000u64 + here + 4));
    }

    #[test]
    fn a_log_cut_short_or_changed_is_left_alone() {
        for cut in [0, 60, 200, 330] {
            assert!(super::parse(&LOG[..cut], "").is_none(), "{cut}");
        }
        // Each call is written as it is found: what there is of them counts.
        let (whole, _) = LOG.split_once("  3: ").unwrap();
        assert!(super::parse(whole, "").is_some());
        // One of before the program's own line was written.
        let old: String = LOG.lines().filter(|l| !l.starts_with("program: ")).map(|l| format!("{l}\n")).collect();
        assert!(super::parse(&old, "").is_none());
        let report = super::parse(&LOG.replace("SIGSEGV", "Jane").replace("2.1.3", "2.1-jane"), "").unwrap();
        assert_eq!(report.properties["$exception_list"][0]["type"], "Crash");
        assert!(report.properties.get("crashed_app_version").is_none());
        // The same crash read again is the same event.
        assert_eq!(super::parse(LOG, "").unwrap().incident, super::parse(LOG, "").unwrap().incident);
    }
}
