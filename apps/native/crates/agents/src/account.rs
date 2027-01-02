//! Provider sign-in. Each runtime owns its credentials inside its isolated home;
//! Powermove only starts its login and reads who is connected. Every process runs
//! on an account worker, so reading a status never waits.
use pm_environment::here;
use crate::{
    approved::Updates,
    Provider,
    launch::{Environment, is_valid_model_id},
    runtime::Runtime,
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError},
    },
    time::{Duration, Instant},
};

const REQUEST: Duration = Duration::from_secs(15);
const MODELS: Duration = Duration::from_secs(30);
const LOGIN: Duration = Duration::from_secs(600);
/// How long Claude Code may take to hand over its sign-in page.
const LOGIN_START: Duration = Duration::from_secs(60);
/// How long Claude Code may take to check a code before it can be entered again.
const CODE_CHECK: Duration = Duration::from_secs(30);
/// A refusal Claude Code is still running after is one it lets the person
/// correct; one it exits on ends the sign-in.
const CODE_REFUSED: Duration = Duration::from_millis(400);
/// The longest thing taken for a code (Claude's are under 200 characters).
const CODE_LIMIT: usize = 4096;
const BROWSER_OPENED: &str = "Finish signing in in your browser.";
const BROWSER_FAILED: &str = "Your browser didn’t open. Open the sign-in page from here.";
const DETAIL_LIMIT: usize = 500;
/// One runtime download at a time, per runtime, across every window's worker.
static INSTALLING: [Mutex<()>; 2] = [Mutex::new(()), Mutex::new(())];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Checking,
    /// Waiting for the user to finish in their browser.
    Connecting,
    Connected,
    Disconnected,
    Unavailable,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    pub state: State,
    pub email: Option<String>,
    pub plan: Option<String>,
    pub detail: Option<String>,
    /// Codex signed in with an OpenAI API key (its `account/read` says
    /// `apiKey`). Codex never hands out the key, so none is shown.
    pub api_key: bool,
    /// The runtime's download (a sign-in fetches it, and a saved sign-in
    /// whose runtime an update removed gets it back): its progress, or why
    /// it stopped.
    pub download: Option<Download>,
    /// The provider's sign-in page while a sign-in waits for the browser,
    /// so the person can open it (again) from Powermove.
    pub sign_in_url: Option<String>,
    /// The waiting sign-in takes the code its page may show instead of coming
    /// back to Powermove (`submit_sign_in_code`), and where that stands.
    /// Never the code itself.
    pub code: Option<CodeEntry>,
    /// Signed in with the person's own CLI login, shared (auth import).
    pub shared: bool,
    /// Signed out here while the person's own CLI is signed in: Powermove
    /// can use that login (they choose; nothing of it has been read).
    pub importable: bool,
}
impl Status {
    fn of(state: State, detail: Option<String>) -> Self {
        Self {
            state,
            email: None,
            plan: None,
            detail: detail.map(|d| d.chars().take(DETAIL_LIMIT).collect()),
            api_key: false,
            download: None,
            sign_in_url: None,
            code: None,
            shared: false,
            importable: false,
        }
    }
    fn waiting_on(url: &str, detail: &str) -> Self {
        Self {
            sign_in_url: Some(url.to_owned()),
            ..Self::of(State::Connecting, Some(detail.to_owned()))
        }
    }
    fn downloading(download: Download, detail: String) -> Self {
        Self {
            download: Some(download),
            ..Self::of(State::Connecting, Some(detail))
        }
    }
}
/// Where a waiting sign-in's code stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CodeEntry {
    /// A code can be entered.
    Ready,
    /// The provider is checking the one entered.
    Checking,
    /// It wasn't taken, and why: another can be entered.
    Refused(String),
}
/// Where a runtime's download stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Download {
    /// Received of total bytes (total when the registry says).
    Receiving {
        received: u64,
        total: Option<u64>,
    },
    Verifying,
    Installing,
    Failed(DownloadFailure),
}
impl Download {
    /// The bar's fraction, 0–1, while bytes arrive against a known total.
    pub fn fraction(self) -> Option<f64> {
        match self {
            Self::Receiving {
                received,
                total: Some(total),
            } if total > 0 => Some((received as f64 / total as f64).min(1.)),
            _ => None,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DownloadFailure {
    MissingCurl,
    Offline,
    Checksum,
    Cancelled,
    Other,
}
impl DownloadFailure {
    fn of(error: &std::io::Error) -> Self {
        if error.get_ref().is_some_and(|e| e.is::<pm_environment::MissingCurl>()) {
            return Self::MissingCurl;
        }
        match error.kind() {
            std::io::ErrorKind::Interrupted => Self::Cancelled,
            std::io::ErrorKind::NotConnected | std::io::ErrorKind::TimedOut => Self::Offline,
            std::io::ErrorKind::InvalidData => Self::Checksum,
            _ => Self::Other,
        }
    }
    /// One short line (Settings shows it under the row's title).
    pub fn message(self, runtime: &str) -> String {
        match self {
            Self::MissingCurl => pm_environment::MissingCurl.to_string(),
            Self::Offline => format!("Couldn’t reach npm to download {runtime}. Check your connection."),
            Self::Checksum => "Download failed its checksum.".into(),
            Self::Cancelled => "Download cancelled.".into(),
            Self::Other => format!("Couldn’t install {runtime}."),
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Model {
    pub id: String,
    pub label: String,
    pub efforts: Vec<String>,
    /// The model the provider runs when none is chosen.
    pub default: bool,
    /// Other ids the provider accepts for this model (Claude's resolved
    /// `claude-opus-5-5` for `opus`), so a saved one still reads as its name.
    pub aliases: Vec<String>,
    /// The reasoning effort the provider runs this model at when none is
    /// chosen, when it says (Codex does; Claude Code does not).
    pub default_effort: Option<String>,
}
struct Slot {
    status: Status,
    models: Vec<Model>,
    finding_models: bool,
    worker: bool,
    /// The job the worker runs.
    running: Option<Job>,
    /// What runs when the current worker finishes. A sign-out outranks a sign-in.
    next: Option<Job>,
    cancel: Arc<AtomicBool>,
    /// The code entered for the waiting sign-in, until its worker takes it.
    code: Option<String>,
    /// The worker is fetching this build's runtime after an older one
    /// answered: anything the person asks for comes first.
    upgrading: bool,
    /// When Settings last looked for the person's own CLI login.
    import_checked: Option<Instant>,
    /// The shared login as Settings last saw it (from metadata alone).
    shared_print: Option<String>,
    /// Who the shared login was last confirmed as.
    shared_account: Option<String>,
}
pub type Opener = dyn Fn(&str) -> Result<(), String> + Send + Sync;
/// Whether interactive local testing explicitly opted in to opening the system
/// browser (`PM_NATIVE_ALLOW_BROWSER=1`).
pub fn allow_browser_from_env() -> bool {
    std::env::var_os("PM_NATIVE_ALLOW_BROWSER").as_deref() == Some(std::ffi::OsStr::new("1"))
}
/// The browser hop, a parameter because it is the one step a test must not take.
/// (Linux has the desktop's own way, which the app gives.)
#[cfg(target_os = "macos")]
pub fn open_in_browser(url: &str) -> Result<(), String> {
    // A development or lane build never opens the person's browser unless
    // explicitly opted in for interactive local testing (`PM_NATIVE_ALLOW_BROWSER=1`).
    if !allow_browser_from_env()
        && (cfg!(debug_assertions) || std::env::var_os("PM_NATIVE_NO_ORIGINAL").is_some())
    {
        // The page, never its query (a sign-in's state and challenge).
        let page = url.split(['?', '#']).next().unwrap_or_default();
        eprintln!("Powermove (development build) would open: {page}");
        return Ok(());
    }
    Command::new("/usr/bin/open")
        .arg(url)
        .status()
        .map_err(|e| e.to_string())?
        .success()
        .then_some(())
        .ok_or_else(|| "The browser could not be opened.".to_owned())
}
pub struct Accounts {
    environment: Environment,
    open: Arc<Opener>,
    changed: Arc<dyn Fn() + Send + Sync>,
    slots: Mutex<BTreeMap<&'static str, Slot>>,
    revision: AtomicU64,
    closed: AtomicBool,
    keys: Mutex<Keys>,
    aero: Mutex<Aero>,
}
/// Aero on the Powermove account.
#[derive(Default)]
struct Aero {
    standing: crate::inference::Standing,
    /// Whose plan `standing` is of.
    payer: crate::inference::Payer,
    /// The project it is asked for, and who paid for it when it last was.
    project: Option<String>,
    wanted: Option<Result<crate::inference::Payer, String>>,
    /// The refresh that last asked.
    asked: u64,
}
/// API keys from Settings › Providers, for Claude Code and Codex.
#[derive(Default)]
struct Keys {
    anthropic: KeyState,
    /// A key waiting for Codex to save it (`connect_openai_key`).
    pending_openai: Option<String>,
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KeyState {
    /// The saved key, masked.
    pub masked: Option<String>,
    pub models: Vec<Model>,
    pub detail: Option<String>,
    pub checking: bool,
}
#[derive(Clone, Copy, PartialEq)]
enum Job {
    Refresh,
    Connect,
    /// Sign In Again: the provider's sign-in even when its runtime still
    /// reports the old one (a run said it expired).
    Reauth,
    Disconnect,
    /// Sign Codex in with the pending OpenAI API key.
    ConnectKey,
    /// Use the person's own CLI login (auth import), as they asked.
    Import,
}
/// The runtime Powermove downloads for a provider's sign-in.
fn managed(provider: Provider) -> Option<Runtime> {
    match provider {
        Provider::Claude => Some(Runtime::Claude),
        Provider::Chatgpt => Some(Runtime::Codex),
        Provider::Aero | Provider::Compatible => None,
    }
}
impl Accounts {
    pub fn new(
        environment: Environment,
        open: Arc<Opener>,
        changed: Arc<dyn Fn() + Send + Sync>,
    ) -> Arc<Self> {
        let slot = || Slot {
            status: Status::of(State::Checking, None),
            models: vec![],
            finding_models: false,
            worker: false,
            running: None,
            next: None,
            cancel: Arc::default(),
            code: None,
            upgrading: false,
            import_checked: None,
            shared_print: None,
            shared_account: None,
        };
        Arc::new(Self {
            environment,
            open,
            changed,
            slots: Mutex::new(BTreeMap::from([("chatgpt", slot()), ("claude", slot())])),
            revision: AtomicU64::new(1),
            closed: AtomicBool::new(false),
            keys: Mutex::default(),
            aero: Mutex::default(),
        })
    }
    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Acquire)
    }
    pub fn status(&self, provider: Provider) -> Status {
        self.slots.lock().unwrap().get(provider.name()).map_or_else(
            || Status::of(State::Disconnected, None),
            |s| s.status.clone(),
        )
    }
    pub fn models(&self, provider: Provider) -> Vec<Model> {
        self.slots
            .lock()
            .unwrap()
            .get(provider.name())
            .map_or_else(Vec::new, |s| s.models.clone())
    }
    /// True during the model request, not while waiting for sign-in.
    pub fn finding_models(&self, provider: Provider) -> bool {
        self.slots
            .lock()
            .unwrap()
            .get(provider.name())
            .is_some_and(|s| s.finding_models)
    }
    /// Reads who is signed in again (Try Again): for Aero, its plan, credits
    /// and catalogue.
    pub fn refresh(self: &Arc<Self>, provider: Provider) {
        if provider == Provider::Aero {
            return self.refresh_aero();
        }
        self.start(provider, Job::Refresh);
    }
    pub fn connect(self: &Arc<Self>, provider: Provider) {
        self.start(provider, Job::Connect);
    }
    /// Sign In Again after a run said the sign-in expired: the browser
    /// sign-in, even while the runtime still reports the old one.
    pub fn sign_in_again(self: &Arc<Self>, provider: Provider) {
        self.start(provider, Job::Reauth);
    }
    /// Use the login the person's own Claude Code or Codex has on this Mac
    /// (they asked): shared with it, never copied.
    pub fn import(self: &Arc<Self>, provider: Provider) {
        self.start(provider, Job::Import);
    }
    /// Looks again, off this thread, at the person's own CLI login, at most
    /// every few seconds and from metadata alone: while signed out, whether
    /// they've signed in to it since; while sharing it, whether it changed
    /// (signed out, or refused and cleared), which a refresh then confirms.
    pub fn recheck_import(self: &Arc<Self>, provider: Provider) {
        if !matches!(provider, Provider::Claude | Provider::Chatgpt) {
            return;
        }
        let sharing = {
            let mut slots = self.slots.lock().unwrap();
            let Some(slot) = slots.get_mut(provider.name()) else {
                return;
            };
            let sharing = slot.status.state == State::Connected && slot.status.shared;
            if slot.worker
                || !(sharing || slot.status.state == State::Disconnected)
                || slot.import_checked.is_some_and(|at| at.elapsed() < Duration::from_secs(5))
            {
                return;
            }
            slot.import_checked = Some(Instant::now());
            sharing
        };
        let this = self.clone();
        if sharing {
            std::thread::spawn(move || {
                let print = crate::auth_import::source_print(&this.environment, provider);
                let changed = {
                    let mut slots = this.slots.lock().unwrap();
                    let slot = slots.get_mut(provider.name()).unwrap();
                    print.is_none() || slot.shared_print != print
                };
                if changed {
                    this.refresh(provider);
                }
            });
            return;
        }
        std::thread::spawn(move || {
            let importable = crate::auth_import::offer(&this.environment, provider);
            let changed = {
                let mut slots = this.slots.lock().unwrap();
                let slot = slots.get_mut(provider.name()).unwrap();
                let still = !slot.worker && slot.status.state == State::Disconnected;
                let changed = still && slot.status.importable != importable;
                if changed {
                    slot.status.importable = importable;
                    // A new login in the CLI: the old one ending is past news.
                    let ended = [crate::auth_import::CLAUDE_ENDED, crate::auth_import::CODEX_ENDED];
                    if importable && slot.status.detail.as_deref().is_some_and(|d| ended.contains(&d)) {
                        slot.status.detail = None;
                    }
                }
                changed
            };
            if changed {
                this.bump();
            }
        });
    }
    /// OpenAI's second way in: Codex saves `key` in the shared Keychain item.
    pub fn connect_openai_key(self: &Arc<Self>, key: String) {
        self.keys.lock().unwrap().pending_openai = Some(key);
        self.start(Provider::Chatgpt, Job::ConnectKey);
    }
    /// Whether a key of the person's own can be kept here.
    pub fn keeps_keys(&self) -> bool {
        self.environment.provider_keys()
    }
    pub fn anthropic(&self) -> KeyState {
        self.keys.lock().unwrap().anthropic.clone()
    }
    /// Saves the Anthropic API key in the Keychain and lists its models.
    pub fn set_anthropic_key(self: &Arc<Self>, key: String) -> Result<(), String> {
        let key = key.trim().to_owned();
        if !crate::keys::valid_key(&key) {
            return Err("That doesn’t look like an API key.".into());
        }
        let secrets = self
            .environment
            .secrets
            .clone()
            .ok_or(here!("The Keychain is unavailable.", "Your password keyring is unavailable."))?;
        secrets.write(
            &crate::keys::anthropic_service(&self.environment),
            "api-key",
            key.as_bytes(),
        )?;
        self.refresh_anthropic();
        Ok(())
    }
    /// Why the key wasn't saved, or couldn't be read: the row says so.
    pub fn anthropic_problem(&self, why: String) {
        self.keys.lock().unwrap().anthropic.detail = Some(why);
        self.bump();
    }
    /// Removes the key on a worker; the row follows when it is gone.
    pub fn remove_anthropic_key(self: &Arc<Self>) -> Result<(), String> {
        let secrets = self.environment.secrets.clone().ok_or(here!("The Keychain is unavailable.", "Your password keyring is unavailable."))?;
        let this = self.clone();
        std::thread::spawn(move || {
            let service = crate::keys::anthropic_service(&this.environment);
            match secrets.delete(&service, "api-key") {
                Ok(()) => this.keys.lock().unwrap().anthropic = KeyState::default(),
                Err(error) => this.keys.lock().unwrap().anthropic.detail = Some(error),
            }
            this.bump();
        });
        Ok(())
    }
    /// Reads the saved Anthropic key and lists its models, off this thread.
    /// Switch off: nothing is read. The Keychain is read on a worker, never
    /// on the calling thread.
    pub fn refresh_anthropic(self: &Arc<Self>) {
        if !self.environment.provider_keys() {
            return;
        }
        let (Some(secrets), Some(net)) = (self.environment.secrets.clone(), self.environment.net.clone()) else {
            return;
        };
        let this = self.clone();
        std::thread::spawn(move || {
            let key = crate::keys::read_anthropic_key(secrets.as_ref(), &this.environment);
            let Ok(Some(key)) = key else {
                // A keyring that is locked or not there is a sentence for the
                // person; the Keychain's own failures are numbers.
                let detail = key.err().filter(|_| cfg!(target_os = "linux"));
                this.keys.lock().unwrap().anthropic = KeyState { detail, ..KeyState::default() };
                return this.bump();
            };
            {
                let mut keys = this.keys.lock().unwrap();
                keys.anthropic.masked = Some(crate::keys::mask(&key));
                keys.anthropic.checking = true;
            }
            this.bump();
            let listed = crate::keys::anthropic_models(net.as_ref(), &key);
            {
                let mut keys = this.keys.lock().unwrap();
                keys.anthropic.checking = false;
                match listed {
                    Ok(models) => {
                        keys.anthropic.models = models;
                        keys.anthropic.detail = None;
                    }
                    Err(detail) => keys.anthropic.detail = Some(detail),
                }
            }
            this.bump();
        });
    }
    /// Where Aero stands: signed out, on Free, or its models and credits.
    pub fn aero(&self) -> crate::inference::Standing {
        self.aero.lock().unwrap().standing.clone()
    }
    /// Whose plan and credits [`Accounts::aero`] is of.
    pub fn aero_payer(&self) -> crate::inference::Payer {
        self.aero.lock().unwrap().payer.clone()
    }
    /// Who pays for what is done in the project the window shows.
    pub fn payer(&self) -> crate::inference::Payer {
        self.aero.lock().unwrap().wanted.clone().and_then(Result::ok).unwrap_or_default()
    }
    /// The project [`Accounts::aero`] is asked for.
    pub fn aero_project(&self) -> Option<String> {
        self.aero.lock().unwrap().project.clone()
    }
    /// The window shows `project`, or who pays for it may have changed:
    /// where Aero stands is read again if it did.
    pub fn follow_payer(self: &Arc<Self>, project: Option<&str>) {
        let Some(account) = &self.environment.powermove else {
            return;
        };
        let payer = account.payer(project);
        {
            let mut aero = self.aero.lock().unwrap();
            aero.project = project.map(str::to_owned);
            if aero.wanted.as_ref() == Some(&payer) {
                return;
            }
            aero.wanted = Some(payer);
        }
        self.bump();
        self.refresh_aero();
    }
    /// Reads Aero's plan, credits and models from the Powermove account on a
    /// worker (the account changed, a turn spent credits). Switch off:
    /// nothing is read. The newest refresh's answer wins.
    pub fn refresh_aero(self: &Arc<Self>) {
        if !self.environment.providers() {
            return;
        }
        let (asked, project) = {
            let mut aero = self.aero.lock().unwrap();
            aero.asked += 1;
            (aero.asked, aero.project.clone())
        };
        let this = self.clone();
        std::thread::spawn(move || {
            use crate::inference::{Payer, Standing, standing};
            let account = this.environment.powermove.as_ref();
            let payer = account.map_or_else(|| Ok(Payer::default()), |a| a.payer(project.as_deref()));
            let (payer, standing) = match payer {
                Ok(payer) => {
                    let standing = standing(&this.environment, payer.team.as_ref());
                    (payer, standing)
                }
                Err(why) => (Payer::default(), Standing::Unreachable(why)),
            };
            let mut aero = this.aero.lock().unwrap();
            if aero.asked == asked && (&aero.standing, &aero.payer) != (&standing, &payer) {
                (aero.standing, aero.payer) = (standing, payer);
                drop(aero);
                this.bump();
            }
        });
    }
    /// Sign-out wins over a login still waiting on the browser.
    pub fn disconnect(self: &Arc<Self>, provider: Provider) {
        if let Some(slot) = self.slots.lock().unwrap().get(provider.name()) {
            slot.cancel.store(true, Ordering::Release);
        }
        self.start(provider, Job::Disconnect);
    }
    /// Stops a sign-in waiting on the browser, or a runtime download, and
    /// signs nobody out: a saved sign-in stays saved.
    pub fn cancel(&self, provider: Provider) {
        if let Some(slot) = self.slots.lock().unwrap().get_mut(provider.name())
            && slot.worker
        {
            slot.cancel.store(true, Ordering::Release);
            // Nothing signs in after a Cancel; a sign-out asked for still runs.
            if slot.next != Some(Job::Disconnect) {
                slot.next = None;
            }
        }
    }
    /// Opens the waiting sign-in's page again (Open Sign-In Page).
    pub fn open_sign_in(&self, provider: Provider) -> Result<(), String> {
        let url = self
            .status(provider)
            .sign_in_url
            .ok_or("No sign-in is waiting for the browser.")?;
        (self.open)(&url)
    }
    /// Gives the waiting sign-in the code its page showed. It is handed to the
    /// provider's own sign-in and kept nowhere; `Status::code` says how it went.
    pub fn submit_sign_in_code(&self, provider: Provider, code: &str) -> Result<(), String> {
        // A code copied across lines is still that code.
        let code: String = code.chars().filter(|c| !c.is_whitespace()).collect();
        if code.is_empty() {
            return Err("Paste the code from your browser.".into());
        }
        if code.len() > CODE_LIMIT || code.chars().any(char::is_control) {
            return Err("That doesn’t look like a sign-in code.".into());
        }
        {
            let mut slots = self.slots.lock().unwrap();
            let slot = slots
                .get_mut(provider.name())
                .filter(|slot| slot.status.code.is_some())
                .ok_or("No sign-in is waiting for a code.")?;
            if slot.status.code == Some(CodeEntry::Checking) {
                return Ok(());
            }
            slot.code = Some(code);
            slot.status.code = Some(CodeEntry::Checking);
        }
        self.bump();
        Ok(())
    }
    /// Stops waiting logins. Workers exit on their own.
    pub fn close(&self) {
        self.closed.store(true, Ordering::Release);
        for slot in self.slots.lock().unwrap().values() {
            slot.cancel.store(true, Ordering::Release);
        }
    }
    fn start(self: &Arc<Self>, provider: Provider, job: Job) {
        let name = provider.name();
        let cancel = {
            let mut slots = self.slots.lock().unwrap();
            let Some(slot) = slots.get_mut(name) else {
                return;
            };
            if self.closed.load(Ordering::Acquire) {
                return;
            }
            if slot.worker {
                // A background upgrade gives way to what the person asked for.
                if slot.upgrading && job != Job::Refresh {
                    slot.cancel.store(true, Ordering::Release);
                }
                // A sign-in already under way is the one asked for again.
                let signing_in = |job| matches!(job, Some(Job::Connect | Job::Reauth));
                if signing_in(Some(job)) && signing_in(slot.running) {
                    return;
                }
                // Runs once the current worker finishes; a refresh then is redundant.
                if job != Job::Refresh && slot.next != Some(Job::Disconnect) {
                    slot.next = Some(job);
                }
                return;
            }
            slot.worker = true;
            slot.running = Some(job);
            slot.cancel = Arc::default();
            slot.code = None;
            slot.cancel.clone()
        };
        if matches!(job, Job::Connect | Job::ConnectKey | Job::Reauth | Job::Import) {
            self.publish(provider, Status::of(State::Checking, None));
        }
        let this = self.clone();
        let spawned = std::thread::Builder::new()
            .name("pm-agent-account".into())
            .spawn(move || {
                let status = this.run(provider, job, &cancel);
                let next = {
                    let mut slots = this.slots.lock().unwrap();
                    let slot = slots.get_mut(provider.name()).unwrap();
                    slot.status = status;
                    slot.finding_models = false;
                    slot.worker = false;
                    slot.next.take()
                };
                this.bump();
                if let Some(next) = next {
                    this.start(provider, next);
                }
            });
        if let Err(error) = spawned {
            self.slots.lock().unwrap().get_mut(name).unwrap().worker = false;
            self.publish(
                provider,
                Status::of(State::Unavailable, Some(error.to_string())),
            );
        }
    }
    fn run(&self, provider: Provider, job: Job, cancel: &AtomicBool) -> Status {
        let result = match provider {
            Provider::Chatgpt => self.chatgpt(job, cancel),
            Provider::Claude => self.claude(job, cancel, MODELS),
            Provider::Compatible | Provider::Aero => Ok(Status::of(State::Disconnected, None)),
        };
        let mut status = result.unwrap_or_else(|detail| Status::of(State::Unavailable, Some(detail)));
        // A version too broken to say who is signed in is the very one a
        // withdrawal is for, so the check never waits for a good answer.
        let upgrades = match status.state {
            State::Connected => matches!(job, Job::Refresh | Job::Reauth),
            State::Unavailable | State::Disconnected => job != Job::Disconnect && self.approved_in_use(provider),
            _ => false,
        };
        if upgrades {
            if self.upgrade(provider, &status, cancel)
                && let Some(slot) = self.slots.lock().unwrap().get_mut(provider.name())
            {
                slot.next.get_or_insert(Job::Refresh);
            }
        }
        if status.state == State::Disconnected {
            status.importable = crate::auth_import::offer(&self.environment, provider);
            if let Some(slot) = self.slots.lock().unwrap().get_mut(provider.name()) {
                slot.import_checked = Some(Instant::now());
            }
        }
        // The shared login as it was when it last worked: what Settings
        // compares against to notice it ended.
        let print = status
            .shared
            .then(|| crate::auth_import::source_print(&self.environment, provider))
            .flatten();
        let account = status.shared.then(|| status.email.clone()).flatten();
        let switched = {
            let mut slots = self.slots.lock().unwrap();
            slots.get_mut(provider.name()).is_some_and(|slot| {
                slot.shared_print = print;
                let before = std::mem::replace(&mut slot.shared_account, account.clone());
                before.is_some() && account.is_some() && before != account
            })
        };
        // The person switched accounts in the CLI: no turn or saved session
        // of the old account carries on under the new one.
        if switched {
            crate::workspace::sign_in_changed(&self.environment.profile, provider);
            if provider == Provider::Chatgpt {
                crate::hearing::codex_inputs(Default::default());
                if self.environment.provider_keys() {
                    crate::codex_auth::identity_changed();
                }
            }
        }
        status
    }
    fn publish(&self, provider: Provider, status: Status) {
        if let Some(slot) = self.slots.lock().unwrap().get_mut(provider.name()) {
            slot.status = status;
        }
        self.bump();
    }
    fn bump(&self) {
        self.revision.fetch_add(1, Ordering::AcqRel);
        (self.changed)();
    }
    fn set_models(&self, provider: Provider, models: Vec<Model>) {
        if let Some(slot) = self.slots.lock().unwrap().get_mut(provider.name()) {
            slot.models = models;
            slot.finding_models = false;
        }
        self.bump();
    }
    fn ensure_runtime(
        &self,
        provider: Provider,
        runtime: Runtime,
        job: Job,
        cancel: &AtomicBool,
    ) -> Result<PathBuf, Status> {
        if let Some(binary) = self.environment.current_binary(runtime) {
            return Ok(binary);
        }
        // This build's runtime isn't here: an update removed the bundled
        // one or moved the pin, or it was never downloaded in this profile.
        // The runtime, never its absence, says who is signed in. An older
        // pin's runtime answers at once, and signs in again or out on the
        // sign-in it holds (this build's comes after, `run`).
        let older = self.environment.older_binary(runtime);
        match (job, &older) {
            (Job::Refresh | Job::Reauth | Job::Disconnect, Some(older)) => return Ok(older.clone()),
            (Job::Disconnect, None) => {
                self.set_models(provider, vec![]);
                // A download the person cancelled says so until they try again.
                let failed = self
                    .status(provider)
                    .download
                    .filter(|d| matches!(d, Download::Failed(_)));
                let mut status = Status::of(State::Disconnected, None);
                if let Some(Download::Failed(why)) = failed {
                    status.detail = Some(why.message(runtime.title()));
                    status.download = failed;
                }
                return Err(status);
            }
            _ => {}
        }
        // A sign-in saved in the provider's home is still the person's: the
        // runtime comes back on its own (no Sign In), and when it can't, the
        // row says why beside Try Again, never "signed out".
        let restoring = saved_sign_in(&self.environment, runtime);
        if job == Job::Refresh && !restoring {
            return Err(Status::of(State::Disconnected, None));
        }
        let label = runtime.title();
        let failed = |why: DownloadFailure| {
            let mut status = if restoring {
                Status::of(
                    State::Unavailable,
                    Some(format!(
                        "Your sign-in is saved, but {label} needs to download again. {}",
                        why.message(label)
                    )),
                )
            } else {
                Status::of(State::Disconnected, Some(why.message(label)))
            };
            status.download = Some(Download::Failed(why));
            status
        };
        if cancel.load(Ordering::Acquire) {
            return Err(failed(DownloadFailure::Cancelled));
        }
        // Cancel and the bar from the first request, before npm answers. A
        // saved sign-in coming back is still being checked, never signed out.
        let downloading = |download: Download| {
            let line = download_line(download, label);
            if restoring {
                Status {
                    state: State::Checking,
                    ..Status::downloading(download, format!("Your sign-in is saved. {line}"))
                }
            } else {
                Status::downloading(download, line)
            }
        };
        self.publish(provider, downloading(Download::Receiving { received: 0, total: None }));
        // The bar moves in whole percents (or every 4 MB with no total).
        let mut shown = None;
        let mut progress = |phase: crate::runtime::Phase| {
            if cancel.load(Ordering::Acquire) {
                return false;
            }
            let (download, step) = match phase {
                crate::runtime::Phase::Downloading { received, total } => (
                    Download::Receiving { received, total },
                    match total {
                        Some(total) if total > 0 => received.min(total) * 100 / total,
                        _ => received >> 22,
                    },
                ),
                crate::runtime::Phase::Verifying => (Download::Verifying, u64::MAX - 1),
                crate::runtime::Phase::Installing => (Download::Installing, u64::MAX),
            };
            if shown != Some(step) {
                shown = Some(step);
                self.publish(provider, downloading(download));
            }
            true
        };
        let installed = self.install(runtime, cancel, &mut progress);
        // Cancelled is cancelled, even when the install had just finished:
        // nothing signs in after a Cancel.
        let why = match installed {
            Ok(_) if cancel.load(Ordering::Acquire) => DownloadFailure::Cancelled,
            Ok(binary) => return Ok(binary),
            Err(_) if cancel.load(Ordering::Acquire) => DownloadFailure::Cancelled,
            Err(error) => DownloadFailure::of(&error),
        };
        match older {
            // Offline, say: the runtime already here still answers.
            Some(older) if why != DownloadFailure::Cancelled => Ok(older),
            _ => Err(failed(why)),
        }
    }
    /// This build's runtime from npm, one download per runtime at a time
    /// across every window's worker (one another worker finished is this
    /// one's). Cancel ends it at once, a request npm hasn't answered too.
    fn install(
        &self,
        runtime: Runtime,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(crate::runtime::Phase) -> bool,
    ) -> std::io::Result<PathBuf> {
        let _installing = loop {
            match INSTALLING[runtime as usize].try_lock() {
                Ok(guard) => break guard,
                Err(std::sync::TryLockError::Poisoned(held)) => break held.into_inner(),
                Err(std::sync::TryLockError::WouldBlock) => {}
            }
            if cancel.load(Ordering::Acquire) {
                return Err(crate::runtime::cancelled());
            }
            std::thread::sleep(Duration::from_millis(100));
        };
        if cancel.load(Ordering::Acquire) {
            return Err(crate::runtime::cancelled());
        }
        if let Some(binary) = self.environment.current_binary(runtime) {
            return Ok(binary);
        }
        let root = self.environment.runtimes_root();
        let stop = Arc::new(AtomicBool::new(false));
        let mut registry =
            crate::runtime::NpmRegistry::of(&self.environment).stopped_by(stop.clone());
        /// Ends the Cancel watcher however the install ends (a panic too).
        struct Done<'a>(&'a AtomicBool);
        impl Drop for Done<'_> {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Release);
            }
        }
        let installed = std::thread::scope(|scope| {
            let _done = Done(&stop);
            scope.spawn(|| {
                while !stop.load(Ordering::Acquire) {
                    if cancel.load(Ordering::Acquire) {
                        stop.store(true, Ordering::Release);
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
            });
            let app = &self.environment.app_version;
            // A first sign-in starts on the newest approved version too.
            self.check_approval(runtime, self.environment.runtime_updates.get(), &registry);
            let pin = self.environment.pin(runtime);
            let bundled = crate::runtime::bundled_pin(runtime, pin.arch);
            if pin.integrity == bundled.integrity {
                let mut probe = crate::runtime::NativeProbe;
                return crate::runtime::install_with(&root, app, &pin, &mut registry, &mut probe, progress);
            }
            // An approved version, which must be its maker's own (a
            // development build's stand-in npm has no such thing).
            let stand_in = cfg!(debug_assertions)
                && self.environment.vars.contains_key("PM_AGENT_FAKE_REGISTRY");
            let installed = if stand_in {
                let mut probe = crate::runtime::NativeProbe;
                crate::runtime::install_with(&root, app, &pin, &mut registry, &mut probe, progress)
            } else {
                let mut probe = crate::approved::SignedProbe(runtime);
                crate::runtime::install_with(&root, app, &pin, &mut registry, &mut probe, progress)
            };
            match installed {
                Err(why) if !crate::approved::never_answered(&why) && !cancel.load(Ordering::Acquire) => {
                    eprintln!("powermove: {} {} didn't install: {why}", runtime.title(), pin.version);
                    if crate::runtime::is_unfit(&why) {
                        self.environment.approvals(runtime).refuse(&pin.version);
                    }
                    // Nothing here to fall back on: this build's own.
                    if self.environment.older_binary(runtime).is_some() {
                        return Err(why);
                    }
                    let mut probe = crate::runtime::NativeProbe;
                    crate::runtime::install_with(&root, app, &bundled, &mut registry, &mut probe, progress)
                }
                installed => installed,
            }
        })?;
        if !crate::launch::grants::any_live() {
            let _ = crate::runtime::prune_inactive(&root, runtime);
        }
        Ok(installed)
    }
    /// Asks which version of `runtime` is approved now, about once a day at
    /// most, in an app that may.
    fn check_approval(&self, runtime: Runtime, updates: Updates, registry: &crate::runtime::NpmRegistry) {
        self.environment.approvals(runtime).check(updates, || registry.approval(runtime));
    }
    /// Whether an approved version, not the build's own, is what runs here
    /// (one taken back too, until its replacement has come).
    fn approved_in_use(&self, provider: Provider) -> bool {
        let Some(runtime) = managed(provider) else { return false };
        let approvals = self.environment.approvals(runtime);
        self.environment.older_binary(runtime).is_some()
            && (approvals.asks(Updates::Withdrawals) || approvals.taken_back(&self.environment.pin(runtime)))
    }
    /// After an older pin's runtime answered a refresh, the current one comes
    /// quietly: the row keeps saying who is signed in meanwhile, and a
    /// download that can't finish leaves the older one answering. True when
    /// it came: what the older one said of its models is out of date.
    fn upgrade(&self, provider: Provider, status: &Status, cancel: &AtomicBool) -> bool {
        let Some(runtime) = managed(provider) else { return false };
        let upgrading = |on| {
            if let Some(slot) = self.slots.lock().unwrap().get_mut(provider.name()) {
                slot.upgrading = on;
            }
        };
        // Nobody signed in: nothing newer is fetched for them, but a version
        // that was taken back may be why it says so.
        let signed_out = status.state == State::Disconnected;
        let mut updates = self.environment.runtime_updates.get();
        if signed_out {
            updates = updates.min(Updates::Withdrawals);
        }
        if !cancel.load(Ordering::Acquire) && self.environment.approvals(runtime).asks(updates) {
            // What the person asks for next ends this request too.
            let stop = self.slots.lock().unwrap().get(provider.name()).map(|s| s.cancel.clone());
            let registry = crate::runtime::NpmRegistry::of(&self.environment);
            self.publish(provider, status.clone());
            upgrading(true);
            self.check_approval(runtime, updates, &registry.stopped_by(stop.unwrap_or_default()));
            upgrading(false);
        }
        if cancel.load(Ordering::Acquire)
            || self.environment.current_binary(runtime).is_some()
            || self.environment.older_binary(runtime).is_none()
            || (signed_out && !self.environment.approvals(runtime).taken_back(&self.environment.pin(runtime)))
        {
            return false;
        }
        self.publish(provider, status.clone());
        upgrading(true);
        let installed = self.install(runtime, cancel, &mut |_| !cancel.load(Ordering::Acquire));
        upgrading(false);
        installed.is_ok() && self.environment.current_binary(runtime).is_some()
    }
    /// Every turn on the OpenAI sign-in Powermove used ends, and its models go.
    fn forget_chatgpt(&self) {
        crate::workspace::sign_in_changed(&self.environment.profile, Provider::Chatgpt);
        crate::hearing::codex_inputs(Default::default());
        if self.environment.provider_keys() {
            crate::codex_auth::identity_changed();
        }
        self.set_models(Provider::Chatgpt, vec![]);
    }
    fn chatgpt(&self, job: Job, cancel: &AtomicBool) -> Result<Status, String> {
        let env = &self.environment;
        let shared = crate::auth_import::shared(env, Provider::Chatgpt);
        // Stopping a shared login only unlinks it: Codex's sign-out would
        // revoke its tokens and sign the person's own Codex out too.
        if job == Job::Disconnect && shared {
            crate::auth_import::stop(env, Provider::Chatgpt);
            self.forget_chatgpt();
            return Ok(Status::of(State::Disconnected, None));
        }
        // A sign-in in Powermove is its own, never written into theirs.
        if matches!(job, Job::Reauth | Job::ConnectKey) && shared {
            crate::auth_import::stop(env, Provider::Chatgpt);
        }
        let binary = match self.ensure_runtime(Provider::Chatgpt, Runtime::Codex, job, cancel) {
            Ok(binary) => binary,
            Err(status) => return Ok(status),
        };
        // Shared once Codex is here: a download that fails shares nothing.
        if job == Job::Import && !shared {
            crate::auth_import::share(env, Provider::Chatgpt)?;
        }
        let status = self.chatgpt_with(&binary, job, cancel);
        if !crate::auth_import::shared(env, Provider::Chatgpt) {
            return status;
        }
        match status {
            Ok(mut status) if status.state == State::Connected => {
                status.shared = true;
                Ok(status)
            }
            // The person's login stopped working (signed out in Codex, or
            // its refresh token refused): Powermove stops using it, and
            // its own sign-in is one click away.
            Ok(Status { state: State::Disconnected, .. }) => Ok(self.chatgpt_ended()),
            Err(why) if why.to_lowercase().contains("refresh token") => Ok(self.chatgpt_ended()),
            other => other,
        }
    }
    fn chatgpt_ended(&self) -> Status {
        crate::auth_import::ended(&self.environment, Provider::Chatgpt);
        self.forget_chatgpt();
        Status::of(State::Disconnected, Some(crate::auth_import::CODEX_ENDED.into()))
    }
    fn chatgpt_with(&self, binary: &PathBuf, job: Job, cancel: &AtomicBool) -> Result<Status, String> {
        let mut peer = Peer::start(
            binary,
            &["app-server"],
            self.environment.codex_vars()?,
        )?;
        peer.request(
            "initialize",
            json!({"clientInfo":{"name":"powermove","title":"Powermove","version":self.environment.app_version},
                "capabilities":{"experimentalApi":true}}),
            REQUEST,
        )?;
        peer.notify("initialized", json!({}))?;
        // A new sign-in or key is a new identity: turns on the old one end.
        // So is the person's own login, newly shared.
        let mut new_identity = job == Job::Import;
        // Sign In Again that didn't finish while the old sign-in still works.
        let mut unfinished = None;
        match job {
            Job::Refresh | Job::Import => {}
            Job::Disconnect => {
                peer.request("account/logout", json!({}), REQUEST)?;
                // Signed out only once Codex itself says so (P1-4): live runs
                // on the old sign-in stop when the identity generation moves.
                let mut status = chatgpt_status(&mut peer)?;
                if status.state != State::Disconnected {
                    status.detail =
                        Some("Codex couldn’t remove the sign-in. Try Sign Out again.".into());
                    return Ok(status);
                }
                self.forget_chatgpt();
                return Ok(Status::of(State::Disconnected, None));
            }
            Job::ConnectKey => {
                let Some(key) = self.keys.lock().unwrap().pending_openai.take() else {
                    return chatgpt_status(&mut peer);
                };
                if !crate::keys::valid_key(key.trim()) {
                    return Ok(Status::of(State::Disconnected, Some("That doesn’t look like an API key.".into())));
                }
                if cancel.load(Ordering::Acquire) {
                    return chatgpt_status(&mut peer);
                }
                peer.request("account/login/start", json!({"type":"apiKey","apiKey":key.trim()}), REQUEST)?;
                new_identity = true;
            }
            // Already signed in with ChatGPT (a saved login Codex found
            // again): nothing to open, and its models load below. Sign In
            // Again always asks, and so does Sign in with ChatGPT over a key.
            Job::Connect
                if matches!(chatgpt_status(&mut peer)?, s if s.state != State::Disconnected && !s.api_key) => {}
            Job::Connect | Job::Reauth => {
                if cancel.load(Ordering::Acquire) {
                    return Ok(Status::of(State::Disconnected, Some("Sign-in was cancelled.".into())));
                }
                // Powermove's own sign-in: a shared login that stopped
                // working is let go first, so this one never lands in theirs.
                if crate::auth_import::shared(&self.environment, Provider::Chatgpt) {
                    crate::auth_import::ended(&self.environment, Provider::Chatgpt);
                }
                let started = peer.request(
                    "account/login/start",
                    json!({"type":"chatgpt","useHostedLoginSuccessPage":true,"appBrand":"chatgpt"}),
                    REQUEST,
                )?;
                let (Some(login), Some(url)) =
                    (started["loginId"].as_str(), started["authUrl"].as_str())
                else {
                    return Ok(Status::of(
                        State::Disconnected,
                        Some("Codex did not return a ChatGPT sign-in URL.".into()),
                    ));
                };
                // A development build against the local fakes signs in on a
                // loopback issuer; everything else only on OpenAI's own.
                let fake = cfg!(debug_assertions)
                    && self.environment.vars.get("PM_AGENT_FAKE_BROWSER").is_some_and(|v| v == "1")
                    && url.starts_with("http://127.0.0.1:");
                let url = if fake { url.to_owned() } else { trusted_auth_url(url)? };
                // A browser that didn't open leaves the page one click away.
                let line = if (self.open)(&url).is_ok() { BROWSER_OPENED } else { BROWSER_FAILED };
                self.publish(Provider::Chatgpt, Status::waiting_on(&url, line));
                if let Some(failure) = wait_for_login(&mut peer, login, cancel)? {
                    // Cancel signs nobody out: a sign-in still there still is.
                    if chatgpt_status(&mut peer)?.state != State::Connected {
                        return Ok(Status::of(State::Disconnected, Some(failure)));
                    }
                    unfinished = Some(failure);
                } else {
                    new_identity = true;
                    // The browser's part is done: no page or Cancel to offer.
                    self.publish(Provider::Chatgpt, Status::of(State::Checking, None));
                }
            }
        }
        let mut status = chatgpt_status(&mut peer)?;
        if let Some(failure) = unfinished.filter(|_| status.state == State::Connected) {
            status.detail = Some(failure);
        }
        if new_identity && status.state == State::Connected {
            crate::workspace::sign_in_changed(&self.environment.profile, Provider::Chatgpt);
            // What the last sign-in's list said each model takes isn't this one's.
            crate::hearing::codex_inputs(Default::default());
            if self.environment.provider_keys() {
                crate::codex_auth::identity_changed();
            }
        }
        if status.state == State::Connected {
            self.slots.lock().unwrap().get_mut(Provider::Chatgpt.name()).unwrap().finding_models = true;
            self.bump();
            match chatgpt_models(&mut peer) {
                Ok(models) => self.set_models(Provider::Chatgpt, models),
                Err(_) => {
                    status.detail = Some(if self.models(Provider::Chatgpt).is_empty() {
                        "Couldn't load ChatGPT models. The provider's default is still available.".into()
                    } else {
                        "Couldn't refresh ChatGPT models. Showing the last known models.".into()
                    });
                }
            }
        }
        Ok(status)
    }
    fn claude(
        &self,
        job: Job,
        cancel: &AtomicBool,
        discovery_timeout: Duration,
    ) -> Result<Status, String> {
        let env = &self.environment;
        let shared = crate::auth_import::shared(env, Provider::Claude);
        // Stopping a shared login only lets go of it: Claude Code's sign-out
        // would revoke it and sign the person's own Claude Code out too.
        if job == Job::Disconnect && shared {
            crate::auth_import::stop(env, Provider::Claude);
            crate::workspace::sign_in_changed(&env.profile, Provider::Claude);
            self.set_models(Provider::Claude, vec![]);
            return Ok(Status::of(State::Disconnected, None));
        }
        // Sign In Again is Powermove's own sign-in, never written into theirs.
        if job == Job::Reauth && shared {
            crate::auth_import::stop(env, Provider::Claude);
        }
        let mut binary = match self.ensure_runtime(Provider::Claude, Runtime::Claude, job, cancel) {
            Ok(binary) => binary,
            Err(status) => return Ok(status),
        };
        // Shared once Claude Code is here: a download that fails shares nothing.
        if job == Job::Import && !shared {
            crate::auth_import::share(env, Provider::Claude)?;
        }
        let mut vars = self.environment.claude_vars()?;
        if job == Job::Disconnect {
            let (code, output) = run(&binary, &["auth", "logout"], &vars, REQUEST, cancel)?;
            if code != Some(0) {
                // Still signed in: say so rather than show a sign-out that didn't happen.
                let mut status = claude_status(&binary, &vars, cancel)?;
                let output = output.trim();
                status.detail = Some(if output.is_empty() {
                    "Claude Code couldn't sign out.".to_owned()
                } else {
                    format!("Claude Code couldn't sign out: {output}")
                });
                return Ok(status);
            }
            crate::workspace::sign_in_changed(&self.environment.profile, Provider::Claude);
            self.set_models(Provider::Claude, vec![]);
            return Ok(Status::of(State::Disconnected, None));
        }
        // The first look at a newly shared login is the one macOS may ask
        // about (only if its Keychain item doesn't already trust Claude
        // Code's `security`): time to answer.
        let wait = if job == Job::Import { LOGIN_START } else { REQUEST };
        let mut status = claude_status_within(&binary, &vars, wait, cancel)?;
        if crate::auth_import::shared(env, Provider::Claude) {
            if status.state == State::Connected {
                status.shared = true;
                if job == Job::Import {
                    crate::workspace::sign_in_changed(&env.profile, Provider::Claude);
                }
            } else {
                // The person's login stopped working (signed out in Claude
                // Code, or refused when it refreshed): Powermove lets go of
                // it, and its own sign-in is one click away.
                crate::auth_import::ended(env, Provider::Claude);
                crate::workspace::sign_in_changed(&env.profile, Provider::Claude);
                self.set_models(Provider::Claude, vec![]);
                if job != Job::Connect {
                    return Ok(Status::of(
                        State::Disconnected,
                        Some(crate::auth_import::CLAUDE_ENDED.into()),
                    ));
                }
                // Sign In goes on to Powermove's own sign-in.
                vars = self.environment.claude_vars()?;
                status = claude_status(&binary, &vars, cancel)?;
            }
        }
        if job == Job::Reauth || job == Job::Connect && status.state == State::Disconnected {
            self.publish(
                Provider::Claude,
                Status::of(State::Connecting, Some("Starting Claude’s sign-in…".into())),
            );
            let failure = self.claude_login(&binary, &vars, cancel)?;
            // The browser's part is done: no page or Cancel to offer. An
            // upgrade in another window may have replaced the runtime.
            self.publish(Provider::Claude, Status::of(State::Checking, None));
            if let Some(now) = self.environment.binary(Runtime::Claude) {
                binary = now;
            }
            if let Some(failure) = failure {
                // Cancel signs nobody out: a sign-in still there still is.
                let mut status = claude_status(&binary, &vars, &AtomicBool::new(false))?;
                if status.state == State::Connected {
                    status.detail = Some(failure);
                } else {
                    status = Status::of(State::Disconnected, Some(failure));
                }
                return Ok(status);
            }
            status = claude_status(&binary, &vars, cancel)?;
            if status.state == State::Disconnected {
                return Ok(Status::of(
                    State::Disconnected,
                    Some("Claude Code finished signing in but doesn’t report an account. Try again.".into()),
                ));
            }
            crate::workspace::sign_in_changed(&self.environment.profile, Provider::Claude);
        }
        if status.state == State::Connected {
            self.slots
                .lock()
                .unwrap()
                .get_mut(Provider::Claude.name())
                .unwrap()
                .finding_models = true;
            self.bump();
            match claude_models(&binary, vars, discovery_timeout) {
                Ok(models) => self.set_models(Provider::Claude, models),
                Err(detail) => {
                    let slots = self.slots.lock().unwrap();
                    status.detail = Some(if slots[Provider::Claude.name()].models.is_empty() {
                        detail
                    } else {
                        format!("{detail} Showing the last known models.")
                    });
                }
            }
        }
        Ok(status)
    }
    /// Claude Code's own browser sign-in, its page handed to Powermove: the
    /// runtime gives `BROWSER` the page (its loopback listener waits for the
    /// browser to come back) and Powermove opens it, or offers it when the
    /// browser doesn't open. The page may show a code instead of coming back:
    /// the runtime reads that from its input (`submit_sign_in_code`).
    /// `Some(why)` when it didn't finish.
    fn claude_login(
        &self,
        binary: &Path,
        vars: &BTreeMap<String, String>,
        cancel: &AtomicBool,
    ) -> Result<Option<String>, String> {
        let handoff = Handoff::new().map_err(|e| format!("Claude’s sign-in couldn’t start: {e}"))?;
        let mut vars = vars.clone();
        vars.insert("BROWSER".into(), handoff.script.display().to_string());
        vars.insert("PM_SIGN_IN_PAGE".into(), handoff.page.display().to_string());
        let mut child = SignIn::start(
            crate::child::own_group(
                Command::new(binary)
                    .args(["auth", "login", "--claudeai"])
                    .env_clear()
                    .envs(&vars)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped()),
            ),
            &handoff.dir,
        )
        .map_err(|e| format!("Claude Code could not be started: {e}"))?;
        // Open for as long as it waits: the code goes in here.
        let mut stdin = child.0.stdin.take();
        let stdout = lines(child.0.stdout.take());
        let stderr = lines(child.0.stderr.take());
        let stop = |child: &mut SignIn, why: &str| {
            child.stop();
            Ok(Some(why.to_owned()))
        };
        let fake = cfg!(debug_assertions)
            && self.environment.vars.get("PM_AGENT_FAKE_BROWSER").is_some_and(|v| v == "1");
        let started = Instant::now();
        // The page once handed over; before that, when Claude Code said it
        // opened a browser itself.
        let mut page: Option<String> = None;
        let mut opening: Option<Instant> = None;
        let mut said = false;
        // The code entered last (so no line that repeats it is shown), since
        // when it is being checked, and what Claude Code says as it runs.
        let mut entered: Option<String> = None;
        let mut checking: Option<Instant> = None;
        let mut refused: Option<Instant> = None;
        let mut errors: Vec<String> = vec![];
        let code = loop {
            let exited = match child.exited() {
                Ok(exited) => exited,
                Err(error) => return stop(&mut child, &format!("Claude’s sign-in stopped: {error}")),
            };
            if let Some(status) = exited {
                break status.code();
            }
            if cancel.load(Ordering::Acquire) {
                return stop(&mut child, "Sign-in was cancelled.");
            }
            // A page handed over late still replaces "check your browser".
            if page.is_none()
                && let Some(handed) = handoff.page()
            {
                let Some(url) = trusted_claude_url(&handed, fake) else {
                    return stop(&mut child, "Claude Code gave an unexpected sign-in page.");
                };
                let line = if (self.open)(&url).is_ok() { BROWSER_OPENED } else { BROWSER_FAILED };
                self.waiting_for_browser(Some(&url), line);
                page = Some(url);
            }
            if opening.is_none() && stdout.try_iter().any(|line| line.starts_with("Opening browser")) {
                opening = Some(Instant::now());
            }
            if page.is_none() && !said {
                if opening.is_some_and(|at| at.elapsed() > Duration::from_secs(5)) {
                    // A Claude Code that opens the browser itself: its page
                    // is out of reach, the browser's return still counts.
                    self.waiting_for_browser(None, BROWSER_OPENED);
                    said = true;
                } else if started.elapsed() > LOGIN_START {
                    return stop(&mut child, "Claude Code didn’t start its sign-in. Try again.");
                }
            }
            if let Some(code) = self.take_code(Provider::Claude) {
                let sent = stdin.as_mut().is_some_and(|input| {
                    input.write_all(format!("{code}\n").as_bytes()).and_then(|()| input.flush()).is_ok()
                });
                errors.clear();
                refused = None;
                entered = Some(code);
                checking = sent.then(Instant::now);
                if !sent {
                    self.code_refused("Claude Code couldn’t take that code. Try again.");
                }
            }
            let heard = errors.len();
            errors.extend(stderr.try_iter());
            if let Some(since) = checking {
                if errors.len() > heard && refused.is_none() {
                    refused = Some(Instant::now());
                }
                // Still running after saying what's wrong: it takes another.
                if refused.is_some_and(|at| at.elapsed() > CODE_REFUSED) {
                    let why = login_reason(&errors, entered.as_deref());
                    self.code_refused(why.as_deref().unwrap_or("That code wasn’t accepted. Try again."));
                    (checking, refused) = (None, None);
                } else if since.elapsed() > CODE_CHECK {
                    self.code_refused("Claude hasn’t answered yet. Try again, or finish in your browser.");
                    checking = None;
                }
            }
            if started.elapsed() > LOGIN {
                return stop(&mut child, "Claude sign-in timed out. Try again.");
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        if code == Some(0) {
            return Ok(None);
        }
        if let Ok(line) = stderr.recv_timeout(Duration::from_secs(1)) {
            errors.push(line);
            errors.extend(stderr.try_iter());
        }
        let reason = login_reason(&errors, entered.as_deref());
        Ok(Some(match reason {
            Some(reason) => format!("Claude sign-in didn’t finish: {}", reason.trim()),
            None => "Claude sign-in didn’t finish. Try again.".into(),
        }))
    }
    /// Claude's sign-in waits on the browser, or on the code its page shows.
    /// A code already entered stays entered when the page comes late.
    fn waiting_for_browser(&self, url: Option<&str>, line: &str) {
        let mut status = match url {
            Some(url) => Status::waiting_on(url, line),
            None => Status::of(State::Connecting, Some(line.to_owned())),
        };
        status.code = Some(self.status(Provider::Claude).code.unwrap_or(CodeEntry::Ready));
        self.publish(Provider::Claude, status);
    }
    fn take_code(&self, provider: Provider) -> Option<String> {
        self.slots.lock().unwrap().get_mut(provider.name())?.code.take()
    }
    /// The code wasn't taken, and the sign-in still waits.
    fn code_refused(&self, why: &str) {
        if let Some(slot) = self.slots.lock().unwrap().get_mut(Provider::Claude.name())
            && slot.status.code.is_some()
        {
            slot.status.code = Some(CodeEntry::Refused(why.to_owned()));
        }
        self.bump();
    }
}
/// Claude Code's own reason, never a line that carries its sign-in page or
/// any part of one, or of the code `entered`.
fn login_reason(errors: &[String], entered: Option<&str>) -> Option<String> {
    let parts: Vec<&str> = entered
        .into_iter()
        .flat_map(|code| code.split('#').chain([code]))
        .filter(|part| part.len() > 3)
        .collect();
    let secret = |line: &str| {
        ["://", "state=", "code=", "code_challenge", "token", "oauth"]
            .iter()
            .any(|part| line.to_lowercase().contains(part))
            || parts.iter().any(|part| line.contains(part))
    };
    errors.iter().rfind(|line| !line.trim().is_empty() && !secret(line)).map(|line| {
        let line = line.trim();
        line.strip_prefix("Couldn't log in: ").unwrap_or(line).chars().take(200).collect()
    })
}
/// Where Claude Code hands its sign-in page: a private folder holding the
/// `BROWSER` it runs (a script that only writes the page down) and the page.
struct Handoff {
    dir: PathBuf,
    script: PathBuf,
    page: PathBuf,
}
impl Handoff {
    fn new() -> std::io::Result<Self> {
        use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
        let dir = std::env::temp_dir().join(format!("pm-sign-in-{}", crate::runtime::unique()));
        std::fs::DirBuilder::new().mode(0o700).create(&dir)?;
        let handoff = Self { script: dir.join("open-sign-in-page"), page: dir.join("page"), dir };
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o700)
            .open(&handoff.script)?
            .write_all(b"#!/bin/sh\n[ -n \"$PM_SIGN_IN_PAGE\" ] && printf '%s\\n' \"$1\" >> \"$PM_SIGN_IN_PAGE\"\n")?;
        Ok(handoff)
    }
    /// The page, once the runtime handed it over.
    fn page(&self) -> Option<String> {
        let page = std::fs::read_to_string(&self.page).ok()?;
        let page = page.lines().next()?.trim();
        (!page.is_empty()).then(|| page.to_owned())
    }
}
impl Drop for Handoff {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}
/// The sign-ins now running: each one's process, and its hand-off folder.
/// Quitting ends the process without dropping anything, and Claude Code goes
/// on waiting for the browser by itself: what is here is ended at exit.
static SIGNING_IN: Mutex<BTreeMap<u32, PathBuf>> = Mutex::new(BTreeMap::new());
/// A running sign-in. It is reaped only under the lock, so an id listed is
/// never another process's.
struct SignIn(std::process::Child);
impl SignIn {
    fn start(command: &mut Command, handoff: &Path) -> std::io::Result<Self> {
        static AT_EXIT: std::sync::Once = std::sync::Once::new();
        extern "C" fn end() {
            end_sign_ins();
        }
        // SAFETY: the handler takes nothing and never unwinds.
        AT_EXIT.call_once(|| unsafe {
            libc::atexit(end);
        });
        let mut running = Self::running();
        let child = command.spawn()?;
        running.insert(child.id(), handoff.to_owned());
        Ok(Self(child))
    }
    fn running() -> std::sync::MutexGuard<'static, BTreeMap<u32, PathBuf>> {
        SIGNING_IN.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
    fn exited(&mut self) -> std::io::Result<Option<std::process::ExitStatus>> {
        let mut running = Self::running();
        let exited = self.0.try_wait()?;
        if exited.is_some() {
            running.remove(&self.0.id());
        }
        Ok(exited)
    }
    fn stop(&mut self) {
        let mut running = Self::running();
        crate::child::end(&mut self.0, Duration::ZERO);
        running.remove(&self.0.id());
    }
}
/// Ends every sign-in still waiting on the browser, as the app exits. Never
/// holds the exit up: a lock not free within a moment is left.
pub fn end_sign_ins() {
    for _ in 0..20 {
        let mut running = match SIGNING_IN.try_lock() {
            Ok(running) => running,
            Err(std::sync::TryLockError::Poisoned(running)) => running.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => {
                std::thread::sleep(Duration::from_millis(10));
                continue;
            }
        };
        for (process, handoff) in std::mem::take(&mut *running) {
            // SAFETY: the group of our own child, not yet reaped.
            unsafe { libc::kill(-(process as libc::pid_t), libc::SIGKILL) };
            let _ = std::fs::remove_dir_all(handoff);
        }
        return;
    }
}
/// A child's output, line by line as it comes.
fn lines(pipe: Option<impl Read + Send + 'static>) -> std::sync::mpsc::Receiver<String> {
    let (send, lines) = std::sync::mpsc::channel();
    if let Some(pipe) = pipe {
        std::thread::spawn(move || {
            for line in std::io::BufReader::new(pipe).lines().map_while(Result::ok) {
                if send.send(line).is_err() {
                    break;
                }
            }
        });
    }
    lines
}
/// Claude's sign-in page, only on Anthropic's own HTTPS hosts (a development
/// build's fake signs in on a loopback page).
fn trusted_claude_url(raw: &str, fake: bool) -> Option<String> {
    let url = url::Url::parse(raw).ok()?;
    if fake && url.scheme() == "http" && url.host_str() == Some("127.0.0.1") {
        return Some(url.to_string());
    }
    let host = url.host_str()?.to_lowercase();
    let trusted = ["claude.com", "claude.ai", "anthropic.com"]
        .iter()
        .any(|root| host == *root || host.ends_with(&format!(".{root}")));
    (url.scheme() == "https" && trusted && url.username().is_empty() && url.password().is_none())
        .then(|| url.to_string())
}
/// Whether this profile's home for `runtime` keeps a sign-in someone made
/// here, without reading any credential: Codex's `auth.json`; Claude
/// Code's credentials file, its Keychain item for this config dir, or the
/// account it saved. Whether it still works is the runtime's to say.
fn saved_sign_in(environment: &Environment, runtime: Runtime) -> bool {
    match runtime {
        Runtime::Codex => {
            let home = environment.profile.join("codex-runtime");
            home.join("auth.json").is_file() || home.join("auth.json.powermove-file-store").is_file()
        }
        // The person's own login, shared: theirs is saved, not Powermove's.
        Runtime::Claude if crate::auth_import::shared(environment, Provider::Claude) => true,
        Runtime::Claude => {
            let home = environment.profile.join("claude-runtime");
            let vars = BTreeMap::from([("CLAUDE_CONFIG_DIR".to_owned(), home.display().to_string())]);
            home.join(".credentials.json").is_file()
                || claude_account(&vars).is_object()
                || keychain_item(&claude_keychain_service(&home))
        }
    }
}
/// The Keychain item Claude Code keeps its sign-in in for a config dir:
/// `Claude Code-credentials-` and the first 8 hex of the dir's SHA-256.
pub fn claude_keychain_service(config_dir: &Path) -> String {
    use sha2::Digest as _;
    let digest = sha2::Sha256::digest(config_dir.display().to_string().as_bytes());
    let hex: String = digest.iter().take(4).map(|b| format!("{b:02x}")).collect();
    format!("Claude Code-credentials-{hex}")
}
/// Whether a generic Keychain item may exist. Asks only for its attributes,
/// never its secret, so nothing prompts.
fn keychain_item(service: &str) -> bool {
    let Ok(mut child) = Command::new("/usr/bin/security")
        .args(["find-generic-password", "-s", service])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        // No Keychain to ask (not macOS): nothing is saved there.
        return false;
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match child.try_wait() {
            // 44: no such item. Anything else (a locked or slow Keychain) is
            // no proof of absence, so a sign-in may be saved.
            Ok(Some(status)) => return status.code() != Some(44),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return true;
            }
        }
    }
}
fn text(value: &Value, limit: usize) -> Option<String> {
    value
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= limit)
        .map(str::to_owned)
}
fn trusted_auth_url(raw: &str) -> Result<String, String> {
    let url = url::Url::parse(raw).map_err(|e| e.to_string())?;
    let host = url.host_str().unwrap_or_default().to_lowercase();
    let trusted = ["chatgpt.com", "openai.com"]
        .iter()
        .any(|root| host == *root || host.ends_with(&format!(".{root}")));
    if url.scheme() == "https" && trusted && url.username().is_empty() && url.password().is_none() {
        Ok(url.to_string())
    } else {
        Err("Codex returned an unsafe ChatGPT sign-in URL.".into())
    }
}
/// The row's one line while a runtime downloads.
fn download_line(download: Download, runtime: &str) -> String {
    match download {
        Download::Receiving { .. } => match download.fraction() {
            Some(f) => format!("Downloading {runtime} · {}%", (f * 100.).floor() as u64),
            None => format!("Downloading {runtime}…"),
        },
        Download::Verifying => format!("Verifying {runtime}…"),
        Download::Installing => format!("Installing {runtime}…"),
        Download::Failed(why) => why.message(runtime),
    }
}
fn chatgpt_status(peer: &mut Peer) -> Result<Status, String> {
    let read = peer.request("account/read", json!({"refreshToken":false}), REQUEST)?;
    let account = &read["account"];
    if account["type"] == "apiKey" {
        // Codex signed in with an OpenAI API key (the second way in under Settings › Providers).
        return Ok(Status {
            api_key: true,
            ..Status::of(State::Connected, None)
        });
    }
    if account["type"] != "chatgpt" {
        return Ok(Status::of(State::Disconnected, None));
    }
    Ok(Status {
        email: text(&account["email"], 320),
        plan: text(&account["planType"], 80).map(|p| plan_name(&p)),
        ..Status::of(State::Connected, None)
    })
}
fn chatgpt_models(peer: &mut Peer) -> Result<Vec<Model>, String> {
    let mut models = Vec::<Model>::new();
    // Whether each model takes sound, as Codex's list says (`crate::hearing`).
    let mut hears = std::collections::BTreeMap::new();
    let mut seen = vec![];
    let mut cursor = None::<String>;
    for _ in 0..5 {
        let mut params = json!({"limit":100,"includeHidden":false});
        if let Some(cursor) = &cursor {
            params["cursor"] = json!(cursor);
        }
        let page = peer.request("model/list", params, REQUEST)?;
        let entries = page["data"].as_array().ok_or("Codex returned an invalid model list.")?;
        for entry in entries {
            let id = entry["model"].as_str().or(entry["id"].as_str());
            let Some(id) = id.filter(|id| is_valid_model_id(id)) else {
                continue;
            };
            if let Some(inputs) = entry["inputModalities"].as_array() {
                let audio = inputs
                    .iter()
                    .any(|m| m.as_str().is_some_and(|m| m.eq_ignore_ascii_case("audio")));
                hears.insert(id.to_owned(), audio);
            }
            if entry["hidden"] == true || models.iter().any(|m| m.id == id) {
                continue;
            }
            let name = text(&entry["displayName"], 120);
            models.push(Model {
                id: id.into(),
                label: codex_model_label(name.as_deref().unwrap_or(id)),
                efforts: entry["supportedReasoningEfforts"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|e| text(&e["reasoningEffort"], 16))
                    .collect(),
                default: entry["isDefault"] == true,
                aliases: vec![],
                default_effort: text(&entry["defaultReasoningEffort"], 16),
            });
        }
        if page["nextCursor"].is_null() {
            if models.is_empty() {
                return Err("Codex returned no usable models.".into());
            }
            crate::hearing::codex_inputs(hears);
            return Ok(models);
        }
        let next = text(&page["nextCursor"], 500)
            .filter(|c| !seen.contains(c))
            .ok_or("Codex returned an invalid model list cursor.")?;
        cursor = Some(next.clone());
        seen.push(next);
    }
    Err("Codex returned too many model list pages.".into())
}

/// A display name for GPT model identifiers; preserves other model names.
pub fn codex_model_label(label: &str) -> String {
    let Some((_, rest)) = label.split_once('-').filter(|(family, _)| family.eq_ignore_ascii_case("gpt")) else {
        return label.to_owned();
    };
    let (version, tier) = rest.split_once(['-', ' ']).unwrap_or((rest, ""));
    if !version.split('.').all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit())) {
        return label.to_owned();
    }
    let tier = tier.trim_start();
    if let Some(first) = tier.chars().next() {
        format!("GPT-{version} {}{}", first.to_ascii_uppercase(), &tier[first.len_utf8()..])
    } else {
        format!("GPT-{version}")
    }
}
/// `None` once the login finished; otherwise why it didn't.
fn wait_for_login(
    peer: &mut Peer,
    login: &str,
    cancel: &AtomicBool,
) -> Result<Option<String>, String> {
    let deadline = Instant::now() + LOGIN;
    let outcome = loop {
        if cancel.load(Ordering::Acquire) {
            break Some("Sign-in was cancelled.".to_owned());
        }
        if Instant::now() > deadline {
            break Some("ChatGPT sign-in timed out. Try connecting again.".to_owned());
        }
        match peer.lines.recv_timeout(Duration::from_millis(100)) {
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => {
                return Err("The ChatGPT runtime stopped during sign-in.".into());
            }
            Ok(line) => {
                let message = serde_json::from_str::<Value>(&line).unwrap_or_default();
                // Only this login's own completion: a token refresh or
                // another login moves the account too, and Sign In Again's
                // old sign-in is still there meanwhile.
                if message["method"] == "account/login/completed"
                    && message["params"]["loginId"] == login
                {
                    break (message["params"]["success"] == false).then(|| {
                        text(&message["params"]["error"], DETAIL_LIMIT)
                            .unwrap_or_else(|| "ChatGPT sign-in was not completed.".to_owned())
                    });
                }
            }
        }
    };
    if outcome.is_some() {
        let _ = peer.request("account/login/cancel", json!({"loginId":login}), REQUEST);
    }
    Ok(outcome)
}
/// A provider's plan id as Settings shows it: "plus" → "Plus", "max" →
/// "Max", "team_pro" → "Team Pro".
pub fn plan_name(id: &str) -> String {
    id.split(['_', '-', ' '])
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut c = w.chars();
            c.next()
                .map(|f| f.to_uppercase().chain(c).collect::<String>())
                .unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(" ")
}
/// Claude Code's own report of its sign-in.
pub(crate) fn claude_status_of(binary: &PathBuf, vars: &BTreeMap<String, String>) -> Result<Status, String> {
    claude_status(binary, vars, &AtomicBool::new(false))
}
/// Claude Code may run on Settings › Providers' Anthropic key only when its
/// own status says plainly that it is signed out: a timeout, an error, an
/// unreadable answer or "checking" never moves a signed-in person onto a
/// metered key. The launch and the picker use this one condition.
pub fn claude_key_fallback(status: &Result<Status, String>) -> bool {
    matches!(status, Ok(status) if status.state == State::Disconnected)
}
fn claude_status(
    binary: &PathBuf,
    vars: &BTreeMap<String, String>,
    cancel: &AtomicBool,
) -> Result<Status, String> {
    claude_status_within(binary, vars, REQUEST, cancel)
}
fn claude_status_within(
    binary: &PathBuf,
    vars: &BTreeMap<String, String>,
    wait: Duration,
    cancel: &AtomicBool,
) -> Result<Status, String> {
    let (code, output) = run(binary, &["auth", "status"], vars, wait, cancel)?;
    if matches!(code, Some(126 | 127)) {
        return Err("Claude could not be started. Check its installation and try again.".into());
    }
    let value = serde_json::from_str::<Value>(output.trim())
        .map_err(|_| "Claude Code did not return an account status.")?;
    match value["loggedIn"].as_bool() {
        Some(false) => return Ok(Status::of(State::Disconnected, None)),
        Some(true) => {}
        None => return Err("Claude Code did not return an account status.".into()),
    }
    let account = claude_account(vars);
    Ok(Status {
        email: text(&value["email"], 320).or_else(|| text(&account["emailAddress"], 320)),
        // The plan in words; how it signed in (`authMethod`, e.g. a token) is
        // no plan and never shown.
        plan: text(&value["subscriptionType"], 80).map(|p| claude_plan(&p, &account)),
        ..Status::of(State::Connected, None)
    })
}
/// The `oauthAccount` Claude Code keeps in its config file in our
/// `CLAUDE_CONFIG_DIR` (`.config.json` when present, else `.claude.json`),
/// or null. Never its credentials, which may live in the Keychain. On the
/// person's shared login, theirs (who it is), where their Claude Code keeps
/// it: `~/.claude.json` for the default store, else in the store's folder.
fn claude_account(vars: &BTreeMap<String, String>) -> Value {
    // A config dir's `.config.json` when present, else `file`.
    let account = |dir: &Path, file: PathBuf| {
        let legacy = dir.join(".config.json");
        std::fs::read(if legacy.is_file() { legacy } else { file })
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .map(|config| config["oauthAccount"].clone())
            .unwrap_or_default()
    };
    let Some(dir) = vars.get("CLAUDE_CONFIG_DIR").map(PathBuf::from) else {
        return Value::Null;
    };
    // A shared login's account is the person's, whatever an earlier
    // sign-in of Powermove's own left in its config.
    let shared = match vars.get("CLAUDE_SECURESTORAGE_CONFIG_DIR").map(PathBuf::from) {
        Some(store) if !store.as_os_str().is_empty() => account(&store, store.join(".claude.json")),
        Some(_) => vars.get("HOME").map(PathBuf::from).map_or(Value::Null, |home| {
            account(&home.join(".claude"), home.join(".claude.json"))
        }),
        None => Value::Null,
    };
    if shared.is_object() {
        return shared;
    }
    account(&dir, dir.join(".claude.json"))
}
/// Claude Code says "max" for both $100 and $200 plans; the rate-limit tier
/// its bootstrap stores in `oauthAccount` tells them apart: 20x is Ultra, 5x
/// is Max. An unknown tier keeps the plain name rather than guess.
fn claude_plan(subscription: &str, account: &Value) -> String {
    let tier = text(&account["organizationRateLimitTier"], 80)
        .or_else(|| text(&account["userRateLimitTier"], 80));
    match (subscription, tier.as_deref()) {
        ("max", Some("default_claude_max_20x")) => "Ultra".into(),
        ("max", Some("default_claude_max_5x")) => "Max".into(),
        _ => plan_name(subscription),
    }
}
/// Claude Code answers an initialize control request without a user prompt.
fn claude_models(
    binary: &PathBuf,
    vars: BTreeMap<String, String>,
    timeout: Duration,
) -> Result<Vec<Model>, String> {
    let mut peer = Peer::start(
        binary,
        &[
            "--print",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--verbose",
            "--tools",
            "",
            "--setting-sources",
            "",
        ],
        vars,
    )?;
    peer.write(&json!({"type":"control_request","request_id":"models",
        "request":{"subtype":"initialize"}}))?;
    let timed_out = "Claude model discovery timed out.";
    let deadline = Instant::now() + timeout;
    loop {
        let wait = deadline
            .checked_duration_since(Instant::now())
            .ok_or(timed_out)?;
        let line = peer.lines.recv_timeout(wait).map_err(|error| match error {
            RecvTimeoutError::Timeout => timed_out,
            RecvTimeoutError::Disconnected => "Claude Code exited before returning models.",
        })?;
        let message = serde_json::from_str::<Value>(&line).unwrap_or_default();
        if message["type"] != "control_response" || message["response"]["request_id"] != "models" {
            continue;
        }
        let reply = &message["response"];
        if reply["subtype"] != "success" {
            return Err("Claude Code rejected the model discovery request.".into());
        }
        let list = reply["response"]["models"]
            .as_array()
            .ok_or("Claude Code's model discovery reply is missing the model list.")?;
        let models = claude_listing(list.iter());
        if models.is_empty() {
            return Err("Claude Code returned no usable models.".into());
        }
        return Ok(models);
    }
}
/// The family and version a Claude model id names: `claude-opus-5-5` →
/// ("opus", "5.5"), `claude-opus-5-5[1m]` the same, `claude-3-5-sonnet-20241022`
/// → ("sonnet", "3.5"). A dated snapshot suffix is no part of the version.
fn claude_version(id: &str) -> Option<(String, String)> {
    let rest = id.strip_prefix("claude-")?;
    let rest = rest.split('[').next().unwrap_or(rest);
    let parts: Vec<&str> = rest.split('-').collect();
    let family = parts
        .iter()
        .find(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphabetic()))?;
    let version: Vec<&str> = parts
        .iter()
        .copied()
        .filter(|p| (1..=2).contains(&p.len()) && p.chars().all(|c| c.is_ascii_digit()))
        .collect();
    (!version.is_empty()).then(|| (family.to_ascii_lowercase(), version.join(".")))
}
/// A display name with its version after the family word ("Opus (1M context)"
/// → "Opus 5.5 (1M context)"); a name that is not the family's, or already
/// carries the version, stays as given.
fn versioned(name: &str, family: &str, version: &str) -> String {
    if let Some((first, suffix)) = name.split_once('-')
        && first.eq_ignore_ascii_case(family)
        && let Some(tail) = suffix.strip_prefix(version)
        && (tail.is_empty() || tail.starts_with([' ', '(']))
    {
        return format!("{first} {version}{tail}");
    }
    if name.contains(version) {
        return name.to_owned();
    }
    let first = name.split_whitespace().next().unwrap_or_default();
    if !first.eq_ignore_ascii_case(family) {
        return name.to_owned();
    }
    format!("{first} {version}{}", &name[first.len()..])
}
/// Claude Code's model list as the pickers show it: one row per model under
/// its own name. Claude's own "Default (recommended)" row is no model; the
/// model it resolves to is marked as the default instead.
fn claude_listing<'a>(entries: impl Iterator<Item = &'a Value>) -> Vec<Model> {
    let entries: Vec<&Value> = entries.collect();
    let valid = |v: &Value| {
        v.as_str()
            .filter(|id| is_valid_model_id(id))
            .map(str::to_owned)
    };
    let default = entries
        .iter()
        .find(|e| e["value"] == "default")
        .and_then(|e| valid(&e["resolvedModel"]));
    let mut models = Vec::<Model>::new();
    for entry in entries {
        let Some(id) = valid(&entry["value"]) else {
            continue;
        };
        let resolved = valid(&entry["resolvedModel"]).filter(|r| *r != id);
        if id == "default" {
            continue;
        }
        if models.iter().any(|m| m.id == id || m.aliases.contains(&id)) {
            continue;
        }
        let efforts = entry["supportedEffortLevels"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|e| text(e, 16))
            .collect::<Vec<_>>();
        // Two names for one resolved model: the first listed keeps it.
        let resolved = resolved.filter(|r| !models.iter().any(|m| m.aliases.contains(r)));
        let is_default = default
            .as_ref()
            .is_some_and(|d| *d == id || resolved.as_ref() == Some(d))
            && !models.iter().any(|m| m.default);
        // Claude Code names its aliases without a version ("Opus"); the
        // picker shows the one it runs, read from the id the alias resolves
        // to (`claude-opus-5-5` → "Opus 5.5"). The alias stays the value.
        let named = text(&entry["displayName"], 120).unwrap_or_else(|| id.clone());
        let label = resolved
            .as_deref()
            .or(Some(id.as_str()))
            .and_then(claude_version)
            .map_or_else(
                || named.clone(),
                |(family, version)| versioned(&named, &family, &version),
            );
        models.push(Model {
            label,
            id,
            efforts,
            default: is_default,
            aliases: resolved.into_iter().collect(),
            default_effort: None,
        });
    }
    // A default no listed row names still shows, under its own id.
    if let Some(d) = default.filter(|d| !models.iter().any(|m| m.default || m.id == *d)) {
        let efforts = models
            .first()
            .map(|m| m.efforts.clone())
            .unwrap_or_default();
        models.insert(
            0,
            Model {
                id: d.clone(),
                label: claude_version(&d).map_or_else(
                    || d.clone(),
                    |(mut family, version)| {
                        family[..1].make_ascii_uppercase();
                        format!("{family} {version}")
                    },
                ),
                efforts,
                default: true,
                aliases: vec![],
                default_effort: None,
            },
        );
    }
    models
}
/// A short-lived newline-JSON peer. Dropping it ends the process.
pub(crate) struct Peer {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
    next: u64,
}
impl Peer {
    pub(crate) fn start(
        binary: &PathBuf,
        args: &[&str],
        vars: BTreeMap<String, String>,
    ) -> Result<Self, String> {
        let mut child = crate::child::own_group(
            Command::new(binary)
                .args(args)
                .env_clear()
                .envs(vars)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null()),
        )
        .spawn()
        .map_err(|e| format!("The agent runtime could not be started: {e}"))?;
        let stdin = child.stdin.take().ok_or("Runtime stdin is unavailable")?;
        let stdout = child.stdout.take().ok_or("Runtime stdout is unavailable")?;
        let (sender, lines) = mpsc::channel();
        std::thread::Builder::new()
            .name("pm-agent-account-read".into())
            .spawn(move || {
                for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                    if sender.send(line).is_err() {
                        break;
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            child,
            stdin: Some(stdin),
            lines,
            next: 1,
        })
    }
    fn write(&mut self, message: &Value) -> Result<(), String> {
        let stdin = self.stdin.as_mut().ok_or("The agent runtime stopped responding.")?;
        writeln!(stdin, "{message}")
            .and_then(|_| stdin.flush())
            .map_err(|_| "The agent runtime stopped responding.".to_owned())
    }
    pub(crate) fn notify(&mut self, method: &str, params: Value) -> Result<(), String> {
        self.write(&json!({"method":method,"params":params}))
    }
    pub(crate) fn request(&mut self, method: &str, params: Value, wait: Duration) -> Result<Value, String> {
        let id = self.next;
        self.next += 1;
        self.write(&json!({"method":method,"id":id,"params":params}))?;
        let deadline = Instant::now() + wait;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let line = self
                .lines
                .recv_timeout(left)
                .map_err(|_| "The agent runtime stopped responding.".to_owned())?;
            let message = serde_json::from_str::<Value>(&line).unwrap_or_default();
            if message["id"] != id {
                continue;
            }
            return match message["error"]["message"].as_str() {
                Some(error) => Err(error.chars().take(DETAIL_LIMIT).collect()),
                None => Ok(message["result"].clone()),
            };
        }
    }
}
impl Drop for Peer {
    fn drop(&mut self) {
        self.stdin.take();
        crate::child::end(&mut self.child, Duration::ZERO);
    }
}
/// Runs one CLI step, bounded and cancellable. Returns its code and combined output.
fn run(
    binary: &PathBuf,
    args: &[&str],
    vars: &BTreeMap<String, String>,
    wait: Duration,
    cancel: &AtomicBool,
) -> Result<(Option<i32>, String), String> {
    let mut child = crate::child::own_group(
        Command::new(binary)
            .args(args)
            .env_clear()
            .envs(vars)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped()),
    )
    .spawn()
    .map_err(|e| format!("The agent runtime could not be started: {e}"))?;
    let collect = |mut pipe: Box<dyn Read + Send>| {
        std::thread::spawn(move || {
            let mut text = String::new();
            let _ = pipe.read_to_string(&mut text);
            text
        })
    };
    let out = collect(Box::new(child.stdout.take().ok_or("Runtime stdout")?));
    let err = collect(Box::new(child.stderr.take().ok_or("Runtime stderr")?));
    let deadline = Instant::now() + wait;
    let code = loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            break status.code();
        }
        if cancel.load(Ordering::Acquire) || Instant::now() > deadline {
            crate::child::end(&mut child, Duration::ZERO);
            return Err("Sign-in was cancelled or timed out. Try again.".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let mut output = out.join().unwrap_or_default();
    if output.trim().is_empty() {
        output = err.join().unwrap_or_default();
    }
    Ok((code, output))
}
#[cfg(test)]
mod tests {
    /// Item 6: Claude Code moves to the Anthropic key only on an explicit
    /// signed-out status, never on a timeout, an error or "checking".
    #[test]
    fn claude_falls_back_to_the_key_only_on_an_explicit_signed_out_status() {
        let of = |state| Ok(Status::of(state, None));
        assert!(claude_key_fallback(&of(State::Disconnected)));
        for state in [State::Connected, State::Unavailable, State::Checking, State::Connecting] {
            assert!(!claude_key_fallback(&of(state)), "{state:?}");
        }
        assert!(!claude_key_fallback(&Err("Claude Code did not return an account status.".into())));
    }
    use super::*;
    #[test]
    fn a_plan_reads_as_words() {
        assert_eq!(plan_name("plus"), "Plus");
        assert_eq!(plan_name("max"), "Max");
        assert_eq!(plan_name("team_pro"), "Team Pro");
    }
    /// Claude Code 2.1.280's bootstrap merges the server's tiers into
    /// `oauthAccount` in the config file; `auth status` says "max" for both.
    #[test]
    fn claude_max_reads_as_ultra_or_max_by_its_rate_limit_tier() {
        let account = |org: Value, user: Value| {
            json!({"accountUuid":"a","emailAddress":"person@example.com",
                "organizationType":"claude_max","organizationRateLimitTier":org,
                "userRateLimitTier":user,"seatTier":null})
        };
        let max20 = json!("default_claude_max_20x");
        let max5 = json!("default_claude_max_5x");
        assert_eq!(claude_plan("max", &account(max20.clone(), Value::Null)), "Ultra");
        assert_eq!(claude_plan("max", &account(max5.clone(), Value::Null)), "Max");
        assert_eq!(claude_plan("max", &account(Value::Null, max20.clone())), "Ultra");
        assert_eq!(claude_plan("max", &account(Value::Null, max5)), "Max");
        // Unknown or missing tier: today's label, never a guess.
        assert_eq!(claude_plan("max", &account(json!("default_claude_zero"), Value::Null)), "Max");
        assert_eq!(claude_plan("max", &account(Value::Null, Value::Null)), "Max");
        assert_eq!(claude_plan("max", &Value::Null), "Max");
        // Other plans keep their names whatever the tier.
        assert_eq!(claude_plan("pro", &account(max20.clone(), Value::Null)), "Pro");
        assert_eq!(claude_plan("team", &account(max20, Value::Null)), "Team");
        assert_eq!(claude_plan("enterprise", &Value::Null), "Enterprise");
    }
    #[test]
    fn claude_status_reads_the_tier_from_its_own_config_dir() {
        let fake = FakeClaude::new();
        let dir = fake.0.join("claude-runtime");
        std::fs::create_dir(&dir).unwrap();
        let mut vars = fake.vars("");
        vars.insert("CLAUDE_CONFIG_DIR".into(), dir.display().to_string());
        vars.insert(
            "STATUS".into(),
            r#"{"loggedIn":true,"authMethod":"claude.ai","email":"person@example.com","subscriptionType":"max"}"#.into(),
        );
        let plan = |vars: &BTreeMap<String, String>| claude_status_of(&fake.binary(), vars).unwrap().plan;
        // No config yet (bootstrap hasn't run): today's label.
        assert_eq!(plan(&vars).as_deref(), Some("Max"));
        let config = |tier: &str| {
            json!({"oauthAccount":{"accountUuid":"a","organizationRateLimitTier":tier}}).to_string()
        };
        std::fs::write(dir.join(".claude.json"), config("default_claude_max_20x")).unwrap();
        assert_eq!(plan(&vars).as_deref(), Some("Ultra"));
        std::fs::write(dir.join(".claude.json"), config("default_claude_max_5x")).unwrap();
        assert_eq!(plan(&vars).as_deref(), Some("Max"));
        // Claude Code prefers a legacy `.config.json` when it exists.
        std::fs::write(dir.join(".config.json"), config("default_claude_max_20x")).unwrap();
        assert_eq!(plan(&vars).as_deref(), Some("Ultra"));
        // An unreadable config keeps today's label.
        std::fs::write(dir.join(".config.json"), "{").unwrap();
        assert_eq!(plan(&vars).as_deref(), Some("Max"));
    }
    #[test]
    fn sign_in_urls_stay_on_the_providers_own_https_hosts() {
        assert!(trusted_auth_url("https://auth.openai.com/login").is_ok());
        for bad in [
            "http://chatgpt.com/",
            "https://chatgpt.com.example.invalid/",
            "https://notopenai.com/",
            "https://user@openai.com/",
        ] {
            assert!(trusted_auth_url(bad).is_err(), "{bad}");
        }
    }
    #[test]
    fn claudes_default_row_is_no_model_and_marks_the_model_it_resolves_to() {
        // Claude Code 2.1's own initialize answer, trimmed to the read fields.
        let e = |value: &str, resolved: &str, name: &str| {
            json!({"value":value,"resolvedModel":resolved,"displayName":name,
                "supportedEffortLevels":["low","high"]})
        };
        let listed = [
            e("default", "claude-opus-5-5", "Default (recommended)"),
            e("opus", "claude-opus-5-5", "Opus"),
            e("fable", "claude-fable-5-2", "Fable"),
            e("sonnet", "claude-sonnet-5-5", "Sonnet"),
        ];
        let models = claude_listing(listed.iter());
        let rows: Vec<_> = models
            .iter()
            .map(|m| (m.id.as_str(), m.label.as_str(), m.default))
            .collect();
        assert_eq!(
            rows,
            [
                ("opus", "Opus 5.5", true),
                ("fable", "Fable 5.2", false),
                ("sonnet", "Sonnet 5.5", false)
            ]
        );
        assert_eq!(models[0].aliases, ["claude-opus-5-5"]);
        assert_eq!(models[0].efforts, ["low", "high"]);
        // A default no row names is still listed, under its id.
        // A 1M-context variant keeps its note after the version; a name
        // that is not the family's is left as given.
        let wide =
            claude_listing([e("opus[1m]", "claude-opus-5-5[1m]", "Opus (1M context)")].iter());
        assert_eq!(wide[0].label, "Opus 5.5 (1M context)");
        assert_eq!(wide[0].id, "opus[1m]");
        assert_eq!(versioned("Opus-5.5 (1M context)", "opus", "5.5"), "Opus 5.5 (1M context)");
        assert_eq!(versioned("Best", "opus", "5.5"), "Best");
        assert_eq!(
            claude_version("claude-3-5-sonnet-20241022"),
            Some(("sonnet".into(), "3.5".into()))
        );
        let only = claude_listing([e("default", "claude-next", "Default (recommended)")].iter());
        assert_eq!(
            (only[0].id.as_str(), only[0].default),
            ("claude-next", true)
        );
        let only = claude_listing([e("default", "claude-haiku-4-5", "Default (recommended)")].iter());
        assert_eq!((only[0].id.as_str(), only[0].label.as_str()), ("claude-haiku-4-5", "Haiku 4.5"));
    }

    struct FakeClaude(PathBuf);
    impl FakeClaude {
        fn new() -> Self {
            use std::os::unix::fs::PermissionsExt;

            let root = std::env::temp_dir().join(format!("pm-claude-{}", crate::runtime::unique()));
            std::fs::create_dir(&root).unwrap();
            let binary = root.join("claude");
            std::fs::write(
                &binary,
                r#"#!/bin/sh
if [ "$*" = "auth status" ]; then
    if [ -n "$STATUS" ]; then printf '%s\n' "$STATUS"; exit; fi
    printf '%s\n' '{"loggedIn":true,"subscriptionType":"pro"}'
    exit
fi
IFS= read -r request
case "$request" in *'"request_id":"models"'*'"subtype":"initialize"'*) ;; *) exit 2 ;; esac
case "$DISCOVERY" in
    slow) exec /bin/sleep 10 ;;
    exit) exit 1 ;;
    *) printf '%s\n' "$DISCOVERY" ;;
