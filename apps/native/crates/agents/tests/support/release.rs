//! What the release checks of both runtimes share (`claude_release.rs`,
//! `codex_release.rs`).
use super::Temp;
use pm_agents::Access;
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
        Access::Editor => (false, false),
        Access::Project => (true, false),
        Access::Computer => (true, true),
    }
}
