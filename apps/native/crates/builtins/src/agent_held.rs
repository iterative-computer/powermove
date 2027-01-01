//! Runs held to one project ([`Access::Held`]): which agents of this Mac can
//! have one, and starting it. Such a run belongs to no thread: nothing of it
//! is in a conversation, before or after.
use crate::{Builtins, LockShared as _, agent_host};
use pm_agents::{
    Access, ApprovalMode, Event, Provider, RunResult,
    launch::{self, Asked, Environment, LaunchContext, Request},
    transport::{Action, Handle},
};
use std::path::{Path, PathBuf};

/// Those Powermove holds to it by what it proved of each. A local or an API
/// model isn't among them.
const AGENTS: [(Provider, &str); 3] =
    [(Provider::Aero, "Aero"), (Provider::Claude, "Claude Code"), (Provider::Chatgpt, "Codex")];

impl Builtins {
    /// The agents a held run can be started with now, the one the person
    /// works with first.
    pub fn held_agents(&self) -> Vec<(Provider, &'static str)> {
        let mut agents = AGENTS.to_vec();
        agents.retain(|(provider, _)| self.broker.agent.available(*provider));
        let used = self.used_agent().map(|(provider, ..)| provider);
        agents.sort_by_key(|(provider, _)| Some(*provider) != used);
        agents
    }
    /// The open thread's provider, model and effort, or the provider a new
    /// one would have.
    fn used_agent(&self) -> Option<(Provider, String, String)> {
        if let Ok((agent, _)) = self.agent_state() {
            let state = agent.shared();
            let id = state.panel.active_id().to_owned();
            if let Ok(session) = state.panel.session(&id) {
                let settings = &session.settings;
                return Some((settings.provider, settings.model.clone(), settings.effort.clone()));
            }
        }
        let state = self.broker.kernel.state();
        let provider = agent_host::default_provider(
            state.settings.get("agentProvider").and_then(|v| v.as_str()),
            self.broker.agent.offers_aero(),
            self.broker.agent.signed_in(Provider::Chatgpt),
            self.broker.agent.signed_in(Provider::Claude),
        )?;
        Some((provider, String::new(), String::new()))
    }
    /// What starts held runs with `provider`: on the model the person has it
    /// on, else its own first.
    pub fn held_starter(&self, provider: Provider) -> Result<Starter, String> {
        if !AGENTS.iter().any(|(one, _)| *one == provider) {
            return Err(launch::CLOSED.into());
        }
        let (state, why) = self.broker.agent.connection(provider);
        if state != "connected" {
            return Err(if why.is_empty() { "The agent isn’t connected yet.".into() } else { why });
        }
        let catalog = self.broker.agent.catalog(provider);
        let used = self.used_agent().filter(|(one, ..)| *one == provider);
        let (_, model, effort) = used.unwrap_or((provider, String::new(), String::new()));
        let effort = catalog.resolve_effort(&model, &effort);
        let model = catalog.resolve(&model).to_owned();
        Ok(Starter {
            environment: self.broker.agent.environment().ok_or("The agents aren’t ready yet.")?,
            provider,
            model: Some(model).filter(|model| !model.is_empty()),
            effort: Some(effort).filter(|effort| !effort.is_empty()),
        })
    }
}