esac
"#,
            )
            .unwrap();
            std::fs::set_permissions(binary, std::fs::Permissions::from_mode(0o755)).unwrap();
            Self(root)
        }
        fn binary(&self) -> PathBuf {
            self.0.join("claude")
        }
        fn vars(&self, answer: &str) -> BTreeMap<String, String> {
            [("DISCOVERY".into(), answer.into())].into()
        }
    }
    impl Drop for FakeClaude {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    // The public model fields from Claude Code 2.1.325's initialize reply.
    fn claude_reply() -> String {
        let models: Vec<_> = [
            ("default", "claude-opus-5-5", "Default (recommended)"),
            ("opus", "claude-opus-5-5", "Opus 5.5"),
            ("fable", "claude-fable-5-2", "Fable 5.2"),
            ("sonnet", "claude-sonnet-5-5", "Sonnet 5.5"),
            ("haiku", "claude-haiku-5-5", "Haiku 5.5"),
            ("claude-fable-5-1", "claude-fable-5-1", "Fable 5.1"),
            ("claude-haiku-4-5-20251001", "claude-haiku-4-5-20251001", "Haiku 4.5"),
            ("claude-sonnet-5", "claude-sonnet-5", "Sonnet 5"),
            ("claude-opus-5", "claude-opus-5", "Opus 5"),
            ("claude-fable-5", "claude-fable-5", "Fable 5"),
            ("claude-opus-4-8", "claude-opus-4-8", "Opus 4.8"),
            ("claude-opus-4-7", "claude-opus-4-7", "Opus 4.7"),
            ("claude-opus-4-6", "claude-opus-4-6", "Opus 4.6"),
            ("claude-sonnet-4-6", "claude-sonnet-4-6", "Sonnet 4.6"),
        ]
        .map(|(value, resolved, name)| {
            json!({"value":value,"resolvedModel":resolved,"displayName":name})
        })
        .into();
        json!({"type":"control_response","response":{
            "request_id":"models","subtype":"success","response":{"models":models}
        }})
        .to_string()
    }

    #[test]
    fn claude_discovery_reads_all_real_models_and_marks_the_default() {
        let fake = FakeClaude::new();
        let models = claude_models(&fake.binary(), fake.vars(&claude_reply()), MODELS).unwrap();
        assert_eq!(models.len(), 13);
        assert_eq!(
            (models[0].id.as_str(), models[0].label.as_str()),
            ("opus", "Opus 5.5")
        );
        assert!(models[0].default);
        assert!(!models[1..].iter().any(|model| model.default));
        assert_eq!(models[1].label, "Fable 5.2");
        assert_eq!(models[2].label, "Sonnet 5.5");
        assert_eq!(models[3].label, "Haiku 5.5");
        assert_eq!(models[12].id, "claude-sonnet-4-6");
    }

    #[test]
    fn claude_discovery_distinguishes_a_timeout_from_an_exited_process() {
        let fake = FakeClaude::new();
        let binary = fake.binary();
        let slow = claude_models(&binary, fake.vars("slow"), Duration::from_millis(150));
        assert!(slow.unwrap_err().contains("timed out"));
        let exited = claude_models(&binary, fake.vars("exit"), MODELS);
        assert!(exited.unwrap_err().contains("exited"));
    }

    #[test]
    fn claude_publishes_discovery_progress_until_the_failure_status_arrives() {
        let fake = FakeClaude::new();
        let source = Arc::new(Mutex::new(std::sync::Weak::<Accounts>::new()));
        let read = source.clone();
        let (send, changes) = mpsc::channel();
        let provider = Provider::Claude;
        let accounts = Accounts::new(
            Environment {
                profile: fake.0.join("profile"),
                vars: [
                    ("CLAUDE_BINARY".into(), fake.binary().display().to_string()),
                    ("DISCOVERY".into(), "exit".into()),
                ]
                .into(),
                ..Default::default()
            },
            Arc::new(|_| panic!("a refresh never opens a browser")),
            Arc::new(move || {
                if let Some(accounts) = read.lock().unwrap().upgrade() {
                    let _ = send.send((
                        accounts.finding_models(provider),
                        accounts.status(provider).detail,
                    ));
                }
            }),
        );
        *source.lock().unwrap() = Arc::downgrade(&accounts);
        accounts.refresh(provider);
        let wait = Duration::from_secs(5);
        assert_eq!(changes.recv_timeout(wait).unwrap(), (true, None));
        let (finding, detail) = changes.recv_timeout(wait).unwrap();
        assert!(!finding);
        assert!(detail.unwrap().contains("exited"));
    }

    #[test]
    fn claude_failed_refresh_keeps_the_last_good_catalog_and_reports_why() {
        let fake = FakeClaude::new();
        let mut accounts = Accounts::new(
            Environment {
                profile: fake.0.join("profile"),
                vars: [
                    ("CLAUDE_BINARY".into(), fake.binary().display().to_string()),
                    ("DISCOVERY".into(), claude_reply()),
                ]
                .into(),
                ..Default::default()
            },
            Arc::new(|_| panic!("a refresh never opens a browser")),
            Arc::new(|| {}),
        );
        let cancel = AtomicBool::default();
        let provider = Provider::Claude;
        assert_eq!(
            accounts.run(provider, Job::Refresh, &cancel).state,
            State::Connected
        );
        let good = accounts.models(provider);
        assert_eq!(good.len(), 13);
        for (answer, reason) in [
            ("exit", "exited"),
            ("slow", "timed out"),
            (
                r#"{"type":"control_response","response":{"request_id":"models","subtype":"error"}}"#,
                "rejected",
            ),
            (
                r#"{"type":"control_response","response":{"request_id":"models","subtype":"success","response":{}}}"#,
                "missing",
            ),
            (
                r#"{"type":"control_response","response":{"request_id":"models","subtype":"success","response":{"models":[]}}}"#,
                "no usable models",
            ),
        ] {
            Arc::get_mut(&mut accounts)
                .unwrap()
                .environment
                .vars
                .insert("DISCOVERY".into(), answer.into());
            let timeout = if answer == "slow" {
                Duration::from_millis(150)
            } else {
                MODELS
            };
            let status = accounts.claude(Job::Refresh, &cancel, timeout).unwrap();
            assert_eq!(accounts.models(provider), good, "{answer}");
            assert_eq!(status.state, State::Connected);
            let detail = status.detail.unwrap();
            assert!(detail.contains(reason), "{detail}");
            assert!(detail.contains("last known"), "{detail}");
        }
    }
    #[test]
    fn a_chatgpt_sign_in_waits_for_its_own_completion() {
        use std::os::unix::fs::PermissionsExt;
        let fake = FakeClaude::new();
        let codex = fake.0.join("codex");
        std::fs::write(
            &codex,
            r#"#!/usr/bin/python3
import json, sys
print(json.dumps({'method': 'account/updated', 'params': {'authMode': 'chatgpt'}}), flush=True)
print(json.dumps({'method': 'account/login/completed', 'params': {'loginId': 'other', 'success': True}}), flush=True)
for line in sys.stdin:
    r = json.loads(line)
    if r.get('id') is not None:
        print(json.dumps({'id': r['id'], 'result': {}}), flush=True)
"#,
        )
        .unwrap();
        std::fs::set_permissions(&codex, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut peer = Peer::start(&codex, &["app-server"], BTreeMap::new()).unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let later = cancel.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(500));
            later.store(true, Ordering::Release);
        });
        let outcome = wait_for_login(&mut peer, "mine", &cancel).unwrap();
        assert_eq!(outcome.as_deref(), Some("Sign-in was cancelled."));
    }
    /// App Server that answers slowly, has no model list, and signs in at once.
    const SLOW_CODEX: &str = r#"#!/usr/bin/python3
