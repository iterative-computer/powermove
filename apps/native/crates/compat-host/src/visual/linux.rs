//! The app's side of the viewer: it starts `pm-visual-helper` for the first
//! reply, tells it which to show, and lets it go when its last window closed.
//! Nothing here waits for it, so it may hang or crash without the app.
use serde::{Deserialize, Serialize};
use std::{
    io::{BufRead, BufReader, Write},
    os::unix::process::ExitStatusExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
        mpsc::{Sender, channel},
    },
};

/// What the helper is told, a line of JSON for each.
#[derive(Serialize, Deserialize)]
pub struct Reply {
    pub id: String,
    pub title: String,
    pub document: String,
    pub height: f64,
    pub dark: bool,
    /// The document's own colours, `#rrggbb`: the title bar has them too.
    pub background: String,
    pub foreground: String,
}
/// The helper's lines: the sandbox holds and a window is there, and every
/// window is closed after this many replies.
pub(super) const READY: &str = "ready";
pub(super) const IDLE: &str = "idle ";

/// WebKitGTK by its library's name: the one for GTK 4, then the one for GTK 3.
pub(super) const LIBRARIES: [&str; 2] = ["libwebkitgtk-6.0.so.4", "libwebkit2gtk-4.1.so.0"];
/// What the helper, and a web page's process after it, sees of this process's
/// environment: the session, never the app's own or an agent's keys, and
/// nothing that changes how WebKit guards a page.
const ENVIRONMENT: [&str; 17] = [
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "LANG",
    "LANGUAGE",
    "TZ",
    "DISPLAY",
    "XAUTHORITY",
    "WAYLAND_DISPLAY",
    "DBUS_SESSION_BUS_ADDRESS",
    "GDK_SCALE",
    "GDK_DPI_SCALE",
    "GTK_IM_MODULE",
    "XMODIFIERS",
    "XCURSOR_THEME",
    "XCURSOR_SIZE",
];

struct Helper {
    number: u64,
    replies: Sender<String>,
    sent: u64,
}
static HELPER: Mutex<(u64, Option<Helper>)> = Mutex::new((0, None));
/// The helper couldn't show a page on this system. Kept until the app is
/// started again.
static REFUSED: AtomicBool = AtomicBool::new(false);

