//! Stands in the renderer's two places in `tests/job.rs`, and does what the
//! job's manifest says: draw nothing much, or whatever a stranger who has
//! taken the renderer over would try. What it finds goes into the video, the
//! only thing that leaves. Called `pm-fetch`, it stands in the fetcher's place
//! and asks for the walls to be left untried.

#[cfg(target_os = "linux")]
fn main() {
    use std::fs::{self, File};
    use std::io::{Read, Write, stdout};
    use std::os::unix::fs::symlink;
    use std::path::Path;
    use std::process::{Command, exit};
    use std::time::Duration;

    const OUT: &str = "/out/video";
    let endless = || loop {
        std::thread::sleep(Duration::from_secs(1));
    };
    let say = |line: &str| {
        let _ = writeln!(stdout(), "{line}");
    };
    // Everything it was given besides the job.
    let given = || {
        let mut all = String::new();
        for (name, value) in std::env::vars() {
            all += &format!("{name}={value}\n");
        }
        for entry in fs::read_dir("/proc").into_iter().flatten().flatten() {
            for name in ["environ", "cmdline", "cgroup", "maps"] {
                let mut text = vec![];
                let _ = File::open(entry.path().join(name)).map(|f| f.take(1 << 16).read_to_end(&mut text));
                all += &String::from_utf8_lossy(&text);
            }
        }
        for n in 0..32 {
            all += &fs::read_link(format!("/proc/self/fd/{n}")).map_or(String::new(), |p| format!("{n} {p:?}\n"));
        }
        all
    };
    let called = |by: &str| std::env::args().next().is_some_and(|name| name.ends_with(by));
    if called("pm-fetch") {
        use pm_box::control::{SOCKET, receive, send};
        let asks = [
            ("room 1 1", "ready"),
            ("draw trial 1", "wall 7"),
            // What the try-out doesn't understand counts as reached.
            ("try nothing", "out 1 2"),
            ("draw trial 1", "wall 7"),
            ("try", "ready"),
            ("draw trial 1", "ready"),
        ];
        let answered = asks.iter().all(|(ask, answer)| {
            send(&SOCKET, ask, None).is_ok() && receive(&SOCKET).is_ok_and(|(line, _)| line == *answer)
        });
        exit(if answered { 0 } else { 1 });
    }
    let mode = fs::read_to_string("/in/manifest.json").unwrap_or_default();
    let mode = mode.lines().next().unwrap_or_default().to_owned();
    if called("pm-open") {
        match mode.as_str() {
            "opener dies" => exit(3),
            "opener eats" => loop {
                std::mem::forget(std::hint::black_box(vec![1u8; 64 << 20]));
            },
            _ => endless(),
        }
    }
    let film = |more: &[u8]| {
        let mut film = b"\0\0\0\x18ftypisom".to_vec();
        film.extend(more);
        fs::write(OUT, film).expect("room for it");
    };
    let good = |more: &[u8]| {
        say("frames 10");
        for n in 1..=10 {
            say(&format!("drawn {n}"));
        }
        say("checked 10");
        film(more);
        say("finished 1 10 0 0 0");
    };
    match mode.as_str() {
        "good" => good(b"a film"),
        "slow" => {
            say("frames 10");
            std::thread::sleep(Duration::from_secs(1));
            good(b"a film");
        }
        "looks around" => good(given().as_bytes()),
        "stops" => {
            say("frames 100\ndrawn 19\nstopped 22 19 0123456789abcdef 0123456789abcdef -");
            exit(1);
        }
        "no room" => {
            say("frames 100\nstopped 45 - - - -");
            exit(1);
        }
        "no memory" => {
            say("frames 100\nstopped 46 - - - -");
            exit(1);
        }
        "talks" => {
            let noise = vec![b'x'; 1 << 20];
            for _ in 0..200 {
                let _ = stdout().write_all(&noise);
            }
            say("\nframes 10\nframes 99999999\ndrawn 7\ndrawn -1\nstopped 999 1 - - -\nstop everything\n{\"reason\":\"walls\"}");
            let _ = stdout().write_all(b"\0\xff\n\r\nPOST /v2/machine/finish HTTP/1.1\r\n\r\n");
            good(b"a film");
        }
        "no video" => say("finished 1 1 1 1 1"),
        "link" => symlink("/in/manifest.json", OUT).expect("a link"),
        "link out" => symlink("/run/powermove/in/manifest.json", OUT).expect("a link"),
        "folder" => fs::create_dir(OUT).expect("a folder"),
        "two names" => {
            film(b"a film");
            if fs::hard_link(OUT, "/out/other").is_err() {
                exit(9);
            }
        }
        "too large" => {
            let mut file = File::create(OUT).expect("room to begin");
            let zeros = vec![0; 1 << 20];
            while file.write_all(&zeros).is_ok() {}
        }
        "hollow" => {
            let file = File::create(OUT).expect("room to begin");
            let _ = file.set_len(1 << 40);
        }
        "fills" => {
            let zeros = vec![0; 1 << 20];
            for n in 0..100_000 {
                let full = |folder: &str| {
                    let file = File::create(format!("{folder}/{n}"));
                    file.map_or(true, |mut file| (0..64).any(|_| file.write_all(&zeros).is_err()))
                };
                if full("/tmp") & full("/out") {
                    exit(7);
                }
            }
        }
        "eats" => loop {
            std::mem::forget(std::hint::black_box(vec![1u8; 64 << 20]));
        },
        "multiplies" => {
            if Command::new("/bin/pm-movie").spawn().is_ok() {
                good(b"another process");
            }
            let mut n = 0;
            while std::thread::Builder::new().stack_size(1 << 16).spawn(endless).is_ok() {
                n += 1;
            }
            good(if n < 2000 { b"threads end" } else { b"no end" });
        }
        "stays" | "opener dies" | "opener eats" => {
            let _ = stdout().flush();
            endless();
        }
        "crashes" => std::process::abort(),
        _ => {
            assert!(Path::new("/in").exists());
            exit(2)
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn main() {}