import json, os, sys, time
flag = os.path.join(os.environ['CODEX_HOME'], 'in')
for line in sys.stdin:
    r = json.loads(line)
    m, i = r.get('method'), r.get('id')
    if m == 'account/read':
        time.sleep(0.3)
        a = {'type': 'chatgpt', 'email': 'user@example.invalid'} if os.path.exists(flag) else None
        print(json.dumps({'id': i, 'result': {'account': a}}), flush=True)
    elif m == 'account/login/start':
        open(flag, 'w').close()
        print(json.dumps({'id': i, 'result': {'loginId': 'l', 'authUrl': 'https://chatgpt.com/auth'}}), flush=True)
        print(json.dumps({'method': 'account/login/completed', 'params': {'loginId': 'l', 'success': True}}), flush=True)
    elif m == 'model/list':
        print(json.dumps({'id': i, 'error': {'code': -32601, 'message': 'no models'}}), flush=True)
    elif i is not None:
        print(json.dumps({'id': i, 'result': {}}), flush=True)
"#;
    #[test]
    fn chatgpt_discovery_keeps_the_installed_codex_catalog_across_failure() {
        use std::os::unix::fs::PermissionsExt;
        let fake = FakeClaude::new();
        let codex = fake.0.join("codex");
        let script = r#"#!/usr/bin/python3
import json, os, sys
for line in sys.stdin:
    r = json.loads(line)
    m, i = r.get('method'), r.get('id')
    if i is None:
        continue
    answer = {'id': i, 'result': {}}
    if m == 'account/read':
        answer['result'] = {'account': {'type': 'chatgpt'}}
    elif m == 'model/list':
        mode = os.environ.get('DISCOVERY')
        if mode == 'error':
            del answer['result']
            answer['error'] = {'code': -32601, 'message': 'no models'}
        elif mode != 'malformed':
            answer['result'] = {'data': [] if mode == 'empty' else [
                {'model': 'gpt-6.2-sol', 'displayName': 'GPT-6.2-Sol', 'isDefault': True,
                 'supportedReasoningEfforts': [{'reasoningEffort': 'low'}],
                 'defaultReasoningEffort': 'low'},
                {'model': 'gpt-6.2-astra', 'displayName': 'GPT-6.2-Astra', 'isDefault': False},
                {'model': 'gpt-6.1-terra', 'displayName': 'GPT-6.1 Terra', 'isDefault': False},
                {'model': 'gpt-6.1-sol', 'displayName': 'GPT-6.1-Sol'},
                {'model': 'gpt-6-astra', 'displayName': 'GPT-6-Astra'},
                {'model': 'gpt-5.6-terra'}
            ]}
    print(json.dumps(answer), flush=True)
"#;
        std::fs::write(&codex, script).unwrap();
        std::fs::set_permissions(&codex, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut accounts = Accounts::new(
            Environment {
                profile: fake.0.join("profile"),
                vars: [("CODEX_BINARY".into(), codex.display().to_string())].into(),
                ..Default::default()
            },
            Arc::new(|_| panic!("a refresh never opens a browser")),
            Arc::new(|| {}),
        );
        let provider = Provider::Chatgpt;
        let cancel = AtomicBool::default();
        assert_eq!(accounts.run(provider, Job::Refresh, &cancel).state, State::Connected);
        let good = accounts.models(provider);
        assert_eq!(
            good.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["gpt-6.2-sol", "gpt-6.2-astra", "gpt-6.1-terra", "gpt-6.1-sol", "gpt-6-astra", "gpt-5.6-terra"]
        );
        assert!(good[0].default);
        assert_eq!(
            good.iter().map(|m| m.label.as_str()).collect::<Vec<_>>(),
            ["GPT-6.2 Sol", "GPT-6.2 Astra", "GPT-6.1 Terra", "GPT-6.1 Sol", "GPT-6 Astra", "GPT-5.6 Terra"],
        );
        assert_eq!(good[0].efforts, ["low"]);
        for mode in ["error", "empty", "malformed"] {
            Arc::get_mut(&mut accounts)
                .unwrap()
                .environment
                .vars
                .insert("DISCOVERY".into(), mode.into());
            assert_eq!(accounts.run(provider, Job::Refresh, &cancel).state, State::Connected);
            assert_eq!(accounts.models(provider), good, "{mode}");
        }
    }
    #[test]
    fn a_sign_in_during_a_refresh_runs_after_it_and_a_missing_model_list_still_connects() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("pm-account-slow-{}", std::process::id()));
        std::fs::create_dir_all(root.join("home")).unwrap();
        let codex = root.join("codex");
        std::fs::write(&codex, SLOW_CODEX).unwrap();
        std::fs::set_permissions(&codex, std::fs::Permissions::from_mode(0o755)).unwrap();
        let environment = Environment {
            profile: root.join("profile"),
            vars: BTreeMap::from([
                ("HOME".into(), root.join("home").display().to_string()),
                ("PATH".into(), std::env::var("PATH").unwrap()),
                ("CODEX_BINARY".into(), codex.display().to_string()),
            ]),
            ..Default::default()
        };
        let opened = Arc::new(Mutex::new(vec![]));
        let record = opened.clone();
        let accounts = Accounts::new(
            environment,
            Arc::new(move |url: &str| {
                record.lock().unwrap().push(url.to_owned());
                Ok(())
            }),
            Arc::new(|| {}),
        );
        accounts.refresh(Provider::Chatgpt);
        accounts.connect(Provider::Chatgpt);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while accounts.status(Provider::Chatgpt).state != State::Connected {
            assert!(
                std::time::Instant::now() < deadline,
                "{:?}",
                accounts.status(Provider::Chatgpt)
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(
            opened.lock().unwrap().as_slice(),
            ["https://chatgpt.com/auth"]
        );
        assert!(accounts.models(Provider::Chatgpt).is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn codex_keeps_its_own_file_login_and_never_reads_the_persons() {
        use std::os::unix::fs::PermissionsExt as _;
        let root = std::env::temp_dir().join(format!("pm-account-{}", std::process::id()));
        let shared = root.join("home/.codex");
        std::fs::create_dir_all(&shared).unwrap();
        std::fs::write(shared.join("auth.json"), "{}").unwrap();
        let environment = Environment {
            profile: root.join("profile"),
            vars: BTreeMap::from([
                ("HOME".into(), root.join("home").display().to_string()),
                ("CODEX_HOME".into(), shared.display().to_string()),
            ]),
            ..Default::default()
        };
        let vars = environment.codex_vars().unwrap();
        let home = PathBuf::from(&vars["CODEX_HOME"]);
        assert_eq!(home, root.join("profile/codex-runtime"));
        assert_eq!(
            std::fs::metadata(&home).unwrap().permissions().mode() & 0o777,
            0o700
        );
        // The person's own login is never copied in: they sign in inside Powermove.
        assert!(!home.join("auth.json").exists());
        let config = std::fs::read_to_string(home.join("config.toml")).unwrap();
        assert!(config.contains("cli_auth_credentials_store = \"file\""));
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn refresh_without_bundled_runtime_reports_disconnected_ready_for_on_demand_download() {
        let root = std::env::temp_dir().join(format!(
            "pm-account-missing-{}",
            crate::runtime::unique()
        ));
        let accounts = Accounts::new(
            Environment {
                profile: root.join("profile"),
                resources: None,
                ..Default::default()
            },
            Arc::new(|_| panic!("refresh never opens a browser")),
            Arc::new(|| {}),
        );
        let cancel = AtomicBool::default();
        for provider in [Provider::Chatgpt, Provider::Claude] {
            let status = accounts.run(provider, Job::Refresh, &cancel);
            assert_eq!(status.state, State::Disconnected, "{provider:?}");
            assert_eq!(status.detail, None, "{provider:?}");
        }
    }

    /// A profile an update left with an older pin's runtime: `runtimes/<name>`
    /// links to its version tree, its binary `script`.
    fn older_runtime(profile: &Path, runtime: Runtime, script: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt as _;
        let root = profile.join("runtimes");
        let tree = root.join(".versions").join(format!("{}-0.0.1-older", runtime.name()));
        std::fs::create_dir_all(tree.join("bin")).unwrap();
        std::fs::write(tree.join("installed.json"), r#"{"version":"0.0.1","appVersion":"0.1.0"}"#).unwrap();
        let binary = tree.join("bin").join(runtime.name());
        std::fs::write(&binary, script).unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::os::unix::fs::symlink(&tree, root.join(runtime.name())).unwrap();
        binary
    }
    /// npm at an address nothing answers (`Refused`), or one that takes the
    /// connection and never replies (`Stalled`, kept open while held).
    enum Npm {
        Refused(String),
        Stalled(String, #[allow(dead_code)] std::net::TcpListener),
    }
    impl Npm {
        fn refused() -> Self {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            drop(listener);
            Self::Refused(format!("http://127.0.0.1:{port}"))
        }
        fn stalled() -> Self {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            Self::Stalled(format!("http://127.0.0.1:{port}"), listener)
        }
        fn url(&self) -> &str {
            match self {
                Self::Refused(url) | Self::Stalled(url, _) => url,
            }
        }
    }
    struct Profile(PathBuf);
    impl Profile {
        fn new(name: &str) -> Self {
            let root = std::env::temp_dir().join(format!("pm-{name}-{}", crate::runtime::unique()));
            std::fs::create_dir_all(root.join("profile")).unwrap();
            Self(root)
        }
        fn path(&self) -> PathBuf {
            self.0.join("profile")
        }
        fn environment(&self, npm: &Npm, vars: &[(&str, String)]) -> Environment {
            let mut all = BTreeMap::from([
                ("HOME".to_owned(), self.0.display().to_string()),
                // Off the Mac nobody's own login is looked for without it.
                ("PM_AGENT_IMPORT_HOME".to_owned(), self.0.display().to_string()),
                ("PATH".to_owned(), "/usr/bin:/bin".to_owned()),
                ("PM_AGENT_FAKE_REGISTRY".to_owned(), npm.url().to_owned()),
            ]);
            all.extend(vars.iter().map(|(k, v)| ((*k).to_owned(), v.clone())));
            Environment { profile: self.path(), resources: None, vars: all, ..Default::default() }
        }
        /// The sign-ins Codex and Claude Code leave in their homes.
        fn signed_in_before(&self) {
            let codex = self.path().join("codex-runtime");
            let claude = self.path().join("claude-runtime");
            std::fs::create_dir_all(&codex).unwrap();
            std::fs::create_dir_all(&claude).unwrap();
            std::fs::write(codex.join("auth.json"), "{}").unwrap();
            std::fs::write(claude.join(".claude.json"), r#"{"oauthAccount":{"accountUuid":"a"}}"#).unwrap();
        }
    }
    impl Drop for Profile {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    fn quiet(environment: Environment) -> Arc<Accounts> {
        Accounts::new(environment, Arc::new(|_| panic!("nothing opens a browser")), Arc::new(|| {}))
    }
    fn until(accounts: &Accounts, provider: Provider, what: &str, done: impl Fn(&Status) -> bool) -> Status {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let status = accounts.status(provider);
            if done(&status) {
                return status;
            }
            assert!(Instant::now() < deadline, "{what}: {status:?}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    /// An update that removed the bundled runtime (2.0.9 on) or moved its
    /// pin leaves the sign-in in the provider's home: it's never shown as
    /// signed out, the runtime comes back on its own, and when it can't (no
    /// network) the row says why, beside Try Again.
    #[test]
    fn a_saved_sign_in_whose_runtime_an_update_removed_is_never_signed_out() {
        let profile = Profile::new("account-saved");
        profile.signed_in_before();
        let accounts = quiet(profile.environment(&Npm::refused(), &[]));
        let cancel = AtomicBool::default();
        for (provider, label) in [(Provider::Chatgpt, "Codex"), (Provider::Claude, "Claude Code")] {
            let status = accounts.run(provider, Job::Refresh, &cancel);
            assert_eq!(status.state, State::Unavailable, "{provider:?}");
            assert_eq!(status.download, Some(Download::Failed(DownloadFailure::Offline)), "{provider:?}");
            let detail = status.detail.unwrap();
            assert!(detail.starts_with(&format!("Your sign-in is saved, but {label} needs to download again.")), "{detail}");
            assert!(detail.contains("Couldn’t reach npm"), "{detail}");
            // Signing in (Try Again) when that fails again is no sign-out either.
            let status = accounts.run(provider, Job::Connect, &cancel);
            assert_eq!(status.state, State::Unavailable, "{provider:?}");
            assert!(status.detail.unwrap().starts_with("Your sign-in is saved"), "{provider:?}");
        }
        // A sign-in Claude Code keeps in a file, too.
        let claude = profile.path().join("claude-runtime");
        std::fs::write(claude.join(".claude.json"), "{}").unwrap();
        assert!(!saved_sign_in(&accounts.environment, Runtime::Claude));
        std::fs::write(claude.join(".credentials.json"), "{}").unwrap();
        assert!(saved_sign_in(&accounts.environment, Runtime::Claude));
    }
    /// An update that moves the reviewed pin: the runtime downloaded for the
    /// old one keeps answering (who is signed in, and runs) until this
    /// build's arrives, offline included.
    #[test]
    fn an_update_that_moves_the_pin_keeps_answering_on_the_runtime_signed_in_with() {
        let profile = Profile::new("account-older");
        profile.signed_in_before();
        let older = older_runtime(
            &profile.path(),
            Runtime::Claude,
            "#!/bin/sh\n[ \"$*\" = \"auth status\" ] && { echo '{\"loggedIn\":true,\"email\":\"person@example.com\",\"subscriptionType\":\"pro\"}'; exit; }\nexit 2\n",
        );
        let environment = profile.environment(&Npm::refused(), &[]);
        assert_eq!(environment.current_binary(Runtime::Claude), None);
        assert_eq!(environment.binary(Runtime::Claude), Some(older));
        let accounts = quiet(environment);
        // It answers before this build's runtime is fetched (here npm can't
        // be reached, so the older one keeps answering).
        let asked = Instant::now();
        let status = accounts.run(Provider::Claude, Job::Refresh, &AtomicBool::default());
        assert_eq!(status.state, State::Connected, "{status:?}");
        assert_eq!(status.email.as_deref(), Some("person@example.com"));
        assert!(asked.elapsed() < Duration::from_secs(10), "{:?}", asked.elapsed());
        // With no saved sign-in, the runtime here still says who it is.
        std::fs::remove_file(profile.path().join("claude-runtime/.claude.json")).unwrap();
        let status = accounts.claude(Job::Refresh, &AtomicBool::default(), Duration::from_secs(5)).unwrap();
        assert_eq!(status.state, State::Connected, "{status:?}");
    }
    /// npm and the approval, served whole: `name` → its bytes.
    fn serve(files: BTreeMap<String, Vec<u8>>) -> (Npm, Arc<Mutex<Vec<String>>>) {
        use std::io::{BufRead as _, Write as _};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let asked = Arc::new(Mutex::new(vec![]));
        let log = asked.clone();
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let mut lines = std::io::BufReader::new(stream.try_clone().unwrap()).lines();
                let first = lines.next().unwrap().unwrap();
                while lines.next().is_some_and(|l| l.is_ok_and(|l| !l.is_empty())) {}
                let path = first.split(' ').nth(1).unwrap().trim_start_matches('/').to_owned();
                let body = files.get(&path);
                log.lock().unwrap().push(path);
                let code = if body.is_some() { "200 OK" } else { "404 Not Found" };
                let body = body.map_or(&[][..], Vec::as_slice);
                let _ = write!(stream, "HTTP/1.1 {code}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = stream.write_all(body);
            }
        });
        (Npm::Refused(url), asked)
    }
    /// A stand-in runtime package: `script` as its executable.
    fn package(runtime: Runtime, version: &str, script: &str) -> (String, BTreeMap<String, Vec<u8>>) {
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        use sha2::{Digest as _, Sha512};
        use std::io::Write as _;
        let arch = if cfg!(target_arch = "x86_64") { "x64" } else { "arm64" };
        let (name, entry, version) = match runtime {
            Runtime::Claude => (
                format!("@anthropic-ai%2Fclaude-code-{}-{arch}", crate::runtime::SYSTEM),
                "package/claude".to_owned(),
                version.to_owned(),
            ),
            Runtime::Codex => {
                let entry = format!("package/vendor/{}/bin/codex", crate::runtime::current_arch().triple());
                ("@openai%2Fcodex".to_owned(), entry, format!("{version}-{}-{arch}", crate::runtime::SYSTEM))
            }
        };
        let mut head = [0u8; 512];
        head[..entry.len()].copy_from_slice(entry.as_bytes());
        head[100..108].copy_from_slice(b"0000755\0");
        head[124..136].copy_from_slice(format!("{:011o}\0", script.len()).as_bytes());
        head[148..156].fill(b' ');
        head[156] = b'0';
        let sum = head.iter().map(|b| u32::from(*b)).sum::<u32>();
        head[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
        let mut tar = head.to_vec();
        tar.extend(script.as_bytes());
        tar.resize(tar.len().div_ceil(512) * 512 + 1024, 0);
        let mut gz = flate2::write::GzEncoder::new(vec![], flate2::Compression::fast());
        gz.write_all(&tar).unwrap();
        let archive = gz.finish().unwrap();
        let integrity = format!("sha512-{}", STANDARD.encode(Sha512::digest(&archive)));
        let tarball = format!("{version}.tgz");
        let meta = json!({"version":version,"dist":{"integrity":integrity,
            "tarball":format!("https://registry.npmjs.org/{tarball}")}});
        (integrity, BTreeMap::from([(format!("{name}/{version}"), meta.to_string().into_bytes()), (tarball, archive)]))
    }
    /// `runtime`, signed in, with one model.
    fn stand_in(runtime: Runtime, version: &str, model: &str) -> String {
        match runtime {
            Runtime::Claude => format!(
                r#"#!/bin/sh
case "$1 $2" in
  "--version "*) echo "{version} (Claude Code)" ;;
  "auth status") echo '{{"loggedIn":true,"email":"person@example.com","subscriptionType":"pro"}}' ;;
  *) read -r _; echo '{{"type":"control_response","response":{{"request_id":"models","subtype":"success","response":{{"models":[{{"value":"opus","resolvedModel":"{model}","displayName":"Opus"}}]}}}}}}' ;;
esac
"#
            ),
            Runtime::Codex => format!(
                r#"#!/usr/bin/python3
import json, sys
if sys.argv[1] == '--version':
    print('codex-cli {version}')
    sys.exit()
for line in sys.stdin:
    request = json.loads(line)
    if 'id' in request:
        result = {{'account/read': {{'account': {{'type': 'chatgpt', 'email': 'person@example.com', 'planType': 'plus'}}}},
                  'model/list': {{'data': [{{'model': '{model}', 'isDefault': True}}]}}}}.get(request['method'], {{}})
        print(json.dumps({{'id': request['id'], 'result': result}}), flush=True)
"#
            ),
        }
    }
    const RUNTIMES: [(Runtime, Provider); 2] =
        [(Runtime::Claude, Provider::Claude), (Runtime::Codex, Provider::Chatgpt)];
    /// `runtime` 999.0.0, which is `script`, approved: its key and its files.
    fn approved(runtime: Runtime, script: &str) -> (String, String, BTreeMap<String, Vec<u8>>) {
        let (integrity, mut files) = package(runtime, "999.0.0", script);
        let release = json!({"version":"999.0.0","arm64":integrity,"x64":integrity,"linux-x64":{"integrity":integrity}});
        let payload = json!({"sequence":1,(runtime.name()):release});
        let (key, approval) = crate::approved::tests::signed(runtime, &payload);
        files.insert(format!("{}-runtime/approved.json", runtime.name()), approval);
        (format!("PM_{}_APPROVAL_KEY", runtime.name().to_uppercase()), key, files)
    }
    /// A version approved after this build shipped arrives on its own: the
    /// older one says who is signed in, the new one takes over, and the
    /// models are read again from it. In an app that may not ask, nothing is.
    #[test]
    fn an_approved_runtime_takes_over_quietly_and_lists_its_models() {
        for (runtime, provider) in RUNTIMES {
            let [(before, old), (after, new)] = match runtime {
                Runtime::Claude => [("claude-opus-5-5", "Opus 5.5"), ("claude-opus-9-9", "Opus 9.9")],
                Runtime::Codex => [("gpt-5.5-sol", "GPT-5.5 Sol"), ("gpt-9.9-sol", "GPT-9.9 Sol")],
            };
            let (var, key, files) = approved(runtime, &stand_in(runtime, "999.0.0", after));
            for may in [false, true] {
                let (npm, asked) = serve(files.clone());
                let profile = Profile::new("account-approved");
                profile.signed_in_before();
                // The build's own pin, as an earlier launch installed it.
                let older = older_runtime(&profile.path(), runtime, &stand_in(runtime, "1.0.0", before));
                let own = crate::runtime::bundled_pin(runtime, crate::runtime::current_arch());
                std::fs::write(
                    older.parent().unwrap().parent().unwrap().join("installed.json"),
                    json!({"version":own.version,"appVersion":"0.1.0","integrity":own.integrity}).to_string(),
                )
                .unwrap();
                let environment = profile.environment(&npm, &[(var.as_str(), key.clone())]);
                environment.runtime_updates.set(if may { Updates::On } else { Updates::Never });
                let accounts = quiet(environment);
                accounts.refresh(provider);
                let named = if may { new } else { old };
                let deadline = Instant::now() + Duration::from_secs(20);
                while accounts.models(provider).first().is_none_or(|m| m.label != named) {
                    assert!(Instant::now() < deadline, "{named}: {:?}", accounts.models(provider));
                    assert_ne!(accounts.status(provider).state, State::Disconnected);
                    std::thread::sleep(Duration::from_millis(10));
                }
                until(&accounts, provider, "still signed in", |s| s.state == State::Connected);
                let approvals = asked.lock().unwrap().iter().filter(|p| p.ends_with("approved.json")).count();
                assert_eq!(approvals, usize::from(may), "asked once, only when it may");
                if !may {
                    assert!(asked.lock().unwrap().is_empty());
                    assert_eq!(accounts.environment.current_binary(runtime).unwrap(), older.canonicalize().unwrap());
                }
                accounts.close();
            }
        }
    }
    /// An approved version that won't run here is set aside: a first sign-in
    /// falls back to the build's own at once.
    #[test]
    fn an_approved_runtime_that_wont_install_leaves_the_builds_own() {
        for (runtime, _) in RUNTIMES {
            // Its executable reports another version.
            let (var, key, files) = approved(runtime, "#!/bin/sh\necho 1.0.0\n");
            let (npm, asked) = serve(files);
            let profile = Profile::new("account-refused");
            let environment = profile.environment(&npm, &[(var.as_str(), key)]);
            environment.runtime_updates.set(Updates::On);
            let own = crate::runtime::bundled_pin(runtime, crate::runtime::current_arch());
            let accounts = quiet(environment);
            // This stand-in npm hasn't the build's own either; that it was asked is the point.
            assert!(accounts.install(runtime, &AtomicBool::default(), &mut |_| true).is_err());
            let asked = asked.lock().unwrap().clone();
            assert!(asked.iter().any(|p| p.starts_with("999.0.0") && p.ends_with(".tgz")), "{asked:?}");
            assert!(asked.last().unwrap().ends_with(&format!("/{}", own.package_version())), "{asked:?}");
            assert_eq!(accounts.environment.pin(runtime).version, own.version);
        }
    }
    /// Says which version and package `binary`'s runtime came from.
    fn installed_as(binary: &Path, version: &str, integrity: &str) {
        std::fs::write(
            binary.parent().unwrap().parent().unwrap().join("installed.json"),
            json!({"version":version,"appVersion":"0.1.0","integrity":integrity}).to_string(),
        )
        .unwrap();
    }
    /// `version` of `runtime` approved: the variable for its key, the key,
    /// and the file.
    fn approval(runtime: Runtime, sequence: u64, version: &str, integrity: &str) -> (String, String, Vec<u8>) {
        let release = json!({"version":version,"arm64":integrity,"x64":integrity,"linux-x64":{"integrity":integrity}});
        let payload = json!({"sequence":sequence,(runtime.name()):release});
        let (key, file) = crate::approved::tests::signed(runtime, &payload);
        (format!("PM_{}_APPROVAL_KEY", runtime.name().to_uppercase()), key, file)
    }
    /// An approved version that can't say who is signed in, or wrongly says
    /// nobody is, is still replaced once it is taken back, with updates on
    /// or off. Nothing else would ever get the person off it.
    #[test]
    fn a_broken_approved_version_is_replaced_once_taken_back() {
        let crashes = "#!/bin/sh\nexit 1\n";
        let garbled = "#!/bin/sh\necho '<html>'\n";
        let forgets = "#!/bin/sh\necho '{\"loggedIn\":false}'\n";
        for (runtime, provider) in RUNTIMES {
            let model = if runtime == Runtime::Claude { "claude-opus-5-5" } else { "gpt-5.5-sol" };
            let (integrity, files) = package(runtime, "998.0.0", &stand_in(runtime, "998.0.0", model));
            let (var, key, bad) = approval(runtime, 1, "999.0.0", "sha512-bad");
            let mut cases = vec![
                (crashes, Updates::On),
                (crashes, Updates::Withdrawals),
                (garbled, Updates::On),
            ];
            if runtime == Runtime::Claude {
                cases.extend([(forgets, Updates::On), (forgets, Updates::Withdrawals)]);
            }
            for (broken, updates) in cases {
                let mut files = files.clone();
                let next = approval(runtime, 2, "998.0.0", &integrity).2;
                files.insert(format!("{}-runtime/approved.json", runtime.name()), next);
                let (npm, _asked) = serve(files);
                let profile = Profile::new("account-broken");
                profile.signed_in_before();
                installed_as(&older_runtime(&profile.path(), runtime, broken), "999.0.0", "sha512-bad");
                let environment = profile.environment(&npm, &[(var.as_str(), key.clone())]);
                let taken = environment.runtimes_root().join(format!("{}-approved.json", runtime.name()));
                std::fs::write(taken, &bad).unwrap();
                environment.runtime_updates.set(updates);
                let accounts = quiet(environment);
                accounts.refresh(provider);
                until(&accounts, provider, "signed in on the replacement", |s| s.state == State::Connected);
                assert_eq!(accounts.environment.pin(runtime).version, "998.0.0");
                accounts.close();
            }
        }
    }
    /// Someone signed out on a good approved version downloads nothing.
    #[test]
    fn signed_out_nothing_newer_is_downloaded() {
        let (integrity, mut files) = package(Runtime::Claude, "999.0.1", "#!/bin/sh\necho 999.0.1\n");
        let (var, key, old) = approval(Runtime::Claude, 1, "999.0.0", "sha512-here");
        let next = approval(Runtime::Claude, 2, "999.0.1", &integrity).2;
        files.insert("claude-runtime/approved.json".into(), next);
        let (npm, asked) = serve(files);
        let profile = Profile::new("account-signed-out");
        let script = "#!/bin/sh\necho '{\"loggedIn\":false}'\n";
        installed_as(&older_runtime(&profile.path(), Runtime::Claude, script), "999.0.0", "sha512-here");
        let environment = profile.environment(&npm, &[(var.as_str(), key)]);
        std::fs::write(environment.runtimes_root().join("claude-approved.json"), old).unwrap();
        environment.runtime_updates.set(Updates::On);
        let accounts = quiet(environment);
        assert_eq!(accounts.run(Provider::Claude, Job::Refresh, &AtomicBool::default()).state, State::Disconnected);
        assert_eq!(*asked.lock().unwrap(), ["claude-runtime/approved.json"]);
        assert_eq!(accounts.environment.pin(Runtime::Claude).version, "999.0.0");
        accounts.close();
    }
    /// An approval taken while updates were on, whose download never
    /// finished, doesn't come once they are off.
    #[test]
    fn turning_updates_off_stops_an_approved_version_that_isnt_here() {
        for (runtime, provider) in RUNTIMES {
            let (integrity, files) = package(runtime, "999.0.1", "#!/bin/sh\necho 999.0.1\n");
            let (var, key, file) = approval(runtime, 1, "999.0.1", &integrity);
            let (npm, asked) = serve(files);
            let profile = Profile::new("account-turned-off");
            let older = older_runtime(&profile.path(), runtime, "#!/bin/sh\nexit 1\n");
            let own = crate::runtime::bundled_pin(runtime, crate::runtime::current_arch());
            installed_as(&older, &own.version, &own.integrity);
            let environment = profile.environment(&npm, &[(var.as_str(), key)]);
            let taken = environment.runtimes_root().join(format!("{}-approved.json", runtime.name()));
            std::fs::write(taken, file).unwrap();
            environment.runtime_updates.set(Updates::Withdrawals);
            let accounts = quiet(environment);
            let signed_in = Status::of(State::Connected, None);
            assert!(!accounts.upgrade(provider, &signed_in, &AtomicBool::default()));
            assert!(!asked.lock().unwrap().iter().any(|p| p.contains("999.0.1")), "{:?}", asked.lock().unwrap());
            assert_eq!(accounts.environment.current_binary(runtime).unwrap(), older.canonicalize().unwrap());
            // On again, it comes.
            accounts.environment.runtime_updates.set(Updates::On);
            assert!(accounts.upgrade(provider, &signed_in, &AtomicBool::default()));
            assert!(asked.lock().unwrap().iter().any(|p| p.starts_with("999.0.1") && p.ends_with(".tgz")));
            accounts.close();
        }
    }
    /// With updates off, a withdrawal still reaches an app on an approved
    /// version: it goes back to the build's own.
    #[test]
    fn a_withdrawal_arrives_with_updates_off() {
        for (runtime, provider) in RUNTIMES {
            let file = format!("{}-runtime/approved.json", runtime.name());
            let (var, key, mut files) = approved(runtime, "#!/bin/sh\necho 999.0.0\n");
            let approval = files.remove(&file).unwrap();
            let withdrawn = json!({"sequence":2,(runtime.name()):null});
            let withdrawn = crate::approved::tests::signed(runtime, &withdrawn).1;
            let (npm, asked) = serve(BTreeMap::from([(file, withdrawn)]));
            let profile = Profile::new("account-withdrawn");
            let environment = profile.environment(&npm, &[(var.as_str(), key)]);
            let root = environment.runtimes_root();
            // What the approval names is what is here.
            let integrity = package(runtime, "999.0.0", "#!/bin/sh\necho 999.0.0\n").0;
            installed_as(&older_runtime(&profile.path(), runtime, "#!/bin/sh\necho 999.0.0\n"), "999.0.0", &integrity);
            std::fs::write(root.join(format!("{}-approved.json", runtime.name())), approval).unwrap();
            environment.runtime_updates.set(Updates::Withdrawals);
            assert_eq!(environment.pin(runtime).version, "999.0.0");
            let accounts = quiet(environment);
            // This stand-in npm hasn't the build's own; which one it is asked for is the point.
            let signed_in = Status::of(State::Connected, None);
            assert!(!accounts.upgrade(provider, &signed_in, &AtomicBool::default()));
            let own = crate::runtime::bundled_pin(runtime, crate::runtime::current_arch());
            assert_eq!(accounts.environment.pin(runtime).version, own.version);
            let asked = asked.lock().unwrap().clone();
            assert!(asked.last().unwrap().ends_with(&format!("/{}", own.package_version())), "{asked:?}");
            assert!(!asked.iter().any(|p| p.contains("999.0.0")), "{asked:?}");
        }
    }
    /// What goes wrong on this Mac says nothing about the version: it is
    /// tried again next time, not set aside for a week.
    #[test]
    fn a_local_failure_doesnt_set_an_approved_version_aside() {
        for (runtime, _) in RUNTIMES {
            let (var, key, files) = approved(runtime, "#!/bin/sh\necho 999.0.0\n");
            let (npm, _) = serve(files);
            let profile = Profile::new("account-local-failure");
            let environment = profile.environment(&npm, &[(var.as_str(), key)]);
            environment.runtime_updates.set(Updates::On);
            // Nothing can be written where versions go.
            let versions = environment.runtimes_root().join(".versions");
            std::fs::create_dir_all(&versions).unwrap();
            let mode = |mode| std::fs::set_permissions(&versions, std::os::unix::fs::PermissionsExt::from_mode(mode)).unwrap();
            mode(0o500);
            let accounts = quiet(environment);
            let install = || accounts.install(runtime, &AtomicBool::default(), &mut |_| true);
            let failed = install();
            mode(0o700);
            assert!(failed.is_err());
            assert_eq!(accounts.environment.pin(runtime).version, "999.0.0");
            install().expect("installs once there is room");
        }
    }
    /// Sign In Again after a pin moved runs on the runtime signed in with,
    /// and never waits behind this build's runtime downloading in the
    /// background (here npm never answers).
    #[test]
    fn sign_in_again_never_waits_on_a_background_upgrade() {
        let npm = Npm::stalled();
        let profile = Profile::new("account-upgrade");
        profile.signed_in_before();
        older_runtime(&profile.path(), Runtime::Claude, LOGIN_CLAUDE);
        let home = profile.path().join("claude-runtime");
        std::fs::write(home.join(".credentials.json"), "{}").unwrap();
        let accounts = Accounts::new(
            profile.environment(&npm, &[]),
            Arc::new(|_: &str| Err("No browser here.".into())),
            Arc::new(|| {}),
        );
        accounts.refresh(Provider::Claude);
        until(&accounts, Provider::Claude, "signed in on the older runtime", |s| s.state == State::Connected);
        std::thread::sleep(Duration::from_millis(300));
        assert!(accounts.slots.lock().unwrap()[Provider::Claude.name()].upgrading);
        let asked = Instant::now();
        accounts.sign_in_again(Provider::Claude);
        until(&accounts, Provider::Claude, "waiting on the browser", |s| s.sign_in_url.is_some());
        assert!(asked.elapsed() < Duration::from_secs(5), "{:?}", asked.elapsed());
        std::fs::write(home.join("browser-returned"), "").unwrap();
        until(&accounts, Provider::Claude, "signed in again", |s| {
            s.state == State::Connected && s.sign_in_url.is_none()
        });
        let calls = std::fs::read_to_string(home.join("calls")).unwrap();
        assert_eq!(calls.matches("auth login --claudeai").count(), 1, "{calls}");
        accounts.close();
    }
    /// Cancel reaches a download npm never answers (the Dec 15 DNS stall
    /// showed Checking… with no way out), and cancelling signs nobody out.
    #[test]
    fn cancel_stops_a_download_npm_never_answers() {
        let npm = Npm::stalled();
        for saved in [true, false] {
            let profile = Profile::new("account-stalled");
            if saved {
                profile.signed_in_before();
            }
            let accounts = quiet(profile.environment(&npm, &[]));
            if saved {
                accounts.refresh(Provider::Chatgpt);
            } else {
                accounts.connect(Provider::Chatgpt);
            }
            let status = until(&accounts, Provider::Chatgpt, "the bar from the first request", |s| {
                matches!(s.download, Some(Download::Receiving { .. }))
            });
            // Restoring a saved sign-in is still checking it, never signing in.
            let expected = if saved { State::Checking } else { State::Connecting };
            assert_eq!(status.state, expected);
            assert_eq!(status.detail.as_deref().unwrap().starts_with("Your sign-in is saved."), saved);
            std::thread::sleep(Duration::from_millis(300));
            let cancelled = Instant::now();
            accounts.cancel(Provider::Chatgpt);
            let status = until(&accounts, Provider::Chatgpt, "cancelled", |s| {
                s.download == Some(Download::Failed(DownloadFailure::Cancelled))
            });
            assert!(cancelled.elapsed() < Duration::from_secs(3), "{:?}", cancelled.elapsed());
            assert_eq!(status.state, if saved { State::Unavailable } else { State::Disconnected });
            if saved {
                assert!(profile.path().join("codex-runtime/auth.json").exists());
            }
        }
    }
    #[test]
    fn only_a_missing_curl_shows_the_install_instructions() {
        let kind = std::io::ErrorKind::NotFound;
        let error = std::io::Error::new(kind, pm_environment::MissingCurl);
        assert_eq!(DownloadFailure::of(&error).message("Codex"), error.to_string());
        assert_eq!(DownloadFailure::of(&kind.into()), DownloadFailure::Other);
    }
    #[test]
    fn a_network_failure_says_npm_couldnt_be_reached() {
        for kind in [std::io::ErrorKind::NotConnected, std::io::ErrorKind::TimedOut] {
            let why = DownloadFailure::of(&std::io::Error::new(kind, "npm runtime download failed"));
            assert_eq!(why, DownloadFailure::Offline);
            assert!(why.message("Claude Code").contains("Couldn’t reach npm to download Claude Code"));
        }
    }
    /// Claude Code 2.1.334's sign-in, as far as Powermove sees it: it hands
    /// `BROWSER` its page (a loopback callback), prints the page, then waits
    /// for the browser to come back.
    const LOGIN_CLAUDE: &str = r#"#!/bin/sh
echo "$*" >> "$CLAUDE_CONFIG_DIR/calls"
case "$*" in
"auth status")
    if [ -f "$CLAUDE_CONFIG_DIR/.credentials.json" ]; then
        echo '{"loggedIn":true,"email":"person@example.com","subscriptionType":"pro"}'
    else
        echo '{"loggedIn":false}'
    fi
    exit ;;
"auth logout") rm -f "$CLAUDE_CONFIG_DIR/.credentials.json"; exit ;;
"auth login --claudeai")
    echo "Opening browser to sign in…"
    [ -n "$LATE" ] && sleep "$LATE"
    "$BROWSER" "${PAGE:-https://claude.com/cai/oauth/authorize?code=true&redirect_uri=http%3A%2F%2Flocalhost%3A9%2Fcallback&state=s}"
    echo "If the browser didn't open, visit:"
    echo "https://claude.ai/oauth/authorize?manual"
    printf 'Paste code here if prompted > '
    # A background reader never holds up the browser's return.
    exec 3<&0
    (while IFS= read -r code <&3; do
        case "$code" in
        good*'#'*) : > "$CLAUDE_CONFIG_DIR/browser-returned"; exit ;;
        *'#'*) : > "$CLAUDE_CONFIG_DIR/code-refused"; exit ;;
        *) echo "That doesn't look like the full code. Copy all of it, including the # in the middle." >&2 ;;
        esac
    done) &
    while [ ! -f "$CLAUDE_CONFIG_DIR/browser-returned" ]; do
        if [ -f "$CLAUDE_CONFIG_DIR/code-refused" ]; then
            echo "Couldn't log in: That code wasn't accepted. Sign in again to get a new code." >&2
            exit 1
        fi
        sleep 0.05
    done
    echo '{}' > "$CLAUDE_CONFIG_DIR/.credentials.json"
    exit 0 ;;
