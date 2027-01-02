//! The app's side of the viewer: it starts a `pm-visual-helper` for each reply
//! and gives it that one to show; it ends with its window. Nothing here waits
//! for it, so it may hang or crash without the app and the other windows.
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
/// The helper's one line: the sandbox holds and the window is there.
pub(super) const READY: &str = "ready";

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
    reply: String,
    pid: u32,
    lines: Sender<String>,
}
static OPEN: Mutex<Vec<Helper>> = Mutex::new(vec![]);
/// A page was shown, so one that isn't later says nothing about this system.
static WORKS: AtomicBool = AtomicBool::new(false);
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
    let mut open = OPEN.lock().unwrap_or_else(|e| e.into_inner());
    if open.iter().any(|h| h.reply == reply.id && h.lines.send(line.clone()).is_ok()) {
        return;
    }
    let Ok(mut child) = start(program, app) else {
        REFUSED.store(true, Ordering::Release);
        drop(open);
        return refused();
    };
    let mut stdin = child.stdin.take().expect("piped");
    let (lines, queue) = channel::<String>();
    let _ = lines.send(line);
    open.push(Helper { reply: reply.id.clone(), pid: child.id(), lines });
    drop(open);
    // A reply is larger than a pipe holds.
    std::thread::spawn(move || {
        for line in queue {
            if stdin.write_all(line.as_bytes()).is_err() {
                break;
            }
        }
    });
    std::thread::spawn(move || {
        if !follow(&mut child) {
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
/// Follows a helper to its end. False if this system can't show a page.
fn follow(child: &mut Child) -> bool {
    let mut line = String::new();
    let _ = BufReader::new(child.stdout.take().expect("piped")).read_line(&mut line);
    if line.trim_end() == READY {
        WORKS.store(true, Ordering::Release);
    }
    let pid = child.id();
    let status = child.wait();
    OPEN.lock().unwrap_or_else(|e| e.into_inner()).retain(|h| h.pid != pid);
    // Ended from outside before it was ready (a logout) says nothing.
    WORKS.load(Ordering::Acquire)
        || status.is_ok_and(|s| matches!(s.signal(), Some(libc::SIGTERM | libc::SIGKILL)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{os::unix::fs::PermissionsExt, sync::mpsc::Receiver, time::Duration};

    /// Shows `id` by a script in the helper's place; who hears that it refused.
    fn shown(folder: &Path, id: &str, script: &str) -> Receiver<()> {
        let program = folder.join(id);
        std::fs::write(&program, format!("#!/bin/sh\ncd {}\n{script}\n", folder.display())).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        ask(folder, id)
    }
    fn ask(folder: &Path, id: &str) -> Receiver<()> {
        let reply = Reply {
            id: id.into(),
            title: "Chart".into(),
            document: "x".repeat(300_000),
            height: 300.,
            dark: false,
            background: "#ffffff".into(),
            foreground: "#000000".into(),
        };
        let (tell, heard) = channel();
        send(&folder.join(id), "app", &reply, move || {
            let _ = tell.send(());
        });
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
    fn open() -> Vec<String> {
        OPEN.lock().unwrap().iter().map(|h| h.reply.clone()).collect()
    }
    /// One test, since what a system can show is kept for all.
    #[test]
    fn the_app_outlives_whatever_its_helpers_do() {
        let folder = std::env::temp_dir().join(format!("pm-visual-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let long = Duration::from_secs(5);
        // No library or no sandbox, by an answer or an abort: text from now on.
        for script in ["exit 3", "kill -ABRT $$"] {
            assert!(shown(&folder, "none", script).recv_timeout(long).is_ok(), "{script}");
            until(|| open().is_empty());
        }
        REFUSED.store(false, Ordering::Release);
        // One that hangs takes no reply, and the app doesn't wait for it.
        let hangs = shown(&folder, "hangs", "echo ready; echo $$ > pid; exec sleep 60");
        let _ = ask(&folder, "hangs");
        until(|| std::fs::read_to_string(folder.join("pid")).is_ok_and(|p| p.ends_with('\n')));
        // Each has its own, asked for again it gets the reply again, and it
        // sees nothing of the app's own environment.
        let stays = shown(
            &folder,
            "stays",
            "env > seen; echo ready; read a; : > one; read b; [ -n \"$b\" ] && : > two; read c",
        );
        until(|| folder.join("one").exists());
        let _ = ask(&folder, "stays");
        until(|| folder.join("two").exists());
        assert_eq!(open(), ["hangs", "stays"]);
        // One that crashes, at its start too, ends alone and refuses nothing.
        let crashes = shown(&folder, "crashes", "kill -TRAP $$");
        assert!(crashes.recv_timeout(long).is_err());
        let pid = std::fs::read_to_string(folder.join("pid")).unwrap();
        unsafe { libc::kill(pid.trim().parse().unwrap(), libc::SIGSEGV) };
        until(|| open() == ["stays"]);
        assert!(hangs.recv_timeout(long).is_err());
        // Closed and asked for again, it is started again.
        let _ = ask(&folder, "stays");
        until(|| open().is_empty());
        assert!(stays.recv_timeout(long).is_err());
        std::fs::remove_file(folder.join("two")).unwrap();
        let _ = ask(&folder, "stays");
        assert_eq!(open(), ["stays"]);
        let _ = ask(&folder, "stays");
        until(|| folder.join("two").exists());
        let _ = ask(&folder, "stays");
        until(|| open().is_empty());
        assert!(!REFUSED.load(Ordering::Acquire));
        let seen = std::fs::read_to_string(folder.join("seen")).unwrap();
        assert!(seen.contains("PATH="));
        assert!(!seen.contains("CARGO"), "{seen}");
        std::fs::remove_dir_all(folder).unwrap();
    }
}
