//! Whole jobs on a machine of our own making: `pm-machine`, `pm-fetch`, and a
//! server that stands in for ours. It takes root's rights in a container of
//! its own, with a kernel that has cgroups v2:
//!
//! ```text
//! cargo build -p pm-box -p pm-fetch --bins --examples --features pm-box/trial
//! cargo test -p pm-fetch --features pm-box/trial --test job -- --ignored --test-threads 1
//! ```
//!
//! The tests of a project take the renderer's own folder (`PM_MACHINE`, from
//! `tools/cloud-machine/machine.sh`, as version `trial`) and a folder that a
//! Mac packed (`PM_SENT`).
#![cfg(target_os = "linux")]

#[path = "job/server.rs"]
mod server;

use std::fs;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use pm_box::sys::{addresses, pair, pairs_apart};
use server::{Server, TICKET};

/// A machine's folder, with the stranger in the renderer's places.
fn folder() -> PathBuf {
    let folder = PathBuf::from("/opt/powermove");
    let _ = fs::remove_dir_all(&folder);
    let bin = folder.join("engines/trial/bin");
    for path in [&bin, &folder.join("engines/trial/lib"), &folder.join("try")] {
        fs::create_dir_all(path).unwrap();
    }
    let built = Path::new(env!("CARGO_BIN_EXE_pm-fetch")).parent().unwrap();
    for (from, to) in [
        ("pm-machine", folder.join("pm-machine")),
        ("pm-fetch", folder.join("pm-fetch")),
        ("pm-try-out", folder.join("try/pm-try-out")),
        ("examples/stranger", bin.join("pm-movie")),
        ("examples/stranger", bin.join("pm-open")),
    ] {
        fs::copy(built.join(from), &to).unwrap_or_else(|e| panic!("{from}: {e}"));
        fs::set_permissions(&to, fs::Permissions::from_mode(0o755)).unwrap();
    }
    folder
}

fn start(server: &Server) -> Child {
    start_in(&folder(), server)
}

fn start_in(folder: &Path, server: &Server) -> Child {
    machine(folder, server).spawn().unwrap()
}

fn machine(folder: &Path, server: &Server) -> Command {
    let mut machine = Command::new(folder.join("pm-machine"));
    machine
        .env_clear()
        .env("POWERMOVE_TICKET", TICKET)
        .env("POWERMOVE_ORIGIN", &server.origin)
        .env("A_SECRET_OF_THE_MACHINE", "secret")
        .stdin(Stdio::null());
    machine
}