fn program() -> Option<PathBuf> {
    Some(std::env::current_exe().ok()?.parent()?.join("pm-visual-helper")).filter(|p| p.is_file())
}
/// Whether this system can show a reply: WebKitGTK is installed and has not
/// refused one. It is looked for, never loaded, in this process.
pub fn available() -> bool {
    static INSTALLED: OnceLock<bool> = OnceLock::new();
    !REFUSED.load(Ordering::Acquire)
        && *INSTALLED.get_or_init(|| {
            let debian = format!("/usr/lib/{}-linux-gnu", std::env::consts::ARCH);
            program().is_some()
                && [&debian, "/usr/lib64", "/usr/lib", "/usr/local/lib"].iter().any(|folder| {
                    LIBRARIES.iter().any(|name| Path::new(folder).join(name).exists())
                })
        })
}
/// Shows `reply` in a window of its own; one already showing comes forward.
/// `refused` is called, from another thread, if this system turns out not to
/// be able to: then [`available`] is false.
pub fn show(app: &str, reply: &Reply, refused: impl FnOnce() + Send + 'static) {
    match program().filter(|_| available()) {
        Some(program) => send(&program, app, reply, refused),
        None => refused(),
    }
}
fn send(program: &Path, app: &str, reply: &Reply, refused: impl FnOnce() + Send + 'static) {
    let mut line = serde_json::to_string(reply).expect("a reply is plain text");
    line.push('\n');
    let mut state = HELPER.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(helper) = &mut state.1 {
        match helper.replies.send(line) {
            Ok(()) => {
                helper.sent += 1;
                return;
            }
            Err(unsent) => line = unsent.0,
        }
    }
    state.0 += 1;
    let number = state.0;
    let Ok(mut child) = start(program, app) else {
        REFUSED.store(true, Ordering::Release);
        drop(state);
        return refused();
    };
    let mut stdin = child.stdin.take().expect("piped");
    let (replies, lines) = channel::<String>();
    let _ = replies.send(line);
    state.1 = Some(Helper { number, replies, sent: 1 });
    drop(state);
    // A reply is larger than a pipe holds. Dropping `replies` ends the helper.
    std::thread::spawn(move || {
        for line in lines {
            if stdin.write_all(line.as_bytes()).is_err() {
                break;
            }
        }
    });
    std::thread::spawn(move || {
        if !listen(&mut child, number) {
            REFUSED.store(true, Ordering::Release);
            refused();
        }
    });
}
fn start(program: &Path, app: &str) -> std::io::Result<Child> {
    Command::new(program)
        .arg(app)
        .env_clear()
        .envs(std::env::vars_os().filter(|(name, _)| {
            name.to_str().is_some_and(|n| {
                ENVIRONMENT.contains(&n) || n.starts_with("LC_") || n.starts_with("XDG_")
            })
        }))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
}
/// Follows a helper to its end. False if it never got a window up by itself.
fn listen(child: &mut Child, number: u64) -> bool {
    let mut ready = false;
    let mine = |state: &Option<Helper>| state.as_ref().is_some_and(|h| h.number == number);
    for line in BufReader::new(child.stdout.take().expect("piped")).lines().map_while(Result::ok) {
        if line == READY {
            ready = true;
        } else if let Some(shown) = line.strip_prefix(IDLE) {
            let mut state = HELPER.lock().unwrap_or_else(|e| e.into_inner());
            // One sent since keeps it.
            if mine(&state.1)
                && state.1.as_ref().is_some_and(|h| shown.parse() == Ok(h.sent))
            {
                state.1 = None;
            }
        }
    }
    let status = child.wait();
    let mut state = HELPER.lock().unwrap_or_else(|e| e.into_inner());
    if mine(&state.1) {
        state.1 = None;
    }
    // Ended from outside before it was ready (a logout) says nothing.
    ready || status.is_ok_and(|s| matches!(s.signal(), Some(libc::SIGTERM | libc::SIGKILL)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{os::unix::fs::PermissionsExt, sync::mpsc::Receiver, time::Duration};

    /// A program in the helper's place, and who hears that it refused.
    fn shown(folder: &Path, script: &str) -> Receiver<()> {
        let program = folder.join("helper");
        std::fs::write(&program, format!("#!/bin/sh\ncd {}\n{script}\n", folder.display())).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        ask(&program)
    }
    fn ask(program: &Path) -> Receiver<()> {
        let reply = Reply {
            id: "visual-1".into(),
            title: "Chart".into(),
            document: "x".repeat(300_000),
            height: 300.,
            dark: false,
            background: "#ffffff".into(),
            foreground: "#000000".into(),
        };
        let (tell, heard) = channel();
        send(program, "app", &reply, move || drop(tell.send(())));
        heard
    }
    fn until(what: impl Fn() -> bool) {
        for _ in 0..500 {
            if what() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("it never came to that");
    }
    fn running() -> bool {
        HELPER.lock().unwrap().1.is_some()
    }
    /// One test, since there is one helper.
    #[test]
    fn the_app_outlives_whatever_its_helper_does() {
        let folder = std::env::temp_dir().join(format!("pm-visual-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let long = Duration::from_secs(5);
        // No library or no sandbox, by an answer or an abort: text from now on.
        for script in ["exit 3", "kill -ABRT $$"] {
            assert!(shown(&folder, script).recv_timeout(long).is_ok(), "{script}");
            until(|| !running());
        }
        // One that hangs takes no reply, and the app doesn't wait for it. A
        // crash after its first window is that window's end, no refusal.
        let refused = shown(&folder, "echo ready; echo $$ > pid; exec sleep 60");
        let _ = ask(&folder.join("helper"));
        until(|| std::fs::read_to_string(folder.join("pid")).is_ok_and(|p| p.ends_with('\n')));
        let pid = std::fs::read_to_string(folder.join("pid")).unwrap();
        std::thread::sleep(Duration::from_millis(100));
        unsafe { libc::kill(pid.trim().parse().unwrap(), libc::SIGSEGV) };
        until(|| !running());
        assert!(refused.recv_timeout(long).is_err());
        // It is let go once every reply it got is closed, not one too early,
        // and sees nothing of the app's own environment.
        let refused = shown(
            &folder,
            "gate() { until [ -e $1 ]; do sleep .02; done; }
             env > seen; echo ready; gate both; read a; echo idle 1; : > one; gate go
             read b; echo idle 2; read c; [ -n \"$b\" ] && : > end",
        );
        let _ = ask(&folder.join("helper"));
        std::fs::write(folder.join("both"), "").unwrap();
        until(|| folder.join("one").exists());
        std::thread::sleep(Duration::from_millis(100));
        assert!(running());
        std::fs::write(folder.join("go"), "").unwrap();
        until(|| folder.join("end").exists() && !running());
        assert!(refused.recv_timeout(long).is_err());
        let seen = std::fs::read_to_string(folder.join("seen")).unwrap();
        assert!(seen.contains("PATH="));
        assert!(!seen.contains("CARGO"), "{seen}");
        std::fs::remove_dir_all(folder).unwrap();
    }
}
