//! Project access on Linux: a command writes in the project and nowhere else.
//! Codex and Claude Code bring the sandbox that sees to it. This adds what it
//! needs here: that the system lets them make one (`ready`), and that no
//! program outside it writes for the command. Claude Code's refuses every local
//! socket by itself; Codex is told which (`codex`), and `enter` closes those
//! without a path. What runs outside the sandbox, because the person allowed it
//! or set it up (an MCP server), is as free as they are.
use crate::Provider;
use pm_environment::Landlock;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    fs::{self, FileType},
    io,
    os::unix::{
        fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Mutex,
};

const NO_SANDBOX: &str = "Agents can’t run commands here yet: this system doesn’t let them keep their changes to your project. Run install-desktop in Powermove’s folder: it says the command that changes this. Then send your request again.";

/// Whether an agent's sandbox stands on this system, found by trying: some
/// systems let only programs they know make one, and Claude Code makes one
/// more inside it. `vars` and `app` are what [`bubblewrap`] takes.
pub fn ready(provider: Provider, vars: &BTreeMap<String, String>, app: &Path) -> Result<(), String> {
    let installed = installed(vars);
    let plain = || installed.as_deref().is_some_and(|bwrap| holds(bwrap, &["true"]));
    if provider == Provider::Claude {
        let inner = ["unshare", "--map-root-user", "--mount", "true"];
        return match administrators().or(installed.clone()) {
            Some(bwrap) if holds(&bwrap, &inner) => Ok(()),
            _ if plain() => Err(crate::claude::REFUSED.into()),
            _ => Err(NO_SANDBOX.into()),
        };
    }
    // As the person has it first: what stops that, a command changes.
    if plain() && holds(&bubblewrap(&mut vars.clone(), app)?, &["true"]) {
        return Ok(());
    }
    Err(NO_SANDBOX.into())
}
fn holds(bwrap: &Path, inside: &[&str]) -> bool {
    static KNOWN: Mutex<BTreeSet<(PathBuf, String)>> = Mutex::new(BTreeSet::new());
    let tried = (bwrap.to_owned(), inside[0].to_owned());
    if KNOWN.lock().unwrap().contains(&tried) {
        return true;
    }
    let holds = Command::new(bwrap)
        .args(["--unshare-user", "--unshare-pid", "--unshare-net"])
        .args(["--ro-bind", "/", "/", "--dev", "/dev", "--proc", "/proc"])
        .args(inside)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success());
    // Only a yes is kept: the person may have just changed the system.
    if holds {
        KNOWN.lock().unwrap().insert(tried);
    }
    holds
}
/// The system's bubblewrap, as a program with these variables finds it.
fn installed(vars: &BTreeMap<String, String>) -> Option<PathBuf> {
    let ours = runtime().join(OURS);
    std::env::split_paths(vars.get("PATH")?)
        .filter(|folder| folder.is_absolute() && !folder.starts_with(&ours))
        .map(|folder| folder.join("bwrap"))
        .find(|file| file.metadata().is_ok_and(|it| it.is_file() && it.permissions().mode() & 0o111 != 0))
}
/// This person's sockets, and what else lives only while they are signed in.
fn runtime() -> PathBuf {
    // SAFETY: only asks who this is.
    format!("/run/user/{}", unsafe { libc::getuid() }).into()
}
/// In [`runtime`]: a folder for the `bwrap` of each Powermove that ran.
const OURS: &str = "powermove-sandbox";
/// What `app` is started with in place of bubblewrap: see [`enter`].
pub const ENTER: &str = "--sandboxed-command";