fn ends(machine: &mut Child) -> i32 {
    let until = Instant::now() + Duration::from_secs(90);
    loop {
        if let Some(status) = machine.try_wait().unwrap() {
            nothing_is_left();
            return status.code().unwrap_or(-1);
        }
        assert!(Instant::now() < until, "it doesn't end");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// No process, mount, disk or file of a job.
fn nothing_is_left() {
    let left = || -> Vec<String> {
        let mut left = vec![];
        for entry in fs::read_dir("/proc").unwrap().flatten() {
            let status = fs::read_to_string(entry.path().join("status")).unwrap_or_default();
            if status.lines().any(|line| line.starts_with("Uid:\t6100")) && !status.contains("State:\tZ") {
                left.push(status.lines().take(3).collect::<Vec<_>>().join(" "));
            }
        }
        let mounts = fs::read_to_string("/proc/mounts").unwrap();
        left.extend(mounts.lines().filter(|l| l.contains("powermove")).map(String::from));
        for path in ["/dev/mapper/powermove", "/var/tmp/powermove", "/run/powermove/in", "/run/powermove/out"] {
            if Path::new(path).exists() {
                left.push(path.into());
            }
        }
        for entry in fs::read_dir("/sys/block").unwrap().flatten() {
            let of = fs::read_to_string(entry.path().join("loop/backing_file")).unwrap_or_default();
            if of.contains("powermove") {
                left.push(of);
            }
        }
        left
    };
    let until = Instant::now() + Duration::from_secs(5);
    while !left().is_empty() {
        assert!(Instant::now() < until, "left: {:#?}", left());
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The job `mode` of the stranger, to its end.
fn job(mode: &str) -> Server {
    let server = Server::new(mode, &[b"one file", b"", &[7; 3 << 20]]);
    let code = ends(&mut start(&server));
    assert_eq!(code == 0, server.done().is_some(), "{mode}: {code}, {:?}", server.said());
    server
}

#[test]
#[ignore = "root in a container"]
fn a_video_comes_back() {
    let server = job("good");
    assert_eq!(server.done().unwrap(), b"\0\0\0\x18ftypisoma film");
    let said = server.said();
    assert_eq!(said.first().unwrap(), "exchange");
    assert!(said.iter().any(|s| s == "alive fetching 0"), "{said:?}");
    assert_eq!(said.last().unwrap(), "finish", "{said:?}");
}

#[test]
#[ignore = "root in a container"]
fn a_stranger_sees_nothing_of_ours() {
    let seen = job("looks around").done().unwrap();
    let seen = String::from_utf8_lossy(&seen);
    for word in ["TICKET", TICKET, "ORIGIN", "SECRET", "pm-fetch", "pm-machine", "/opt", "127.0.0.1"] {
        assert!(!seen.contains(word), "{word} in {seen}");
    }
    // Its environment, its handles, and one process.
    assert!(seen.contains("PM_MEMORY_FREE="), "{seen}");
    assert!(seen.contains("HOME=/tmp") && seen.contains("0 \"/dev/null\""), "{seen}");
}

/// Even a fetcher that was taken over can't have a job drawn before the walls
/// were tried, or after they didn't hold.
#[test]
#[ignore = "root in a container"]
fn nothing_is_drawn_before_the_walls_were_tried() {
    let folder = folder();
    fs::copy(folder.join("engines/trial/bin/pm-movie"), folder.join("pm-fetch")).unwrap();
    assert_eq!(ends(&mut start_in(&folder, &Server::new("good", &[]))), 0);
}

/// Neither the fetcher, which has the pass, nor a box.
#[test]
#[ignore = "root in a container"]
fn nobody_is_dumped() {
    let server = Server::new("slow", &[b"one file"]);
    let mut machine = start(&server);
    server.reaches("alive drawing 0");
    let mut limited = vec![];
    for entry in fs::read_dir("/proc").unwrap().flatten() {
        let read = |name: &str| fs::read_to_string(entry.path().join(name)).unwrap_or_default();
        let status = read("status");
        // Whoever was killed in another test may still be on the list.
        let user = status.lines().find_map(|line| line.strip_prefix("Uid:\t6100"));
        if let Some(user) = user.filter(|_| !status.contains("State:\tZ")) {
            let limits = read("limits");
            let line = limits.lines().find(|line| line.starts_with("Max core file size")).unwrap();
            assert!(line.split_whitespace().rev().skip(1).take(2).eq(["1", "1"]), "{line}");
            limited.push(user.chars().next().unwrap());
        }
    }
    limited.sort();
    assert_eq!(limited, ['1', '2', '3']);
    assert_eq!(ends(&mut machine), 0);
}

/// A socket tells about the network it was made in, wherever it is.
#[test]
#[ignore = "root in a container"]
fn a_link_knows_no_network() {
    let known = |(a, b): &(_, _)| [a, b].map(|end: &OwnedFd| addresses(end.as_raw_fd()).unwrap());
    assert!(known(&pair(libc::SOCK_STREAM).unwrap()).iter().all(|&n| n > 0));
    let apart = pairs_apart(8).unwrap();
    assert!(apart.len() == 8 && apart.iter().all(|pair| known(pair) == [0, 0]));
}

#[test]
#[ignore = "root in a container"]
fn what_it_does_ends_in_a_code() {
    for (mode, reason) in [
        ("stops", "cannot_draw 19 composition:0123456789abcdef layer:0123456789abcdef"),
        ("no room", "memory"),
        ("no memory", "memory"),
        ("no video", "crashed"),
        ("link", "crashed"),
        ("link out", "crashed"),
        ("folder", "crashed"),
        ("two names", "crashed"),
        ("hollow", "crashed"),
        ("fills", "crashed"),
        ("eats", "memory"),
        ("opener eats", "memory"),
        ("opener dies", "crashed"),
        ("too large", "crashed"),
        ("stays", "crashed"),
        ("crashes", "crashed"),
        ("anything else", "crashed"),
    ] {
        let started = Instant::now();
        let server = job(mode);
        assert_eq!(server.stopped().as_deref(), Some(reason), "{mode}: {:?}", server.said());
        println!("{mode}: {reason} in {:.1} s", started.elapsed().as_secs_f64());
    }
}

#[test]
#[ignore = "root in a container"]
fn nothing_it_says_does_more_than_move_a_number() {
    assert_eq!(job("talks").done().unwrap(), b"\0\0\0\x18ftypisoma film");
    assert_eq!(job("multiplies").done().unwrap(), b"\0\0\0\x18ftypisomthreads end");
}

#[test]
#[ignore = "root in a container"]
fn a_server_that_stumbles_is_asked_again() {
    let server = Server::new("slow", &[&[1; 40 << 20], b"another"]);
    server.stumbles();
    assert_eq!(ends(&mut start(&server)), 0, "{:?}", server.said());
    assert_eq!(server.done().unwrap(), b"\0\0\0\x18ftypisoma film");
    assert!(server.said().iter().any(|s| s == "alive drawing 0"), "{:?}", server.said());
}

#[test]
#[ignore = "root in a container"]
fn files_that_are_not_what_they_are_called_stop_it() {
    for (what, reason) in [("other bytes", "lost"), ("longer", "lost"), ("a name that is a path", "lost")] {
        let server = Server::new("good", &[b"one file"]);
        server.lies(what);
        assert_eq!(ends(&mut start(&server)), 1);
        assert_eq!(server.stopped().as_deref(), Some(reason), "{what}: {:?}", server.said());
    }
}

/// A sequence has more pictures than a process may have files open.
#[test]
#[ignore = "root in a container"]
fn a_job_has_more_files_than_may_be_open() {
    use std::os::unix::process::CommandExt;
    let files: Vec<_> = (0..300).map(|n| format!("picture {n}")).collect();
    let files: Vec<_> = files.iter().map(String::as_bytes).collect();
    let server = Server::new("good", &files);
    let mut machine = machine(&folder(), &server);
    let few = || {
        let few = libc::rlimit { rlim_cur: 256, rlim_max: 4096 };
        // SAFETY: a limit of the process that is about to start.
        if unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &few) } == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
    };
    // SAFETY: one call, and nothing that allocates.
    unsafe { machine.pre_exec(few) };
    assert_eq!(ends(&mut machine.spawn().unwrap()), 0, "{:?} {:?}", server.stopped(), server.said());
}

/// More than fits into memory, or more than the machine has.
#[test]
#[ignore = "root in a container"]
fn a_large_job_goes_to_an_encrypted_disk() {
    let server = Server::new("good", &[b"one file"]);
    server.room(3 << 30);
    assert_eq!(ends(&mut start(&server)), 0, "{:?}", server.said());
    let server = Server::new("good", &[b"one file"]);
    server.room(1 << 50);
    assert_eq!(ends(&mut start(&server)), 1);
    assert_eq!(server.stopped().as_deref(), Some("disk"));
}

/// Killed at every step, by whoever ends the machine or by the server.
#[test]
#[ignore = "root in a container"]
fn killed_at_any_step_it_leaves_nothing() {
    for step in ["exchange", "files", "file", "alive drawing 0", "uploads", "part", "finished", "finish"] {
        for how in ["killed", "told", "over"] {
            let server = Server::new("slow", &[b"one file", &[7; 3 << 20]]);
            if how == "over" {
                server.over_at(step);
            }
            let mut machine = start(&server);
            server.reaches(step);
            let pid = machine.id() as i32;
            match how {
                // SAFETY: a process this test started.
                "killed" => drop(unsafe { libc::kill(pid, libc::SIGKILL) }),
                // SAFETY: as above.
                "told" => drop(unsafe { libc::kill(pid, libc::SIGTERM) }),
                _ => {}
            }
            ends(&mut machine);
        }
        println!("{step}");
    }
}

/// Killed while the encrypted disk is made, which nobody else could take away
/// but the next one: it finds no name taken.
#[test]
#[ignore = "root in a container"]
fn killed_while_it_makes_room_it_is_in_nobodys_way() {
    let large = || {
        let server = Server::new("good", &[b"one file"]);
        server.room(3 << 30);
        server
    };
    let names = ["/dev/mapper/powermove", "/var/tmp/powermove"];
    let mut left = 0;
    for step in 0..30 {
        let server = large();
        let mut machine = start(&server);
        server.reaches("exchange");
        std::thread::sleep(Duration::from_millis(step * 12));
        machine.kill().unwrap();
        machine.wait().unwrap();
        left += u32::from(names.iter().any(|name| Path::new(name).exists()));
    }
    println!("{left} of 30 left something");
    assert_eq!(ends(&mut start(&large())), 0);

    // All that can be left, at once.
    fs::File::create_new(names[1]).unwrap().set_len(16 << 20).unwrap();
    let key = ["open", "--type", "plain", "--cipher", "aes-xts-plain64", "--key-size", "512", "--key-file"];
    let opened = Command::new("cryptsetup").args(key).args(["/proc/self/exe", names[1], "powermove"]).status();
    assert!(opened.unwrap().success() && Path::new(names[0]).exists());
    let server = large();
    assert_eq!(ends(&mut start(&server)), 0, "{:?}", server.stopped());
}

/// The machine's folder with the renderer in it, and a project.
fn project() -> (PathBuf, Server) {
    let from = |name: &str| PathBuf::from(std::env::var_os(name).expect(name));
    (from("PM_MACHINE"), Server::of(&from("PM_SENT")))
}

/// The renderer itself, in both boxes. What it makes goes to `PM_FILM`.
#[test]
#[ignore = "root in a container, a build of the renderer and a project"]
fn a_project_becomes_its_video() {
    let (folder, server) = project();
    let started = Instant::now();
    assert_eq!(ends(&mut start_in(&folder, &server)), 0, "{:?} {:?}", server.stopped(), server.said());
    println!("{:.1} s, {:?}", started.elapsed().as_secs_f64(), server.said());
    if let Some(film) = std::env::var_os("PM_FILM") {
        fs::write(film, server.done().unwrap()).unwrap();
    }
}

#[test]
#[ignore = "root in a container, a build of the renderer and a project"]
fn a_project_killed_at_any_step_leaves_nothing() {
    // At the step, or so many seconds into it: shaders, pictures, the check.
    for (step, seconds) in [
        ("file", 0.),
        ("alive drawing 0", 0.),
        ("alive drawing 0", 1.),
        ("alive drawing 0", 12.),
        ("alive checking", 0.),
        ("uploads", 0.),
        ("finish", 0.),
    ] {
        let (folder, server) = project();
        let mut machine = start_in(&folder, &server);
        server.reaches(step);
        std::thread::sleep(Duration::from_secs_f64(seconds));
        // SAFETY: a process this test started.
        unsafe { libc::kill(machine.id() as i32, libc::SIGKILL) };
        ends(&mut machine);
        assert_eq!(server.stopped(), None, "{step} {seconds}");
        println!("{step} {seconds}: {}", server.said().last().unwrap());
    }
}

/// Folders of `pm-frames`' example `hostile` (`PM_HOSTILE`): whatever is in
/// them, there is a video or a code, in time, and nothing else.
#[test]
#[ignore = "root in a container, a build of the renderer and hostile projects"]
fn what_a_hostile_project_does_ends_in_a_code() {
    let from = |name: &str| PathBuf::from(std::env::var_os(name).expect(name));
    let folder = from("PM_MACHINE");
    let only = std::env::var("PM_ONLY").unwrap_or_default();
    let all = fs::read_dir(from("PM_HOSTILE")).unwrap().map(|entry| entry.unwrap().path());
    let mut all: Vec<_> = all.filter(|path| path.to_string_lossy().contains(&only)).collect();
    all.sort();
    for path in all {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let server = Server::of(&path);
        server.seconds(20);
        let started = Instant::now();
        let code = ends(&mut start_in(&folder, &server));
        let how = server.stopped().unwrap_or_else(|| "a video".into());
        println!("{name}: {how} in {:.1} s", started.elapsed().as_secs_f64());
        assert_eq!(code == 0, server.done().is_some(), "{name}: {:?}", server.said());
        assert!(!["walls", "lost"].contains(&how.as_str()), "{name}");
        assert!(!name.starts_with("good") || code == 0, "{name}");
    }
}

/// A wall that isn't there, or doesn't hold: no job.
#[test]
#[ignore = "root in a container"]
fn without_a_wall_there_is_no_job() {
    let folder = folder();
    let refused = |what: &str| {
        let server = Server::new("good", &[b"one file"]);
        assert_eq!(ends(&mut start_in(&folder, &server)), 1, "{what}");
        assert_eq!(server.stopped().as_deref(), Some("walls"), "{what}: {:?}", server.said());
        assert!(!server.said().iter().any(|s| s == "file"), "{what}");
    };
    let tries = folder.join("try/pm-try-out");
    let ours = folder.join("ours");
    fs::rename(&tries, &ours).unwrap();
    refused("no try-out");
    fs::rename(&ours, &tries).unwrap();
    // A device it may use that isn't one.
    fs::create_dir(folder.join("card")).unwrap();
    fs::write(folder.join("card/devices"), "/etc/passwd\n").unwrap();
    refused("a file for a device");
    fs::write(folder.join("card/devices"), "/dev/not-there\n").unwrap();
    refused("a device that isn't there");
}
