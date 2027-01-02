//! Powermove Preview's copy from the main app and its write guard, on a
//! fixture main profile, project folder and media folder. The guard is macOS's
//! own (Seatbelt), as is Preview.
use pm_first_launch::preview;
#[cfg(target_os = "macos")]
use pm_first_launch::preview::Guard;
use serde_json::{Value, json};
#[cfg(target_os = "macos")]
use std::process::Command;
use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

struct Fixture {
    _temp: tempfile::TempDir,
    main: PathBuf,
    preview: PathBuf,
    owner: PathBuf,
    media: PathBuf,
}
fn fixture() -> Fixture {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let support = root.join("Library/Application Support");
    let main = support.join(pm_first_launch::BETA_BUNDLE_ID);
    let preview = support.join(preview::PREVIEW.profile_folder);
    let owner = root.join("Projects");
    let media = root.join("Footage");
    for dir in [&main, &owner, &media] {
        fs::create_dir_all(dir).unwrap();
    }
    let write = |path: PathBuf, bytes: &[u8]| {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    };
    write(owner.join("Cut.pmv"), b"{\"project\":\"cut\"}");
    write(media.join("clip.mov"), b"not really a movie");
    let meta =
        json!({"file": {"path": owner.join("Cut.pmv"), "dev": "1", "ino": "2", "savedHash": "h"}});
    write(
        main.join("store/projectMeta.cut.json"),
        meta.to_string().as_bytes(),
    );
    let project = json!({"media": [media.join("clip.mov"), main.join("Media Store/a.mov")]});
    write(
        main.join("store/project.lib.json"),
        project.to_string().as_bytes(),
    );
    write(main.join("store/library.lock"), b"");
    write(main.join("store/settings.theme.json"), b"\"dark\"");
    write(main.join("Media Store/a.mov"), b"owned media");
    write(
        main.join("extensions/ext/manifest.json"),
        b"{\"id\":\"ext\"}",
    );
    write(main.join("ext-history/ext.json"), b"[]");
    write(main.join("cloud/secrets"), b"session");
    write(main.join("codex-runtime/auth.json"), b"codex login");
    write(main.join("journals/x.journal"), b"in flight");
    write(
        main.join("first-launch-checkpoint/profile/Local State"),
        b"encrypted",
    );
    let elsewhere = root.join("Proxies");
    write(
        main.join("Pro Media/settings.json"),
        json!({"location": elsewhere, "size": "half"})
            .to_string()
            .as_bytes(),
    );
    Fixture {
        _temp: temp,
        main,
        preview,
        owner,
        media,
    }
}
/// Every file and folder under `root`: bytes and modification time.
fn snapshot(root: &Path) -> BTreeMap<PathBuf, (Option<Vec<u8>>, i64, i64)> {
    let mut out = BTreeMap::new();
    let mut stack = vec![root.to_owned()];
    while let Some(dir) = stack.pop() {
        let m = fs::symlink_metadata(&dir).unwrap();
        out.insert(dir.clone(), (None, m.mtime(), m.mtime_nsec()));
        for entry in fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            let m = fs::symlink_metadata(&path).unwrap();
            if m.is_dir() {
                stack.push(path);
            } else {
                out.insert(
                    path.clone(),
                    (fs::read(&path).ok(), m.mtime(), m.mtime_nsec()),
                );
            }
        }
    }
    out
}
fn read(path: PathBuf) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

