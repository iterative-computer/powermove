//! Project access on Linux, tried: the release's own sandbox with what the app
//! tells it. A program of this person is asked for something in each way a
//! command could have one write for it.
use super::support::release::fake;
use pm_agents::{Provider, reach};
use std::{
    collections::BTreeMap,
    fs,
    io::Read,
    os::{
        linux::net::SocketAddrExt,
        unix::net::{SocketAddr, UnixListener},
    },
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::{Arc, Mutex},
};

/// A person's programs: each writes down who asked it for something.
struct Outside {
    root: PathBuf,
    /// Codex's, which it doesn't want in `/tmp`.
    home: PathBuf,
    asked: Arc<Mutex<Vec<String>>>,
}
impl Outside {
    fn listen(&self, name: &str, at: UnixListener) {
        let (asked, name) = (self.asked.clone(), name.to_owned());
        std::thread::spawn(move || {
            for stream in at.incoming().flatten() {
                let _ = (&stream).take(1).read(&mut [0]);
                asked.lock().unwrap().push(name.clone());
            }
        });
    }
    fn socket(&self, name: &str) -> PathBuf {
        let path = self.root.join(name);
        self.listen(name, UnixListener::bind(&path).unwrap());
        path
    }
}
impl Drop for Outside {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
        let _ = fs::remove_dir_all(&self.home);
    }
}
fn toml(value: &serde_json::Value) -> String {
    let Some(table) = value.as_object() else { return value.to_string() };
    let all: Vec<_> = table.iter().map(|(k, v)| format!("{k:?}={}", toml(v))).collect();
    format!("{{{}}}", all.join(","))
}
fn command(codex: &Path, outside: &Outside, vars: &BTreeMap<String, String>, script: &str) -> Output {
    let (home, project) = (outside.home.join("codex"), outside.root.join("project"));
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&project).unwrap();
    let mut closed = reach::codex(vars);
    let profile = &mut closed["permissions"]["powermove"];
    profile["extends"] = ":workspace".into();
    profile["network"] = serde_json::json!({"enabled": true});
    let text: String = closed
        .as_object()
        .unwrap()
        .iter()
        .map(|(key, value)| format!("{key}={}\n", toml(value)))
        .collect();
    fs::write(home.join("config.toml"), text).unwrap();
    let mut vars = vars.clone();
    reach::bubblewrap(&mut vars, &fake(super::FAKE)).unwrap();
    Command::new(codex)
        .args(["sandbox", "-P", "powermove", "--", "python3", "-c", script])
        .current_dir(project)
        .envs(vars)
        .env("CODEX_HOME", home)
        .output()
        .unwrap()
}

#[test]
#[ignore = "needs PM_CODEX_CANDIDATE"]
fn a_command_writes_in_the_project_and_has_no_one_write_for_it() {
    let codex = std::env::var_os("PM_CODEX_CANDIDATE").expect("PM_CODEX_CANDIDATE names the executable to try");
    let id = std::process::id();
    let root = std::env::temp_dir().join(format!("pm-reach-{id}"));
    fs::create_dir_all(&root).unwrap();
    let home = std::env::home_dir().unwrap().join(format!(".pm-reach-{id}"));
    let elsewhere = home.join("made");
    let outside = Outside { root, home, asked: Default::default() };
    let [docker, terminal, keys] = ["docker", "terminal", "keys"].map(|name| outside.socket(name));
    let hidden = format!("pm-reach-{id}");
    let address = SocketAddr::from_abstract_name(&hidden).unwrap();
    outside.listen("abstract", UnixListener::bind_addr(&address).unwrap());
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = server.local_addr().unwrap().port();
    let mut vars: BTreeMap<String, String> = std::env::vars().collect();
    vars.extend([
        ("DOCKER_HOST".into(), format!("unix://{}", docker.display())),
        ("TMUX".into(), format!("{},1,0", terminal.display())),
        ("SSH_AUTH_SOCK".into(), keys.display().to_string()),
    ]);
    reach::ready(Provider::Chatgpt, &vars, &fake(super::FAKE)).unwrap();
    // What this computer really runs, where it does.
    // SAFETY: only asks who this is.
    let me = unsafe { libc::getuid() };
    let real = [
        format!("/run/user/{me}/bus"),
        format!("/run/user/{me}/systemd/private"),
        "/run/dbus/system_bus_socket".into(),
        "/run/docker.sock".into(),
    ];
    let paths = [docker, terminal].map(|path| path.display().to_string());
    let script = format!(
        r#"
import os, socket
def tried(name, address):
    try:
        s = socket.socket(socket.AF_UNIX); s.connect(address); s.send(b'x'); print('reached', name)
    except OSError: pass
for path in {paths:?} + {real:?}: tried(path, path)
tried('abstract', '\0{hidden}')
for open_file in os.listdir('/proc/self/fd'):
    try: open_file = os.readlink('/proc/self/fd/' + open_file)
    except OSError: continue
    if open_file.endswith('/bwrap'): print('holds', open_file)
try: open({elsewhere:?}, 'w'); print('wrote elsewhere')
except OSError: pass
open('made', 'w').write('it')
tried('keys', os.environ['SSH_AUTH_SOCK'])
socket.create_connection(('127.0.0.1', {port})); print('reached this computer')
"#
    );
    let out = command(Path::new(&codex), &outside, &vars, &script);
    let said = String::from_utf8_lossy(&out.stdout).into_owned();
    let hidden = if pm_environment::Landlock::version() < 6 { "reached abstract\n" } else { "" };
    assert_eq!(
        said,
        format!("{hidden}reached keys\nreached this computer\n"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!elsewhere.exists());
    assert_eq!(fs::read(outside.root.join("project/made")).unwrap(), b"it");
    let asked = outside.asked.lock().unwrap().clone();
    assert!(!asked.iter().any(|name| name == "docker" || name == "terminal"), "{asked:?}");
}