esac
exit 2
"#;
    fn login_claude(profile: &Profile, vars: &[(&str, String)]) -> (Arc<Accounts>, Arc<Mutex<Vec<String>>>, PathBuf) {
        use std::os::unix::fs::PermissionsExt as _;
        let binary = profile.0.join("claude");
        std::fs::write(&binary, LOGIN_CLAUDE).unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut vars = vars.to_vec();
        vars.push(("CLAUDE_BINARY", binary.display().to_string()));
        let opened = Arc::new(Mutex::new(vec![]));
        let record = opened.clone();
        let accounts = Accounts::new(
            profile.environment(&Npm::refused(), &vars),
            Arc::new(move |url: &str| {
                record.lock().unwrap().push(url.to_owned());
                Err("No browser here.".into())
            }),
            Arc::new(|| {}),
        );
        let home = PathBuf::from(&accounts.environment.claude_vars().unwrap()["CLAUDE_CONFIG_DIR"]);
        (accounts, opened, home)
    }
    /// The browser that didn't open leaves Claude's own page one click away
    /// (Open Sign-In Page), and the browser's return signs in.
    #[test]
    fn claudes_sign_in_page_is_handed_to_powermove_and_offered_when_the_browser_fails() {
        let profile = Profile::new("account-claude-login");
        let (accounts, opened, home) = login_claude(&profile, &[]);
        accounts.connect(Provider::Claude);
        let waiting = until(&accounts, Provider::Claude, "waiting on the browser", |s| s.sign_in_url.is_some());
        let url = waiting.sign_in_url.clone().unwrap();
        assert_eq!(waiting.state, State::Connecting);
        assert_eq!(waiting.detail.as_deref(), Some(BROWSER_FAILED));
        assert!(url.starts_with("https://claude.com/cai/oauth/authorize?"), "{url}");
        assert!(url.contains("redirect_uri=http%3A%2F%2Flocalhost"), "{url}");
        assert_eq!(opened.lock().unwrap().as_slice(), [url.clone()]);
        assert!(accounts.open_sign_in(Provider::Claude).is_err());
        assert_eq!(opened.lock().unwrap().as_slice(), [url.clone(), url]);
        std::fs::write(home.join("browser-returned"), "").unwrap();
        let status = until(&accounts, Provider::Claude, "signed in", |s| s.state == State::Connected);
        assert_eq!(status.email.as_deref(), Some("person@example.com"));
        assert_eq!(status.sign_in_url, None);
        // The page's hand-off folder is gone with the sign-in.
        let calls = std::fs::read_to_string(home.join("calls")).unwrap();
        assert_eq!(calls.matches("auth login --claudeai").count(), 1, "{calls}");
    }
    /// The page may show a code instead of coming back: entered in Powermove,
    /// it signs in. An incomplete one says so and can be entered again.
    #[test]
    fn a_code_from_claudes_page_signs_in() {
        let profile = Profile::new("account-claude-code");
        let (accounts, _, _home) = login_claude(&profile, &[]);
        assert!(accounts.submit_sign_in_code(Provider::Claude, "good#state").is_err());
        accounts.connect(Provider::Claude);
        let waiting = until(&accounts, Provider::Claude, "waiting on the browser", |s| s.sign_in_url.is_some());
        assert_eq!(waiting.code, Some(CodeEntry::Ready));
        assert!(accounts.submit_sign_in_code(Provider::Claude, " \n ").is_err());
        accounts.submit_sign_in_code(Provider::Claude, "goodhalf").unwrap();
        assert_eq!(accounts.status(Provider::Claude).code, Some(CodeEntry::Checking));
        let refused = until(&accounts, Provider::Claude, "an incomplete code", |s| {
            matches!(s.code, Some(CodeEntry::Refused(_)))
        });
        assert_eq!(refused.state, State::Connecting);
        assert_eq!(refused.sign_in_url, waiting.sign_in_url);
        let Some(CodeEntry::Refused(why)) = refused.code else { unreachable!() };
        assert!(why.starts_with("That doesn't look like the full code."), "{why}");
        // Copied with a line break and spaces around it.
        accounts.submit_sign_in_code(Provider::Claude, "  good-code\n#state-1 \n").unwrap();
        let status = until(&accounts, Provider::Claude, "signed in", |s| s.state == State::Connected);
        assert_eq!(status.email.as_deref(), Some("person@example.com"));
        assert_eq!(status.code, None);
        assert!(accounts.submit_sign_in_code(Provider::Claude, "good#state").is_err());
    }
    /// A code Claude refuses ends that sign-in with Claude's own reason, and
    /// a new sign-in takes a new code.
    #[test]
    fn a_refused_code_ends_the_sign_in_and_says_why() {
        let profile = Profile::new("account-claude-code-refused");
        let (accounts, _, home) = login_claude(&profile, &[]);
        accounts.connect(Provider::Claude);
        until(&accounts, Provider::Claude, "waiting on the browser", |s| s.code.is_some());
        accounts.submit_sign_in_code(Provider::Claude, "expired-code#state-1").unwrap();
        let status = until(&accounts, Provider::Claude, "refused", |s| s.state == State::Disconnected);
        let detail = status.detail.unwrap();
        assert_eq!(
            detail,
            "Claude sign-in didn’t finish: That code wasn't accepted. Sign in again to get a new code."
        );
        assert_eq!(status.code, None);
        std::fs::remove_file(home.join("code-refused")).unwrap();
        accounts.connect(Provider::Claude);
        until(&accounts, Provider::Claude, "waiting again", |s| s.code == Some(CodeEntry::Ready));
        accounts.submit_sign_in_code(Provider::Claude, "good#state").unwrap();
        until(&accounts, Provider::Claude, "signed in", |s| s.state == State::Connected);
    }
    /// A line that repeats the code, or any part of the page, is never shown.
    #[test]
    fn a_sign_ins_reason_never_repeats_its_code() {
        let errors = ["Couldn't log in: Expired.", "bad code abcd1234", "state st4te9 is old", "see https://x"]
            .map(str::to_owned);
        assert_eq!(login_reason(&errors, Some("abcd1234#st4te9")).as_deref(), Some("Expired."));
        assert_eq!(login_reason(&errors[1..2], Some("abcd1234#st4te9")), None);
    }
    /// Cancel stops the sign-in and signs nobody out: a person still signed
    /// in (Sign In Again after a run said it expired) stays signed in.
    #[test]
    fn cancelling_a_sign_in_signs_nobody_out() {
        for signed_in in [false, true] {
            let profile = Profile::new("account-claude-cancel");
            let (accounts, _, home) = login_claude(&profile, &[]);
            if signed_in {
                std::fs::write(home.join(".credentials.json"), "{}").unwrap();
                accounts.sign_in_again(Provider::Claude);
            } else {
                accounts.connect(Provider::Claude);
            }
            until(&accounts, Provider::Claude, "waiting on the browser", |s| s.sign_in_url.is_some());
            // Asking again while one waits on the browser is that one.
            accounts.sign_in_again(Provider::Claude);
            accounts.connect(Provider::Claude);
            accounts.cancel(Provider::Claude);
            let status = until(&accounts, Provider::Claude, "cancelled", |s| {
                !matches!(s.state, State::Connecting | State::Checking)
            });
            std::thread::sleep(Duration::from_millis(500));
            let calls = std::fs::read_to_string(home.join("calls")).unwrap();
            assert!(!calls.contains("auth logout"), "{calls}");
            assert_eq!(calls.matches("auth login").count(), 1, "{calls}");
            if signed_in {
                assert_eq!(status.state, State::Connected, "{status:?}");
                assert!(home.join(".credentials.json").exists());
            } else {
                assert_eq!(status.state, State::Disconnected);
                assert_eq!(status.detail.as_deref(), Some("Sign-in was cancelled."));
            }
        }
    }
    /// Quitting while the browser is still open left Claude Code waiting by
    /// itself for ten minutes. Run again as its own process, which exits as
    /// the app does: no drops, only what runs at exit.
    #[test]
    fn quitting_ends_a_sign_in_still_waiting_on_the_browser() {
        const PLACE: &str = "PM_TEST_QUIT_MID_SIGN_IN";
        const NAME: &str = "account::tests::quitting_ends_a_sign_in_still_waiting_on_the_browser";
        if let Some(place) = std::env::var_os(PLACE) {
            let profile = Profile::new("account-claude-quit");
            let (accounts, _, _) = login_claude(&profile, &[]);
            accounts.connect(Provider::Claude);
            until(&accounts, Provider::Claude, "waiting on the browser", |s| s.sign_in_url.is_some());
            let running = SignIn::running().clone();
            let (process, handoff) = running.first_key_value().unwrap();
            assert!(handoff.is_dir());
            std::fs::write(place, format!("{process}\n{}", handoff.display())).unwrap();
            unsafe { libc::exit(0) }
        }
        let place = std::env::temp_dir().join(format!("pm-quit-mid-sign-in-{}", crate::runtime::unique()));
        let ran = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", NAME, "--nocapture"])
            .env(PLACE, &place)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let wrote = std::fs::read_to_string(&place)
            .unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&ran.stderr)));
        let _ = std::fs::remove_file(&place);
        let (process, handoff) = wrote.split_once('\n').unwrap();
        let process: libc::pid_t = process.parse().unwrap();
        let asked = Instant::now();
        while unsafe { libc::kill(process, 0) } == 0 {
            assert!(asked.elapsed() < Duration::from_secs(5), "Claude Code still waits after the quit");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!Path::new(handoff).exists(), "the hand-off folder is left behind");
    }
    /// Subagent 3: a sign-out or a sign-in kept the threads' sessions, so
    /// the next person signed in continued the last one's transcripts. A
    /// cancelled sign-in changes nobody.
    #[test]
    fn claudes_sign_in_and_sign_out_forget_its_sessions_and_a_cancelled_one_keeps_them() {
        let profile = Profile::new("account-claude-sessions");
        let (accounts, _, home) = login_claude(&profile, &[]);
        let session = || {
            let path = crate::workspace::session_path(
                &profile.path(),
                "p",
                Provider::Claude,
                crate::Access::Project,
                Some("t"),
            )
            .unwrap();
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            crate::workspace::write_session_record(&path, "claude-session", b"claude-session")
                .unwrap();
            path
        };
        let mark = || crate::workspace::sign_in_mark(&profile.path(), Provider::Claude);
        let kept = session();
        accounts.connect(Provider::Claude);
        until(&accounts, Provider::Claude, "waiting on the browser", |s| {
            s.sign_in_url.is_some()
        });
        accounts.cancel(Provider::Claude);
        until(&accounts, Provider::Claude, "cancelled", |s| {
            !matches!(s.state, State::Connecting | State::Checking)
        });
        assert!(kept.exists());
        assert_eq!(mark(), "");
        accounts.connect(Provider::Claude);
        until(&accounts, Provider::Claude, "waiting on the browser", |s| {
            s.sign_in_url.is_some()
        });
        std::fs::write(home.join("browser-returned"), "").unwrap();
        until(&accounts, Provider::Claude, "signed in", |s| {
            s.state == State::Connected
        });
        assert!(!kept.exists());
        let signed_in = mark();
        assert!(!signed_in.is_empty());
        let kept = session();
        accounts.disconnect(Provider::Claude);
        until(&accounts, Provider::Claude, "signed out", |s| {
            s.state == State::Disconnected
        });
        assert!(!kept.exists());
        assert_ne!(mark(), signed_in);
    }
    /// A Claude Code that hands its page over late (after Powermove assumed
    /// it opened the browser itself) still gets it offered.
    #[test]
    fn a_page_handed_over_late_is_still_offered() {
        let profile = Profile::new("account-claude-late");
        let (accounts, opened, home) = login_claude(&profile, &[("LATE", "6".into())]);
        accounts.connect(Provider::Claude);
        let said = until(&accounts, Provider::Claude, "check your browser", |s| {
            s.detail.as_deref() == Some(BROWSER_OPENED)
        });
        assert_eq!(said.sign_in_url, None);
        let waiting = until(&accounts, Provider::Claude, "the page", |s| s.sign_in_url.is_some());
        assert_eq!(waiting.detail.as_deref(), Some(BROWSER_FAILED));
        assert_eq!(opened.lock().unwrap().len(), 1);
        std::fs::write(home.join("browser-returned"), "").unwrap();
        until(&accounts, Provider::Claude, "signed in", |s| s.state == State::Connected);
    }
    /// A page off Anthropic's own HTTPS hosts is never opened.
    #[test]
    fn claudes_sign_in_page_stays_on_anthropics_own_hosts() {
        let profile = Profile::new("account-claude-page");
        let (accounts, opened, _) = login_claude(&profile, &[("PAGE", "https://claude.com.example.net/authorize".into())]);
        accounts.connect(Provider::Claude);
        let status = until(&accounts, Provider::Claude, "refused", |s| s.state == State::Disconnected);
        assert_eq!(status.detail.as_deref(), Some("Claude Code gave an unexpected sign-in page."));
        assert!(opened.lock().unwrap().is_empty());
        for (url, fake, trusted) in [
            ("https://claude.ai/oauth/authorize?x=1", false, true),
            ("https://claude.com/cai/oauth/authorize", false, true),
            ("https://console.anthropic.com/oauth", false, true),
            ("http://claude.ai/oauth", false, false),
            ("https://user@claude.ai/oauth", false, false),
            ("https://evilclaude.ai/oauth", false, false),
            ("http://127.0.0.1:9/authorize", false, false),
            ("http://127.0.0.1:9/authorize", true, true),
        ] {
            assert_eq!(trusted_claude_url(url, fake).is_some(), trusted, "{url}");
        }
    }

    /// Claude Code 2.1.334 as far as auth import goes: `auth status` reads
    /// the store `CLAUDE_SECURESTORAGE_CONFIG_DIR` names (else its own config
    /// dir), and a login is one whose credentials still hold a token.
    const SHARED_CLAUDE: &str = r#"#!/bin/sh