#[test]
fn the_copy_brings_the_library_and_never_sign_ins_or_the_session_in_flight() {
    let f = fixture();
    let before = [&f.main, &f.owner, &f.media].map(|p| snapshot(p));
    let record = preview::copy_from_main(&f.main, &f.preview).unwrap();
    let p = &f.preview;
    // Library, settings, extensions and their history came across.
    assert_eq!(
        fs::read(p.join("store/settings.theme.json")).unwrap(),
        b"\"dark\""
    );
    assert!(p.join("extensions/ext/manifest.json").is_file());
    assert!(p.join("ext-history/ext.json").is_file());
    // The project file is a clone in Preview's own folder, and the library
    // entry names it, with the clone's file identity.
    let clone = p.join("Projects/Cut.pmv");
    assert_eq!(
        fs::read(&clone).unwrap(),
        fs::read(f.owner.join("Cut.pmv")).unwrap()
    );
    let meta = read(p.join("store/projectMeta.cut.json"));
    assert_eq!(meta["file"]["path"], json!(clone));
    let stat = fs::metadata(&clone).unwrap();
    assert_eq!(meta["file"]["ino"], json!(stat.ino().to_string()));
    assert_eq!(meta["file"]["dev"], json!(stat.dev().to_string()));
    assert_eq!(meta["file"]["savedHash"], "h");
    assert_eq!(record.projects.len(), 1);
    assert_eq!(record.projects[0].original, f.owner.join("Cut.pmv"));
    // Media keeps its place; the main profile's own media is Preview's copy.
    let project = read(p.join("store/project.lib.json"));
    assert_eq!(project["media"][0], json!(f.media.join("clip.mov")));
    assert_eq!(project["media"][1], json!(p.join("Media Store/a.mov")));
    assert_eq!(
        fs::read(p.join("Media Store/a.mov")).unwrap(),
        b"owned media"
    );
    // Proxies and renders go to Preview's own folder, not the main app's.
    assert_eq!(
        read(p.join("Pro Media/settings.json"))["location"],
        Value::Null
    );
    // Never: sign-ins, the main app's lock, its unsaved work in flight,
    // the original app's encrypted import.
    for gone in [
        "cloud",
        "codex-runtime",
        "journals",
        "store/library.lock",
        "first-launch-checkpoint",
    ] {
        assert!(!p.join(gone).exists(), "{gone} was copied");
    }
    // Copy again: Preview's own sign-in stays; its library edits go.
    fs::create_dir_all(p.join("cloud")).unwrap();
    fs::write(p.join("cloud/secrets"), b"preview session").unwrap();
    fs::write(p.join("store/preview-only.json"), b"{}").unwrap();
    fs::write(p.join("Projects/Cut.pmv"), b"edited in preview").unwrap();
    preview::request(p).unwrap();
    assert!(preview::needs_copy(p));
    preview::copy_from_main(&f.main, p).unwrap();
    assert!(!preview::needs_copy(p));
    assert_eq!(
        fs::read(p.join("cloud/secrets")).unwrap(),
        b"preview session"
    );
    assert!(!p.join("store/preview-only.json").exists());
    assert_eq!(
        fs::read(p.join("Projects/Cut.pmv")).unwrap(),
        b"{\"project\":\"cut\"}"
    );
    // The main app, its project and its media: byte for byte, time for time.
    assert_eq!([&f.main, &f.owner, &f.media].map(|p| snapshot(p)), before);
}

/// Runs in a child process: applies the guard, then tries each write.
#[cfg(target_os = "macos")]
#[test]
fn guard_child() {
    let Ok(spec) = std::env::var("PM_PREVIEW_GUARD_SPEC") else {
        return;
    };
    let spec: Value = serde_json::from_str(&spec).unwrap();
    let paths = |key: &str| -> Vec<PathBuf> {
        spec[key]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| PathBuf::from(p.as_str().unwrap()))
            .collect()
    };
    if spec["guard"] == true {
        let guard = Guard::for_preview(&paths("profiles"), &paths("preview")[0], &[]);
        guard.apply().unwrap();
        // A process Preview starts already runs under the guard: applying
        // it again finds it in force.
        guard.apply().unwrap();
        // A child of a guarded process: in force already, and still refused.
        let child = Command::new("/bin/sh")
            .args(["-c", "echo x >> \"$0\"; echo $?"])
            .arg(paths("writes")[0].clone())
            .output()
            .unwrap();
        println!("CHILD {}", String::from_utf8_lossy(&child.stdout).trim());
        assert_eq!(std::env::var(preview::GUARDED).as_deref(), Ok("1"));
    }
    let outcome: Vec<bool> = paths("writes")
        .iter()
        .map(|path| {
            fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .is_ok()
        })
        .collect();
    println!("OUTCOME {}", serde_json::to_string(&outcome).unwrap());
}
#[cfg(target_os = "macos")]
fn guarded_writes(guard: bool, f: &Fixture, writes: &[PathBuf]) -> Vec<bool> {
    let spec =
        json!({"guard": guard, "profiles": [f.main], "preview": [f.preview], "writes": writes});
    let out = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "guard_child", "--nocapture", "--test-threads=1"])
        .env("PM_PREVIEW_GUARD_SPEC", spec.to_string())
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let line = stdout
        .lines()
        .find_map(|l| Some(&l[l.find("OUTCOME ")? + "OUTCOME ".len()..]))
        .unwrap_or_else(|| panic!("{stdout}\n{}", String::from_utf8_lossy(&out.stderr)));
    serde_json::from_str(line).unwrap()
}