/// The bubblewrap Codex makes its sandbox with, which takes the first it finds
/// on `PATH`. Where the kernel can close sockets without a path, that is one of
/// ours, which does ([`enter`]). It lies where no command may write and no
/// project can be: Codex passes over one it doesn't trust, and would go on
/// without it.
pub fn bubblewrap(vars: &mut BTreeMap<String, String>, app: &Path) -> Result<PathBuf, String> {
    let bwrap = installed(vars).ok_or(NO_SANDBOX)?;
    if Landlock::version() < ABSTRACT_SOCKETS {
        return Ok(bwrap);
    }
    let quoted = |path: &Path| format!("'{}'", path.to_string_lossy().replace('\'', r"'\''"));
    let script = format!("#!/bin/sh\nexec {} {ENTER} \"$0\" {} \"$@\"\n", quoted(app), quoted(&bwrap));
    let folder = runtime().join(OURS).join(&format!("{:x}", Sha256::digest(&script))[..16]);
    if vars.get("TMPDIR").and_then(|tmp| fs::canonicalize(tmp).ok()).is_some_and(|tmp| folder.starts_with(tmp)) {
        return Err(format!("Agents can’t be kept to your project while TMPDIR is {}.", vars["TMPDIR"]));
    }
    let ours = folder.join("bwrap");
    let put = || {
        fs::DirBuilder::new().recursive(true).mode(0o700).create(&folder)?;
        if fs::read(&ours).is_ok_and(|there| there == script.as_bytes()) {
            return Ok(());
        }
        let new = folder.join(crate::runtime::unique());
        fs::write(&new, &script)?;
        fs::set_permissions(&new, fs::Permissions::from_mode(0o700))?;
        fs::rename(new, &ours)
    };
    put().map_err(|e: io::Error| format!("Agents can’t be kept to your project: {}: {e}", folder.display()))?;
    let path = vars.entry("PATH".into()).or_default();
    *path = format!("{}:{path}", folder.display());
    Ok(ours)
}
/// For the script `args` begin with: runs the bubblewrap they name next, and all
/// it starts, with only the sockets without a path that they make themselves.
/// Comes back only if it can't.
pub fn enter(mut args: impl Iterator<Item = OsString>) -> io::Error {
    let (Some(script), Some(bwrap)) = (args.next(), args.next()) else {
        return io::ErrorKind::InvalidInput.into();
    };
    let app = match crate::launch::program() {
        Ok(app) => app,
        Err(error) => return error,
    };
    if let Err(error) = let_go(&[Path::new(&script), &app]).and_then(|()| own_sockets()) {
        return error;
    }
    // The launcher's, in the Linux package, are this program's alone.
    let mut vars = BTreeMap::new();
    for name in crate::launch::LAUNCHERS {
        vars.extend(std::env::var(name).ok().map(|value| (name.to_owned(), value)));
    }
    crate::launch::without_launchers(&mut vars, app.parent().unwrap_or(Path::new("/")));
    let mut command = Command::new(bwrap);
    for name in crate::launch::LAUNCHERS {
        command.env_remove(name);
    }
    command.envs(vars).args(args).exec()
}
/// Keeps `files` from what this process runs next. `sh` can leave the script it
/// reads open, and who has it open can write in it, whatever is mounted over it.
fn let_go(files: &[&Path]) -> io::Result<()> {
    let which = |file: &Path| file.metadata().map(|it| (it.dev(), it.ino()));
    let files = files.iter().map(|file| which(file)).collect::<io::Result<Vec<_>>>()?;
    for open in fs::read_dir("/proc/self/fd")? {
        let open = open?;
        if which(&open.path()).is_ok_and(|it| files.contains(&it))
            && let Some(number) = open.file_name().to_str().and_then(|it| it.parse().ok())
            // SAFETY: a descriptor's own flag.
            && unsafe { libc::fcntl(number, libc::F_SETFD, libc::FD_CLOEXEC) } != 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}
fn own_sockets() -> io::Result<()> {
    // SAFETY: an option that takes numbers.
    if unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Landlock { scopes: Landlock::ABSTRACT_SOCKETS, ..Default::default() }.refuse()
}
/// The version of Landlock that can (Linux 6.12).
const ABSTRACT_SOCKETS: i64 = 6;

/// The bubblewrap this computer's administrator chose for Claude Code.
fn administrators() -> Option<PathBuf> {
    let folder = Path::new("/etc/claude-code");
    let mut files: Vec<_> = fs::read_dir(folder.join("managed-settings.d"))
        .into_iter()
        .flatten()
        .filter_map(|file| Some(file.ok()?.path()))
        .filter(|file| file.extension().is_some_and(|e| e == "json"))
        .collect();
    files.sort();
    files.insert(0, folder.join("managed-settings.json"));
    // The last to name it counts.
    files.iter().rev().find_map(|file| {
        let settings: Value = serde_json::from_slice(&fs::read(file).ok()?).ok()?;
        Some(settings["sandbox"]["bwrapPath"].as_str()?.into())
    })
}

/// What Codex's configuration adds for a run with `vars`: the sockets of
/// programs that run or write something when asked to (the session's and the
/// system's services, containers and virtual machines, terminals, the screen).
/// Everything else stays as readable as it is, the keys of ssh and gpg can
/// still be used, and the network is whole.
pub fn codex(vars: &BTreeMap<String, String>) -> Value {
    // SAFETY: only asks who this is.
    let me = unsafe { libc::getuid() };
    let mut runtimes = BTreeSet::from([runtime()]);
    runtimes.extend(vars.get("XDG_RUNTIME_DIR").map(PathBuf::from).filter(|it| it.is_absolute()));
    let home = Path::new(vars.get("HOME").map(String::as_str).unwrap_or_default());
    let mut closed: Vec<PathBuf> = [
        "/run/dbus/system_bus_socket",
        "/run/docker.sock",
        "/run/podman",
        "/run/libvirt",
        "/run/incus",
        "/var/lib/incus/unix.socket",
        "/var/snap/lxd/common/lxd/unix.socket",
        "/run/screen",
        "/run/screens",
        "/tmp/.X11-unix",
        "/tmp/.ICE-unix",
    ]
    .map(PathBuf::from)
    .into();
    for runtime in &runtimes {
        closed.extend(["bus", "systemd", "podman", "docker.sock"].map(|name| runtime.join(name)));
    }
    closed.extend(
        [
            ".docker/run/docker.sock",
            ".docker/desktop/docker.sock",
            ".rd/docker.sock",
            ".colima/default/docker.sock",
            ".lima/default/sock/docker.sock",
            ".screen",
        ]
        .map(|name| home.join(name)),
    );
    closed.extend(vars.get("SCREENDIR").map(PathBuf::from).filter(|it| it.is_absolute()));
    // Codex puts an empty file where a closed path in `/tmp` is missing, where
    // tmux then couldn't start. It makes the same folder itself.
    let terminals = Path::new(vars.get("TMUX_TMPDIR").map_or("/tmp", String::as_str))
        .join(format!("tmux-{me}"));
    let _ = fs::DirBuilder::new().mode(0o700).create(&terminals);
    closed.extend([terminals, format!("/tmp/zellij-{me}").into(), format!("/tmp/emacs{me}").into()]);
    closed.retain(|path| !path.starts_with("/tmp") || path.exists());

    // The first two hold files: other computers' and those another app was given.
    let mut kept: Vec<_> =
        runtimes.iter().flat_map(|it| ["gvfs", "doc", "gnupg"].map(|name| it.join(name))).collect();
    let mut named = Vec::new();
    for (name, value) in vars {
        // `unix:path=/a,guid=…`, `unix:///a`, `/a,1,0` and plain `/a`.
        let socket = value
            .split([',', ';', '='])
            .map(|part| Path::new(part.trim_start_matches("unix:").trim_start_matches("//")))
            .find(|part| part.is_absolute() && part.metadata().is_ok_and(|it| listens(&it.file_type())));
        match socket {
            Some(path) if name == "SSH_AUTH_SOCK" => kept.push(path.into()),
            Some(path) => named.push(path.into()),
            None => {}
        }
    }
    for runtime in &runtimes {
        listening(runtime, &kept, &mut named);
    }
    for path in named {
        // Codex can't close what is in a folder it closed.
        if !closed.iter().any(|folder| path.starts_with(folder)) {
            closed.push(path);
        }
    }
    let mut paths = json!({});
    for path in closed {
        // Nor a link, only what it leads to.
        let path = path.canonicalize().unwrap_or(path);
        paths[&*path.to_string_lossy()] = json!("deny");
    }
    json!({"permissions": {"powermove": {"filesystem": paths}}})
}
fn listens(file: &FileType) -> bool {
    file.is_socket() || file.is_fifo()
}
/// Adds to `found` what listens in `folder`, or the folder in it that holds
/// that, without what is `kept`.
fn listening(folder: &Path, kept: &[PathBuf], found: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let (path, Ok(file)) = (entry.path(), entry.file_type()) else {
            continue;
        };
        if kept.contains(&path) {
            continue;
        }
        // A link counts as the socket it leads to. A folder is looked into once.
        let file = match file.is_symlink().then(|| path.metadata()) {
            Some(Ok(target)) if listens(&target.file_type()) => target.file_type(),
            _ => file,
        };
        let mut inside = Vec::new();
        if file.is_dir() {
            listening(&path, kept, &mut inside);
        }
        if kept.iter().any(|kept| kept.starts_with(&path)) {
            found.append(&mut inside);
        } else if listens(&file) || !inside.is_empty() {
            found.push(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::{
        linux::net::SocketAddrExt,
        unix::net::{SocketAddr, UnixListener},
    };

    #[test]
    fn codex_finds_ours_first_which_runs_the_systems() {
        let was = BTreeMap::from([("PATH".to_owned(), "relative:/nowhere:/usr/bin:/bin".to_owned())]);
        let Some(theirs) = installed(&was) else {
            return eprintln!("not tried: no bubblewrap");
        };
        let mut vars = was.clone();
        let app = Path::new("/it's/powermove");
        let found = bubblewrap(&mut vars, app);
        if Landlock::version() < ABSTRACT_SOCKETS || !runtime().is_dir() {
            return assert_eq!(found.ok(), (vars == was && Landlock::version() < ABSTRACT_SOCKETS).then_some(theirs));
        }
        let ours = found.unwrap();
        assert_eq!(vars["PATH"], format!("{}:{}", ours.parent().unwrap().display(), was["PATH"]));
        let script = fs::read_to_string(&ours).unwrap();
        assert!(script.contains(&format!(r#"exec '/it'\''s/powermove' {ENTER} "$0" '{}' "#, theirs.display())), "{script}");
        // Again, from where the last run left off.
        assert_eq!(installed(&vars), Some(theirs));
        // A command could put another one there.
        vars.insert("TMPDIR".into(), runtime().display().to_string());
        assert!(bubblewrap(&mut vars, app).is_err());
    }

    #[test]
    fn codex_is_told_what_writes_for_others_and_keeps_the_keys() {
        let folder = std::env::temp_dir().join(crate::runtime::unique());
        std::fs::create_dir(&folder).unwrap();
        let at = |name: &str| folder.join(name).display().to_string();
        let _listening = ["docker", "tmux", "keys"].map(|n| UnixListener::bind(at(n)).unwrap());
        let vars = BTreeMap::from(
            [
                ("DOCKER_HOST", format!("unix://{}", at("docker"))),
                ("CONTAINER_HOST", "tcp://127.0.0.1:2375".into()),
                ("TMUX", format!("{},7,0", at("tmux"))),
                ("SSH_AUTH_SOCK", at("keys")),
                ("PATH", "/usr/bin:/bin".into()),
            ]
            .map(|(name, value)| (name.to_owned(), value)),
        );
        let told = codex(&vars);
        let paths = &told["permissions"]["powermove"]["filesystem"];
        assert_eq!(paths[at("docker")], "deny");
        assert_eq!(paths[at("tmux")], "deny");
        assert_eq!(paths[at("keys")], Value::Null);
        assert_eq!(paths["/run/dbus/system_bus_socket"], "deny");
        let mut found = Vec::new();
        std::fs::create_dir_all(folder.join("other/deep")).unwrap();
        let _more = UnixListener::bind(at("other/deep/socket")).unwrap();
        std::fs::write(at("ticket"), "").unwrap();
        listening(&folder, &[at("keys").into()], &mut found);
        found.sort();
        assert_eq!(found, [at("docker"), at("other"), at("tmux")].map(PathBuf::from));
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_command_has_no_script_of_ours_open() {
        use std::os::fd::AsRawFd;
        let at = |name: &str| std::env::temp_dir().join(format!("{}-{name}", crate::runtime::unique()));
        let (ours, other) = (at("ours"), at("other"));
        let open = [&ours, &other].map(|path| {
            fs::write(path, "").unwrap();
            // SAFETY: a copy of a descriptor, without its flag.
            unsafe { libc::dup(fs::File::open(path).unwrap().as_raw_fd()) }
        });
        let_go(&[&ours]).unwrap();
        // SAFETY: descriptors of this test.
        assert_eq!(open.map(|it| unsafe { libc::fcntl(it, libc::F_GETFD) }), [libc::FD_CLOEXEC, 0]);
        let_go(&[Path::new("/nowhere")]).unwrap_err();
        for (number, path) in open.into_iter().zip([ours, other]) {
            // SAFETY: as above.
            unsafe { libc::close(number) };
            fs::remove_file(path).unwrap();
        }
    }

    #[test]
    fn a_socket_without_a_path_is_its_own() {
        if Landlock::version() < ABSTRACT_SOCKETS {
            return eprintln!("not tried: this kernel can't");
        }
        let name = format!("pm-{}", crate::runtime::unique());
        let _listening =
            UnixListener::bind_addr(&SocketAddr::from_abstract_name(&name).unwrap()).unwrap();
        let script = format!(
            "import socket
s = socket.socket(socket.AF_UNIX); s.bind('\\0own-{name}'); s.listen()
socket.socket(socket.AF_UNIX).connect('\\0own-{name}')
socket.socket(socket.AF_UNIX).connect('\\0{name}')"
        );
        let run = |alone: bool| {
            let mut python = Command::new("python3");
            python.args(["-c", &script]);
            if alone {
                // SAFETY: only async-signal-safe calls.
                unsafe { python.pre_exec(own_sockets) };
            }
            let out = python.output().unwrap();
            (out.status.success(), String::from_utf8_lossy(&out.stderr).into_owned())
        };
        assert!(run(false).0);
        let (ended, why) = run(true);
        assert!(!ended && why.contains("line 4") && why.contains("PermissionError"), "{why}");
    }
}