/// Starts runs with one agent, from any thread.
#[derive(Clone)]
pub struct Starter {
    environment: Environment,
    provider: Provider,
    model: Option<String>,
    effort: Option<String>,
}
impl Starter {
    pub fn new(environment: Environment, provider: Provider, model: Option<String>, effort: Option<String>) -> Self {
        Self { environment, provider, model, effort }
    }
    pub fn provider(&self) -> Provider {
        self.provider
    }
    /// Starts run `run`, which can do nothing outside `project` (a kernel
    /// session). `pictures` are shown to it, `time` is where it looks first.
    pub fn start(&self, run: &str, project: &str, prompt: &str, pictures: &[Vec<u8>], time: f64) -> Result<Run, String> {
        let folder = Folder::new(&self.environment.profile, project, run).map_err(|e| format!("The run’s folder couldn’t be made: {e}"))?;
        let mut images = vec![];
        for (at, picture) in pictures.iter().enumerate() {
            let kind = if picture.starts_with(&[0xff, 0xd8]) { "jpg" } else { "png" };
            let file = folder.workspace.join(format!("note-{}.{kind}", at + 1));
            std::fs::write(&file, picture).map_err(|e| format!("The note’s picture couldn’t be written: {e}"))?;
            images.push(file.to_string_lossy().into_owned());
        }
        let request = Request {
            run: run.into(),
            prompt: prompt.into(),
            provider: self.provider,
            model: self.model.clone(),
            effort: self.effort.clone(),
            access: Access::Held,
            approval: ApprovalMode::Auto,
            computer_consent: false,
            workspace: folder.workspace.clone(),
            images,
            files: vec![],
            role: None,
            project: Some(project.into()),
        };
        let asked = Some(Asked::new(project, time, vec![], None));
        let context = LaunchContext { asked, ..Default::default() };
        let handle = launch::launch_prepared(&self.environment, request, None, context)?;
        Ok(Run { id: run.into(), handle: Some(handle), _folder: folder })
    }
}

/// A run under way. Dropped, it is stopped and its files are gone.
pub struct Run {
    id: String,
    handle: Option<Handle>,
    _folder: Folder,
}
impl Run {
    /// How it ended, once it has. `heard` is told what it does meanwhile.
    pub fn ended(&self, mut heard: impl FnMut(&Event)) -> Option<Result<String, String>> {
        let handle = self.handle.as_ref()?;
        loop {
            let event = match handle.try_event() {
                Ok(event) => event,
                Err(std::sync::mpsc::TryRecvError::Empty) => return None,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => return Some(Err("The agent stopped unexpectedly.".into())),
            };
            heard(&event);
            match event {
                Event::Completed { result: RunResult::Success { text, .. }, .. } => return Some(Ok(text)),
                Event::Completed { result: RunResult::Failure { error, .. }, .. } | Event::Stopped(error) => return Some(Err(error)),
                _ => {}
            }
        }
    }
    pub fn stop(&self) {
        if let Some(handle) = &self.handle {
            let _ = handle.send(Action::Cancel(self.id.clone()));
        }
    }
}
impl Drop for Run {
    fn drop(&mut self) {
        // The process goes before its files do.
        drop(self.handle.take());
    }
}

/// Where a run's own files are, its picture of a watcher's note among them:
/// a folder of its own, and Aero's journal of it.
struct Folder {
    root: PathBuf,
    workspace: PathBuf,
    journal: PathBuf,
}
impl Folder {
    fn new(profile: &Path, project: &str, run: &str) -> std::io::Result<Self> {
        let all = profile.join("held-runs");
        static SWEPT: std::sync::Once = std::sync::Once::new();
        SWEPT.call_once(|| sweep(profile, &all));
        let root = all.join(pm_agents::workspace::safe_component(run));
        let workspace = root.join("workspace");
        std::fs::create_dir_all(&workspace)?;
        let (id, journal) = launch::aero_session(profile, project, &workspace);
        std::fs::write(root.join("journal"), id)?;
        Ok(Self { root, workspace, journal })
    }
}
/// Removes what a quit in the middle left.
fn sweep(profile: &Path, all: &Path) {
    for run in std::fs::read_dir(all).into_iter().flatten().flatten() {
        let id = std::fs::read_to_string(run.path().join("journal")).unwrap_or_default();
        if id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit()) {
            let _ = std::fs::remove_dir_all(profile.join("aero").join("sessions").join(id));
        }
    }
    let _ = std::fs::remove_dir_all(all);
}
impl Drop for Folder {
    fn drop(&mut self) {
        let paths = [self.root.clone(), self.journal.clone()];
        // An agent on its way out may still write a line.
        std::thread::spawn(move || {
            for _ in 0..5 {
                paths.iter().for_each(|path| drop(std::fs::remove_dir_all(path)));
                std::thread::sleep(std::time::Duration::from_millis(300));
            }
        });
    }
}