#[cfg(target_os = "macos")]
#[test]
fn the_guard_refuses_every_write_to_the_main_app_and_allows_preview_its_own() {
    let f = fixture();
    preview::copy_from_main(&f.main, &f.preview).unwrap();
    fs::create_dir_all(f.preview.join("Media Storage")).unwrap();
    let main_writes = vec![
        f.main.join("store/projectMeta.cut.json"),
        f.main.join("store/new.json"),
        f.main.join("extensions/ext/manifest.json"),
        f.owner.join("Cut.pmv"),
        f.owner
            .join(".Cut.pmv.0b7c2c2e-2f0e-4c39-9d5b-1d8d4c3b2a10.tmp"),
        f.owner.join("Cut.pmvlock"),
    ];
    let own_writes = vec![
        f.preview.join("store/new.json"),
        f.preview.join("Projects/Cut.pmv"),
        f.preview.join("Media Storage/proxy.mov"),
    ];
    let before = [&f.main, &f.owner].map(|p| snapshot(p));
    let all: Vec<_> = main_writes.iter().chain(&own_writes).cloned().collect();
    let guarded = guarded_writes(true, &f, &all);
    // A child the guarded process started was refused the same write.
    let spec = json!({"guard": true, "profiles": [f.main], "preview": [f.preview], "writes": all});
    let out = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "guard_child", "--nocapture", "--test-threads=1"])
        .env("PM_PREVIEW_GUARD_SPEC", spec.to_string())
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("CHILD 1"), "{stdout}");
    assert_eq!(
        guarded,
        [vec![false; main_writes.len()], vec![true; own_writes.len()]].concat(),
        "{all:?}"
    );
    assert_eq!([&f.main, &f.owner].map(|p| snapshot(p)), before);
    // Without the guard the same writes reach the main app: the guard, not
    // the callers, is what stops them.
    let unguarded = guarded_writes(false, &f, &main_writes);
    assert_eq!(unguarded, vec![true; main_writes.len()]);
}

/// What Claude Code's and Codex's shells do first: start their own sandbox.
/// Prints its exit code (71 is `sandbox_apply: Operation not permitted`,
/// what every Bash call in Preview got inside its guard).
#[cfg(target_os = "macos")]
#[test]
fn nested_sandbox_probe() {
    if std::env::var_os("PM_NESTED_SANDBOX_PROBE").is_none() {
        return;
    }
    let status = Command::new("/usr/bin/sandbox-exec")
        .args(["-p", "(version 1)(allow default)", "/usr/bin/true"])
        .status()
        .unwrap();
    println!("NESTED {}", status.code().unwrap_or(-1));
}
/// Under the guard with the agent CLI roots, runs each probe (a copy of this
/// test binary) as Preview would start an agent CLI.
#[cfg(target_os = "macos")]
#[test]
fn agent_guard_child() {
    let Ok(spec) = std::env::var("PM_AGENT_GUARD_SPEC") else {
        return;
    };
    let spec: Value = serde_json::from_str(&spec).unwrap();
    let paths = |key: &str| -> Vec<PathBuf> {
        spec[key]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| PathBuf::from(p.as_str().unwrap()))
            .collect()
    };
    Guard::for_preview(&paths("profiles"), &paths("preview")[0], &[])
        .with_agent_clis(&paths("agents"))
        .apply()
        .unwrap();
    let codes: Vec<i32> = paths("probes")
        .iter()
        .map(|probe| {
            let out = Command::new(probe)
                .args([
                    "--exact",
                    "nested_sandbox_probe",
                    "--nocapture",
                    "--test-threads=1",
                ])
                .env("PM_NESTED_SANDBOX_PROBE", "1")
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&out.stdout);
            stdout
                .lines()
                .find_map(|l| {
                    l[l.find("NESTED ")? + "NESTED ".len()..]
                        .trim()
                        .parse()
                        .ok()
                })
                .unwrap_or(-1)
        })
        .collect();
    println!("CODES {}", serde_json::to_string(&codes).unwrap());
}

#[cfg(target_os = "macos")]
#[test]
fn agent_clis_start_outside_the_guard_so_their_own_sandboxed_shells_run() {
    let f = fixture();
    let exe = std::env::current_exe().unwrap();
    let runtimes = f.preview.join("runtimes");
    let resources = f.owner.join("Powermove Preview.app/Contents/Resources");
    let probes = [
        runtimes.join(".versions/claude-2.1.280-1/bin/claude"),
        runtimes.join(".versions/codex-0.200.0-1/bin/codex"),
        resources.join("claude/bin/claude"),
        // Not an agent CLI's path: still under the guard.
        f.preview.join("Agent Workspaces/bin/claude"),
        exe.clone(),
    ];
    for probe in &probes[..4] {
        fs::create_dir_all(probe.parent().unwrap()).unwrap();
        fs::copy(&exe, probe).unwrap();
    }
    let spec = json!({"profiles": [f.main], "preview": [f.preview],
        "agents": [runtimes, resources], "probes": probes});
    let out = Command::new(&exe)
        .args([
            "--exact",
            "agent_guard_child",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("PM_AGENT_GUARD_SPEC", spec.to_string())
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let codes: Vec<i32> = stdout
        .lines()
        .find_map(|l| serde_json::from_str(&l[l.find("CODES ")? + "CODES ".len()..]).ok())
        .unwrap_or_else(|| panic!("{stdout}\n{}", String::from_utf8_lossy(&out.stderr)));
    assert_eq!(codes, [0, 0, 0, 71, 71], "{probes:?}");
}