echo "$*" >> "$PM_CALLS"
store="${CLAUDE_SECURESTORAGE_CONFIG_DIR-$CLAUDE_CONFIG_DIR}"
case "$*" in
"auth status")
    if grep -q token "$store/.credentials.json" 2>/dev/null; then
        echo '{"loggedIn":true,"email":null,"subscriptionType":"max"}'
    else
        echo '{"loggedIn":false}'
    fi
    exit ;;
"auth logout") rm -f "$store/.credentials.json"; exit ;;
esac
exit 2
"#;
    /// Codex 0.169's App Server as far as auth import goes: signed in while
    /// its home's `auth.json` (a link included) is there; its sign-out
    /// revokes and removes it.
    const SHARED_CODEX: &str = r#"#!/usr/bin/python3
import json, os, sys
auth = os.path.join(os.environ['CODEX_HOME'], 'auth.json')
for line in sys.stdin:
    r = json.loads(line)
    m, i = r.get('method'), r.get('id')
    if i is None:
        continue
    with open(os.environ['PM_CALLS'], 'a') as calls:
        calls.write(m + '\n')
    result = {}
    if m == 'account/read':
        email = json.load(open(auth)).get('email', 'person@example.com') if os.path.exists(auth) else None
        result = {'account': {'type': 'chatgpt', 'email': email, 'planType': 'plus'} if email else None}
    elif m == 'account/logout':
        os.remove(auth)
    elif m == 'model/list':
        result = {'data': [{'model': 'gpt-6.2-sol', 'displayName': 'GPT-6.2-Sol', 'isDefault': True}]}
    print(json.dumps({'id': i, 'result': result}), flush=True)
