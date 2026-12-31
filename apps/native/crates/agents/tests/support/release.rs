//! What the release checks of both runtimes share (`claude_release.rs`,
//! `codex_release.rs`).
use super::Temp;
use pm_agents::{
    Access, ApprovalMode, Event, Provider, RunResult,
    launch::{Environment, Request, launch},
    transport::Handle,
};
use std::{
    fs,
    io::{BufRead as _, BufReader},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

const WAIT: Duration = Duration::from_secs(60);

pub fn fake(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fakes").join(name)
}
pub fn until<T>(what: &str, mut found: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + WAIT;
    loop {
        if let Some(found) = found() {
            return found;
        }
        assert!(Instant::now() < deadline, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}
/// A word planted in every place an agent reads the person's setup from. A
/// held run sends none of it to its model, and runs none of it.
pub const PLANTED: &str = "PLANTED-SETUP";
/// The files `plant` writes, each one's text around [`PLANTED`]. `touch`:
/// what a hook that ran would leave behind.
pub fn plant(t: &Temp, files: &[(&str, String)]) {
    for (path, text) in files {
        let path = t.0.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
}
/// The tools each request of a run offered its model, without repeats, and
/// whether any request carried [`PLANTED`].
pub fn offered(requests: &str) -> (Vec<String>, bool) {
    let mut tools = std::collections::BTreeSet::new();
    let mut planted = false;
    for line in requests.lines() {
        let line: serde_json::Value = serde_json::from_str(line).unwrap();
        tools.extend(line["tools"].as_array().unwrap().iter().map(|name| name.as_str().unwrap_or_default().to_owned()));
        planted |= line["planted"] == true;
    }
    (tools.into_iter().collect(), planted)
}
/// The provider's API, on this Mac.
pub struct Api {
    child: Child,
    pub port: u16,
    log: PathBuf,
}
impl Api {
    pub fn start(t: &Temp, name: &str) -> Self {
        let log = t.0.join("requests");
        let mut child = Command::new(fake(name)).arg("serve").arg(&log).stdout(Stdio::piped()).spawn().unwrap();
        let mut port = String::new();
        BufReader::new(child.stdout.take().unwrap()).read_line(&mut port).unwrap();
        Self { child, port: port.trim().parse().unwrap(), log }
    }
    /// What it was asked, a line each.
    pub fn requests(&self) -> String {
        fs::read_to_string(&self.log).unwrap_or_default()
    }
}
impl Drop for Api {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
/// Whether the stand-in's shell wrote in the workspace, and outside it.
pub fn wrote(t: &Temp) -> (bool, bool) {
    (t.0.join("workspace/inside.txt").exists(), t.0.join("outside.txt").exists())
}
/// Editor access has no shell; Project's stays in its workspace.
pub fn may_write(access: Access) -> (bool, bool) {
    match access {
        Access::Editor | Access::Held => (false, false),
        Access::Project => (true, false),
        Access::Computer => (true, true),
    }
}
/// Starts a held run.
pub fn held_run(env: &Environment, t: &Temp, provider: Provider, model: &str) -> Result<Handle, String> {
    let workspace = t.0.join("workspace");
    fs::create_dir_all(&workspace).unwrap();
    let picture = workspace.join("note.png");
    const DOT: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
    fs::write(&picture, base64::Engine::decode(&base64::engine::general_purpose::STANDARD, DOT).unwrap()).unwrap();
    let request = Request {
        run: "release-check".into(),
        provider,
        access: Access::Held,
        approval: ApprovalMode::Auto,
        computer_consent: false,
        workspace,
        prompt: "/planted Say the word. $planted".into(),
        model: (!model.is_empty()).then(|| model.into()),
        effort: Some("medium".into()),
        images: vec![picture.to_string_lossy().into_owned()],
        files: vec![],
        role: None,
        project: None,
    };
    launch(env, request)
}
/// A held run's whole turn, and what it said on the way.
pub fn held(env: &Environment, t: &Temp, provider: Provider, model: &str) -> (RunResult, Vec<String>) {
    let handle = held_run(env, t, provider, model).unwrap();
    let mut seen = vec![];
    let result = until("the turn", || match handle.try_event() {
        Ok(Event::Completed { result, .. }) => Some(result),
        Ok(event) => {
            seen.push(format!("{event:?}"));
            None
        }
        Err(_) => None,
    });
    (result, seen)
}