"#;
    fn import_lane(name: &str) -> (Profile, Arc<Accounts>, PathBuf) {
        use std::os::unix::fs::PermissionsExt as _;
        let profile = Profile::new(name);
        let calls = profile.0.join("calls");
        let mut vars = vec![("PM_CALLS", calls.display().to_string()), ("USER", "import-test".to_owned())];
        for (name, script) in [("claude", SHARED_CLAUDE), ("codex", SHARED_CODEX)] {
            let binary = profile.0.join(name);
            std::fs::write(&binary, script).unwrap();
            std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
            vars.push((if name == "claude" { "CLAUDE_BINARY" } else { "CODEX_BINARY" }, binary.display().to_string()));
        }
        let accounts = quiet(profile.environment(&Npm::refused(), &vars));
        (profile, accounts, calls)
    }
    /// The person's Claude Code login is offered while Powermove is signed
    /// out, used only once they choose it, let go of (never signed out) when
    /// they stop, and given up cleanly when it ends.
    #[test]
    fn claude_uses_the_persons_own_login_only_when_asked_and_never_signs_it_out() {
        let (profile, accounts, calls) = import_lane("account-import-claude");
        let cancel = AtomicBool::default();
        let person = profile.0.join(".claude");
        let refresh = || accounts.run(Provider::Claude, Job::Refresh, &cancel);
        assert!(!refresh().importable, "nothing to offer yet");
        std::fs::create_dir_all(&person).unwrap();
        std::fs::write(person.join(".credentials.json"), r#"{"claudeAiOauth":{"accessToken":"token-1"}}"#).unwrap();
        std::fs::write(person.join(".claude.json"), r#"{"oauthAccount":{"emailAddress":"person@example.com","organizationRateLimitTier":"default_claude_max_5x"}}"#).unwrap();
        let offered = refresh();
        assert_eq!((offered.state, offered.importable, offered.shared), (State::Disconnected, true, false));
        let status = accounts.run(Provider::Claude, Job::Import, &cancel);
        assert_eq!(status.state, State::Connected, "{status:?}");
        assert!(status.shared && !status.importable);
        assert_eq!(status.email.as_deref(), Some("person@example.com"));
        assert_eq!(status.plan.as_deref(), Some("Max"));
        let vars = accounts.environment.claude_vars().unwrap();
        assert_eq!(vars["CLAUDE_SECURESTORAGE_CONFIG_DIR"], person.display().to_string());
        assert_eq!(PathBuf::from(&vars["CLAUDE_CONFIG_DIR"]), profile.path().join("claude-runtime"));
        assert!(refresh().shared, "a refresh keeps using it");
        // Stop Using lets go of it: the person's Claude Code stays signed in.
        let status = accounts.run(Provider::Claude, Job::Disconnect, &cancel);
        assert_eq!(status.state, State::Disconnected);
        assert!(!std::fs::read_to_string(&calls).unwrap().contains("auth logout"));
        assert!(person.join(".credentials.json").is_file());
        assert!(!accounts.environment.claude_vars().unwrap().contains_key("CLAUDE_SECURESTORAGE_CONFIG_DIR"));
        assert!(status.importable, "still on offer");
        // It ends (refused at a refresh, Claude Code clears its tokens):
        // Powermove lets go, says so, and doesn't offer that login again.
        assert!(accounts.run(Provider::Claude, Job::Import, &cancel).shared);
        std::fs::write(person.join(".credentials.json"), r#"{"claudeAiOauth":{"accessToken":""}}"#).unwrap();
        let ended = refresh();
        assert_eq!(ended.state, State::Disconnected);
        assert_eq!(ended.detail.as_deref(), Some(crate::auth_import::CLAUDE_ENDED));
        assert!(!ended.shared && !ended.importable);
        assert!(!crate::auth_import::shared(&accounts.environment, Provider::Claude));
        // Signed in again in Claude Code: offered again.
        std::thread::sleep(Duration::from_millis(20));
        std::fs::write(person.join(".credentials.json"), r#"{"claudeAiOauth":{"accessToken":"token-2"}}"#).unwrap();
        assert!(refresh().importable);
    }
    /// Sign In Again on a shared login is Powermove's own sign-in: it lets
    /// go of the person's first, so the new login never lands in theirs.
    #[test]
    fn signing_in_again_lets_go_of_the_persons_login_first() {
        let (profile, accounts, _) = import_lane("account-import-reauth");
        let person = profile.0.join(".claude");
        std::fs::create_dir_all(&person).unwrap();
        std::fs::write(person.join(".credentials.json"), r#"{"accessToken":"token"}"#).unwrap();
        assert!(accounts.run(Provider::Claude, Job::Import, &AtomicBool::default()).shared);
        let cancel = AtomicBool::new(true);
        let _ = accounts.run(Provider::Claude, Job::Reauth, &cancel);
        assert!(!crate::auth_import::shared(&accounts.environment, Provider::Claude));
        assert!(!accounts.environment.claude_vars().unwrap().contains_key("CLAUDE_SECURESTORAGE_CONFIG_DIR"));
    }
    /// Codex shares the person's login file (a link), never their config,
    /// and stopping never runs Codex's sign-out, which would revoke it.
    #[test]
    fn codex_shares_the_persons_login_and_stopping_never_revokes_it() {
        let (profile, accounts, calls) = import_lane("account-import-codex");
        let cancel = AtomicBool::default();
        let person = profile.0.join(".codex");
        std::fs::create_dir_all(&person).unwrap();
        std::fs::write(person.join("auth.json"), r#"{"tokens":{"refresh_token":"rt-1"}}"#).unwrap();
        std::fs::write(person.join("config.toml"), "[mcp_servers.personal]\ncommand = \"secret-server\"\n").unwrap();
        let offered = accounts.run(Provider::Chatgpt, Job::Refresh, &cancel);
        assert_eq!((offered.state, offered.importable), (State::Disconnected, true));
        let status = accounts.run(Provider::Chatgpt, Job::Import, &cancel);
        assert_eq!(status.state, State::Connected, "{status:?}");
        assert!(status.shared);
        assert_eq!(status.email.as_deref(), Some("person@example.com"));
        assert_eq!(accounts.models(Provider::Chatgpt).len(), 1);
        let home = profile.path().join("codex-runtime");
        assert_eq!(std::fs::read_link(home.join("auth.json")).unwrap(), person.join("auth.json"));
        let config = std::fs::read_to_string(home.join("config.toml")).unwrap();
        assert!(!config.contains("secret-server"), "{config}");
        let status = accounts.run(Provider::Chatgpt, Job::Disconnect, &cancel);
        assert_eq!(status.state, State::Disconnected);
        assert!(!std::fs::read_to_string(&calls).unwrap().contains("account/logout"));
        assert!(person.join("auth.json").is_file());
        assert!(accounts.models(Provider::Chatgpt).is_empty());
        // Signed out in Codex: Powermove lets go and says so.
        assert!(accounts.run(Provider::Chatgpt, Job::Import, &cancel).shared);
        std::fs::remove_file(person.join("auth.json")).unwrap();
        let ended = accounts.run(Provider::Chatgpt, Job::Refresh, &cancel);
        assert_eq!(ended.state, State::Disconnected);
        assert_eq!(ended.detail.as_deref(), Some(crate::auth_import::CODEX_ENDED));
        assert!(!ended.importable);
        assert!(std::fs::symlink_metadata(home.join("auth.json")).is_err());
    }
    /// The person switches accounts in their CLI while Powermove shares it:
    /// the old account's saved sessions don't carry on under the new one.
    #[test]
    fn switching_accounts_in_the_cli_ends_the_old_accounts_sessions() {
        let (profile, accounts, _) = import_lane("account-import-switch");
        let cancel = AtomicBool::default();
        let person = profile.0.join(".codex");
        std::fs::create_dir_all(&person).unwrap();
        std::fs::write(person.join("auth.json"), r#"{"tokens":{"refresh_token":"rt-1"}}"#).unwrap();
        assert!(accounts.run(Provider::Chatgpt, Job::Import, &cancel).shared);
        let mark = profile.path().join("Agent State").join(format!("sign-in-{}.txt", Provider::Chatgpt.name()));
        let read = || std::fs::read_to_string(&mark).ok();
        let first = read();
        let same = accounts.run(Provider::Chatgpt, Job::Refresh, &cancel);
        assert_eq!(same.email.as_deref(), Some("person@example.com"));
        assert_eq!(read(), first, "the same account keeps its sessions");
        std::fs::write(person.join("auth.json"), r#"{"email":"other@example.com","tokens":{"refresh_token":"rt-9"}}"#)
            .unwrap();
        let other = accounts.run(Provider::Chatgpt, Job::Refresh, &cancel);
        assert_eq!((other.email.as_deref(), other.shared), (Some("other@example.com"), true));
        assert_ne!(read(), first, "another account starts over");
    }
    /// Settings open on a shared login notices it ended (signed out in
    /// Codex) without a run failing first, and offers sign-in again.
    #[test]
    fn settings_notices_when_a_shared_login_ends() {
        let (profile, accounts, calls) = import_lane("account-import-recheck");
        let person = profile.0.join(".codex");
        std::fs::create_dir_all(&person).unwrap();
        std::fs::write(person.join("auth.json"), r#"{"tokens":{"refresh_token":"rt-1"}}"#).unwrap();
        accounts.import(Provider::Chatgpt);
        until(&accounts, Provider::Chatgpt, "shared", |s| s.shared && s.state == State::Connected);
        let recheck = || {
            accounts.slots.lock().unwrap().get_mut(Provider::Chatgpt.name()).unwrap().import_checked = None;
            accounts.recheck_import(Provider::Chatgpt);
        };
        let reads = || std::fs::read_to_string(&calls).unwrap().matches("account/read").count();
        let idle = |what: &str| {
            let deadline = Instant::now() + Duration::from_secs(20);
            while accounts.slots.lock().unwrap()[Provider::Chatgpt.name()].worker {
                assert!(Instant::now() < deadline, "{what}");
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        // Unchanged since it was shared: left alone.
        let before = reads();
        recheck();
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(reads(), before, "an unchanged login is left alone");
        // Changed (Codex saved a new token) before Settings ever looked:
        // asked again, still shared, and that is the new baseline.
        std::fs::write(person.join("auth.json"), r#"{"tokens":{"refresh_token":"rt-1b"}}"#).unwrap();
        recheck();
        until(&accounts, Provider::Chatgpt, "asked again", |_| reads() > before);
        idle("the check finishes");
        assert!(accounts.status(Provider::Chatgpt).shared);
        let after = reads();
        recheck();
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(reads(), after, "the new token is the baseline");
        std::fs::remove_file(person.join("auth.json")).unwrap();
        recheck();
        let ended = until(&accounts, Provider::Chatgpt, "ended", |s| s.state == State::Disconnected);
        assert_eq!(ended.detail.as_deref(), Some(crate::auth_import::CODEX_ENDED));
        assert!(!ended.shared);
        // Signed in to Codex again: offered, and the old ending forgotten.
        std::fs::write(person.join("auth.json"), r#"{"tokens":{"refresh_token":"rt-2"}}"#).unwrap();
        recheck();
        let offered = until(&accounts, Provider::Chatgpt, "offered again", |s| s.importable);
        assert_eq!(offered.detail, None);
    }
}

