//! First launch: which path this launch takes, the migration worker, consent,
//! outcomes and onboarding. `Flow` is the whole state machine and owns no thread
//! or window, so every path is tested on synthetic profiles. `drive` runs it.
//!
//! Decisions: the app shares `pm_first_launch::default_paths` with the coordinator;
//! a clean outcome goes straight to the editor, because the normal path takes no
//! click. The full-screen migration shows once, on the launch that imports. A
//! later launch never waits on the original app and shows no window for it
//! (`pm_first_launch::later` holds the rule); newer work there comes in only
//! when the person asks, with its progress in this window.
use crate::extension_transfer::Update;
use anyhow::Result;
use pm_first_launch::{
    Config, DeltaPrepared, Event, KeychainDenied, Launch, LowDisk, Outcome, ProfileRefused, Step,
    later, onboarding_completed,
    secrets::MacKeychain,
    source_access::{self, Activity, Choice as FolderChoice},
    surfaces::{
        extensions::{Gate as ExtensionGate, Model as Extensions, Place},
        migration::{Failure, Gate, Model, Report, bytes},
    },
};
use pm_kernel::locks::{ElectronOwner, electron_owner};
use pm_services::surface_backing::onboarding::{Choice as Chosen, Onboarding, Step as Onboard};
use pm_shell::welcome::{
    Build, Button, Choice, Frame, Page, Progress, Row, Scene, Severity, SignInStage, StepRow,
};
use crate::first_run_request::{self as request, Ask, Standing};
use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

const APPLICATION_SUPPORT: &str = "Library/Application Support";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    /// Absent on an override with no source: isolated dev and test profiles.
    pub config: Option<Config>,
    /// Original-app discovery for extensions and Storage, independent of migration.
    pub original: Option<Config>,
    pub profile: PathBuf,
    pub launch: Launch,
    pub onboard: bool,
    /// Where other apps (Handy, Hex) keep speech models, under the same home:
    /// the speech step offers their copies.
    pub speech_places: Option<pm_transcribe::found::Places>,
}
impl Plan {
    /// Migration keeps its isolated-profile rules. Original-app discovery also
    /// uses the shipped folder unless a synthetic run opts out explicitly.
    pub fn resolve(
        profile: Option<PathBuf>,
        electron: Option<PathBuf>,
        home: Option<std::ffi::OsString>,
    ) -> Option<Self> {
        let support = home
            .clone()
            .filter(|home| !home.is_empty())
            .map(|home| PathBuf::from(home).join(APPLICATION_SUPPORT));
        let isolated = profile.is_some();
        let defaults = support.as_deref().map(pm_first_launch::default_paths);
        let profile = profile.or_else(|| defaults.as_ref().map(|c| c.native_profile.clone()))?;
        // Powermove Preview never brings anything in from the original app:
        // its library is a copy of Powermove's (`crate::preview`). Nor does
        // Powermove Staging, whose library is its own.
        let preview = pm_first_launch::preview::identity().preview || pm_environment::STAGING;
        let original = Self::original_source(
            &profile,
            electron.clone(),
            defaults.as_ref(),
            preview
                || std::env::var_os("PM_NATIVE_NO_ORIGINAL").as_deref()
                    == Some(std::ffi::OsStr::new("1")),
        );
        let config = match (electron, isolated) {
            _ if preview => None,
            (Some(electron_profile), _) => Some(Config {
                electron_profile,
                native_profile: profile.clone(),
            }),
            (None, false) => defaults,
            (None, true) => None,
        };
        let launch = config
            .as_ref()
            .map_or(Launch::Fresh, pm_first_launch::detect);
        // A development review may walk onboarding on an isolated profile.
        let review =
            cfg!(debug_assertions) && std::env::var_os("PM_NATIVE_REVIEW_ONBOARDING").is_some();
        // Until this app's own onboarding finishes (its marker, never the
        // original app's, which comes across with a copied library): a
        // copy, or a quit in the middle of the steps, still leads to them.
        // The hub cache variables count only for this process's own home,
        // which a development build never looks in (only a review's scratch
        // home, `PM_NATIVE_REVIEW_SPEECH_HOME`).
        let own = home.as_deref() == std::env::var_os("HOME").as_deref();
        let speech_home = match own && cfg!(debug_assertions) {
            true => std::env::var_os("PM_NATIVE_REVIEW_SPEECH_HOME"),
            false => home.clone(),
        };
        let real = own && !cfg!(debug_assertions);
        let speech_places = speech_home.and_then(|home| {
            pm_transcribe::found::Places::with_env(|name| match name {
                "HOME" => Some(home.clone()),
                _ if real => std::env::var_os(name),
                _ => None,
            })
        });
        Some(Self {
            onboard: (!isolated || review) && !onboarding_completed(&profile),
            config,
            original,
            profile,
            launch,
            speech_places,
        })
    }
    fn original_source(
        profile: &Path,
        electron: Option<PathBuf>,
        defaults: Option<&Config>,
        disabled: bool,
    ) -> Option<Config> {
        if disabled {
            return None;
        }
        Some(Config {
            electron_profile: electron.or_else(|| defaults.map(|c| c.electron_profile.clone()))?,
            native_profile: profile.to_owned(),
        })
    }
    /// The original app for extension transfer and Storage; never enables migration.
    pub fn electron(&self) -> Option<PathBuf> {
        self.original
            .as_ref()
            .map(|c| c.electron_profile.clone())
            .filter(|p| p.is_dir())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Run {
    Ordinary,
    WithConsent,
    SkipConsent,
    /// After the folder explanation: Continue (macOS then asks) or Skip These Files.
    Folders(FolderChoice),
}
#[derive(Clone, Debug)]
pub enum Finished {
    Outcome(Outcome),
    /// A finished copy and its report, read on the worker.
    Ready(Outcome, Result<Report, String>),
    Paused,
    LowDisk(LowDisk),
    ProfileRefused(String),
    Denied(String),
    Failed(Failure, String),
}
#[derive(Debug)]
pub enum Message {
    Event(Event),
    /// A provider's sign-in changed: its line in the prompt box's menu, `None`
    /// for not connected.
    Account(pm_agents::Provider, Option<String>),
    /// The models a provider lists, for the prompt box's menu.
    Models(pm_agents::Provider, Vec<pm_agents::account::Model>),
    /// Who is signed in to Powermove changed (name or email), `None` for
    /// nobody: the account step shows it.
    Powermove(Option<String>),
    /// The account's billing changed: Aerolite, or what Free is offered.
    AeroPlan(AeroPlan),
    /// The account step's code went out, or why it didn't (the registry's
    /// error code: `network`, `api:rate_limited` …).
    CodeSent(Result<(), String>),
    /// The code was checked: the account's email, or the error code
    /// (`api:unauthorized` wrong, `api:gone` expired, `network`).
    Verified(Result<String, String>),
    /// Google's return link signed the account in (its email), or why not
    /// (the sentence for the step's error line).
    Google(Result<String, String>),
    Finished(Finished),
    /// The waiting original app has gone; the copy can start.
    ElectronClosed,
    /// Bringing in the original app's extensions (N004–N006).
    Extensions(Update),
    /// The requested bring-in of recent work ended.
    Recent(RecentEnd),
    /// The agent's thread on the interface asked for, as it stands.
    Interface(pm_builtins::InterfaceFeed),
    /// The library couldn't open for that request, which waits for the end of
    /// setup.
    InterfaceLater(u64),
    /// The editor working behind setup, as its window draws now.
    Live(pm_shell::welcome::LiveImage),
}
/// How a requested bring-in of recent work ended.
#[derive(Clone, Debug)]
pub enum RecentEnd {
    Done,
    WaitingForElectron,
    Failed {
        reason: String,
        low_disk: Option<(u64, u64)>,
        details: String,
    },
}
/// The person asked to bring in recent work (Settings › Storage or Home):
/// it runs before the library opens, on screen.
#[derive(Clone, Debug, PartialEq)]
enum Recent {
    Running {
        step: Option<Step>,
        progress: Option<(usize, usize)>,
    },
    /// The original app is open; this waits for it to quit.
    Waiting,
    Failed {
        reason: String,
        low_disk: Option<(String, String)>,
        details: String,
    },
}
/// Leaving the gate for the editor. `Enter` happens at most once per attempt.
#[derive(Debug)]
enum Entry {
    Waiting,
    Entering,
    Failed { details: String },
    /// An agent's call outlasted the wait for it.
    AgentWorking,
}
#[derive(Clone, Copy, Debug, PartialEq)]
enum StopAgent {
    Asked,
    Chosen,
}
#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    Run(Run),
    Pause,
    /// Watch the local original app until it quits.
    Watch,
    Quit,
    ShowReport,
    /// Stop waiting on the unanswered macOS folder prompt; those files stay offline.
    SkipFolder,
    /// Open the library and the editor, applying the choices if there are any.
    Enter(Option<serde_json::Value>),
    /// Stop what an agent's helper works on, which keeps the library.
    StopAgent,
    /// Look for original-app extensions the library doesn't have (read-only).
    ScanExtensions,
    /// Bring In Extensions: copy and check them on a worker.
    RunExtensions,
    /// Not Now: remember it, so later launches don't ask again.
    DeclineExtensions,
    /// Sign in to an agent's provider, as Settings › Providers does (the
    /// provider's own sign-in, in the browser).
    Connect(pm_agents::Provider),
    /// Take the code that sign-in's page showed.
    EnterCode,
    /// The page of a sign-in that waits on the browser, opened again.
    SignInPage(pm_agents::Provider),
    /// Checkout for Aero's plan (this id), in the browser.
    Subscribe(String),
    /// The account step: email a code to this address (the sign-in sheet's
    /// own request, `cloud::send_code`).
    SendCode(String),
    /// The account step: check the code, then save the session and read the
    /// account (`cloud::verify_code`).
    VerifyCode {
        email: String,
        code: String,
    },
    /// The action `id` after a while (the signed-in check's pause, Resend's
    /// countdown).
    After(Duration, &'static str),
    /// The account step's Continue with Google: the registry's page in the
    /// browser, finished by the `powermove://auth` return link (the sign-in
    /// sheet's own, `cloud::sign_in_with_google`).
    Google,
    /// Back from the browser: a late return link finds nothing waiting
    /// (`cloud::cancel_google`).
    CancelGoogle,
    /// The prompt box's request: the app's first window opens unseen behind
    /// setup and its Agent starts on it at once.
    Interface(pm_builtins::InterfaceRequest),
    /// Edit Request: the run on this request stops where it is.
    StopInterface(u64),
    /// Undo: the interface made is turned off.
    UndoInterface,
    /// Bring in the recent work the person asked for, before the library opens.
    BringIn,
    /// Open without it: the request is withdrawn.
    WithdrawRequest,
}
impl From<crate::sign_in::Effect> for Effect {
    fn from(effect: crate::sign_in::Effect) -> Self {
        use crate::sign_in::Effect as E;
        match effect {
            E::SendCode(email) => Effect::SendCode(email),
            E::VerifyCode { email, code } => Effect::VerifyCode { email, code },
            E::After(wait, id) => Effect::After(wait, id),
        }
    }
}
/// The onboarding steps' choices so far.
#[derive(Debug)]
pub(crate) struct Choices {
    pub timeline: String,
    /// The Powermove account's plan: Aerolite, or what Free is offered.
    pub aero: AeroPlan,
    /// The local model that downloads once the library is open: the
    /// recommended one until another is picked.
    pub speech: String,
    /// Cloud | Local on the speech step, once the person picks (`cloud` or
    /// `local`); until then it follows the plan (Cloud on Aerolite).
    pub speech_source: Option<String>,
    /// Speech to text was passed with Not Now: nothing downloads, and
    /// Settings › Transcription sets it up later.
    pub speech_later: bool,
    /// Speech models another app on this Mac has (id: the app), once a look
    /// on a worker has finished: the speech step offers those copies.
    pub found:
        std::sync::Arc<std::sync::OnceLock<std::collections::BTreeMap<String, &'static str>>>,
}
/// Aero's plan as the account's billing has it: not read yet (or signed
/// out), Free with the plan the backend offers (its id, name and price), or
/// on a plan.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) enum AeroPlan {
    #[default]
    Unknown,
    Offer {
        id: String,
        name: String,
        /// `$9.99`, and the credits a month (`1,000`).
        price: String,
        credits: String,
    },
    On(String),
}
impl AeroPlan {
    /// From the account fact's billing (`cloud::fact`).
    pub(crate) fn from_fact(billing: &serde_json::Value) -> Self {
        if billing["state"] != "ready" {
            return Self::Unknown;
        }
        if billing["subscribed"] == true {
            return billing["plan"]["name"]
                .as_str()
                .map_or(Self::Unknown, |name| Self::On(name.to_owned()));
        }
        let plan = &billing["plans"][0];
        match (
            plan["id"].as_str(),
            plan["name"].as_str(),
            plan["priceCents"].as_u64(),
        ) {
            (Some(id), Some(name), Some(cents)) => Self::Offer {
                id: id.to_owned(),
                name: name.to_owned(),
                price: format!("${}.{:02}", cents / 100, cents % 100),
                credits: pm_agents::inference::grouped(plan["credits"].as_u64().unwrap_or(0)),
            },
            _ => Self::Unknown,
        }
    }
}
impl Choices {
    /// Cloud | Local as the speech step shows it: the person's pick; else
    /// Cloud on Aerolite (inference included) and Local on Free.
    pub(crate) fn speech_segment(&self) -> &str {
        match (&self.speech_source, &self.aero) {
            (Some(source), _) => source,
            (None, AeroPlan::On(_)) => "cloud",
            (None, _) => "local",
        }
    }
}
impl Default for Choices {
    fn default() -> Self {
        Self {
            timeline: "layers".into(),
            aero: AeroPlan::default(),
            speech: pm_transcribe::store::catalog()
                .into_iter()
                .find(|m| m.recommended)
                .map(|m| m.id)
                .unwrap_or_default(),
            speech_source: None,
            speech_later: false,
            found: Default::default(),
        }
    }
}
pub struct Flow {
    pub model: Model,
    plan: Plan,
    onboarding: Option<Onboarding>,
    choices: Choices,
    /// The prompt box, and the editor it asked for.
    ask: Ask,
    /// Where setup stood when a change was asked for from "It's Yours Now".
    resume: Option<Onboard>,
    details: Option<String>,
    low_disk: Option<(String, String)>,
    report_unread: bool,
    error: Option<String>,
    consent_run: bool,
    entry: Entry,
    /// Onboarding's choices, kept so a failed attach can be tried again.
    chosen: Option<serde_json::Value>,
    /// The original app's extensions on offer, before the library opens.
    extensions: Option<Extensions>,
    /// Recent work the person asked to bring in, before the library opens.
    recent: Option<Recent>,
    /// The prompt box's sign-ins, by provider: what each row of its menu
    /// says.
    accounts: std::collections::BTreeMap<String, String>,
    /// The models each of them lists.
    models: std::collections::BTreeMap<String, Vec<pm_agents::account::Model>>,
    /// A development review shows one frame and does nothing else
    /// (`PM_NATIVE_REVIEW_FRAME`).
    review: bool,
    /// Who is signed in to Powermove (name or email), for the account step.
    powermove: Option<String>,
    /// The account step's email, then the code sent to it.
    sign_in: SignInFlow,
    /// The library opened and the first run handed off into the app: no
    /// window of the first run ever shows again (a later sign-in or billing
    /// change still reaches the flow).
    entered: bool,
    /// An agent's helper still holds the library: the one wait that shows.
    agent_busy: bool,
    /// Whether to stop the agent's task is being asked, or was chosen.
    stop: Option<StopAgent>,
    /// Another wait began after the stop was chosen: there is no third.
    stop_waited: bool,
    /// The onboarding step on screen and since when (telemetry's time on it).
    step_since: Option<(Onboard, std::time::Instant)>,
}
// The account step's sign-in is `sign_in::SignInFlow`, the same as the
// sign-in sheet's.
use crate::sign_in::SignInFlow;
impl Flow {
    pub fn new(plan: Plan) -> Self {
        let mut model = Model::default();
        if let Some(config) = &plan.config {
            model.electron_owner_local =
                electron_owner(&config.electron_profile) == ElectronOwner::Local;
        }
        let choices = Choices::default();
        if plan.onboard
            && let Some(places) = plan.speech_places.clone()
        {
            let found = choices.found.clone();
            let _ = std::thread::Builder::new()
                .name("pm-onboarding-speech-find".into())
                .spawn(move || {
                    let catalog = pm_transcribe::store::catalog();
                    let _ = found.set(places.scan(&catalog, &Default::default()));
                });
        }
        Self {
            model,
            onboarding: None,
            choices,
            ask: Ask::default(),
            resume: None,
            accounts: Default::default(),
            models: Default::default(),
            review: false,
            // Development builds: the account step as if signed in, for
            // review (`PM_NATIVE_REVIEW_ACCOUNT=<name or email>`).
            powermove: std::env::var("PM_NATIVE_REVIEW_ACCOUNT")
                .ok()
                .filter(|v| cfg!(debug_assertions) && !v.is_empty()),
            sign_in: SignInFlow::default(),
            details: None,
            low_disk: None,
            report_unread: false,
            error: None,
            consent_run: false,
            entry: Entry::Waiting,
            chosen: None,
            extensions: None,
            recent: None,
            entered: false,
            agent_busy: false,
            stop: None,
            stop_waited: false,
            step_since: None,
            plan,
        }
    }
    /// Where the launch starts.
    pub fn start(&mut self) -> Vec<Effect> {
        // Development builds: one first-launch frame on its own, for review
        // (`PM_NATIVE_REVIEW_FRAME=consent|ready|low-disk|original-running|
        // original-elsewhere|denied|library-failed|agent-waiting|
        // agent-working|agent-stop|agent-stopping`); nothing runs.
        #[cfg(debug_assertions)]
        if let Ok(name) = std::env::var("PM_NATIVE_REVIEW_FRAME")
            && self.show_for_review(&name)
        {
            return vec![];
        }
        if self.plan.launch == Launch::Migrate {
            return vec![Effect::Run(Run::Ordinary)];
        }
        if self.plan.onboard {
            ONBOARDED.store(true, std::sync::atomic::Ordering::Relaxed);
            self.onboarding = Some(Onboarding::new(true));
            return vec![];
        }
        // Asked for from Settings › Storage or Home, the launch before.
        if self.plan.launch == Launch::Later
            && let Some(config) = &self.plan.config
            && later::requested(&config.native_profile)
        {
            if config.electron_profile.is_dir() {
                self.recent = Some(Recent::Running {
                    step: None,
                    progress: None,
                });
                return vec![Effect::BringIn];
            }
            later::cancel_request(&config.native_profile);
        }
        // An existing library and an original app with extensions it may not
        // have yet: look first (nothing shows unless there's something to
        // offer). After Not Now, only Settings › Storage asks.
        let declined = |c: &Config| {
            pm_first_launch::extension_transfer::declined(&c.native_profile).unwrap_or(false)
        };
        if crate::extension_transfer::eligible(self.plan.original.as_ref())
            .is_some_and(|c| !declined(&c))
        {
            return vec![Effect::ScanExtensions];
        }
        self.enter()
    }
    /// Whether this launch has a Welcome window to show.
    pub fn visible(&self) -> bool {
        if self.entered {
            return false;
        }
        self.review
            || self.plan.launch == Launch::Migrate
            || self.onboarding.is_some()
            || self.extensions.is_some()
            || self.recent.is_some()
            || self.agent_busy
            || matches!(self.entry, Entry::Failed { .. } | Entry::AgentWorking)
    }
    /// Puts the flow on the named frame for review, with plausible synthetic
    /// numbers. False for a name it doesn't know.
    #[cfg(debug_assertions)]
    fn show_for_review(&mut self, name: &str) -> bool {
        use pm_first_launch::surfaces::migration::Summary;
        let summary = |projects| Summary {
            projects,
            history_refusals: 0,
            missing_projects: 0,
            blocked_owners: 0,
            proxy_only: 0,
            already_offline: 0,
            not_reached: 0,
        };
        match name {
            "consent" => self.model.gate = Gate::Consent,
            "denied" => self.model.gate = Gate::Denied,
            "ready" => {
                self.model.gate = Gate::Complete;
                self.model.summary = Some(summary(4));
            }
            "low-disk" => {
                self.model.gate = Gate::LowDisk;
                self.low_disk = Some(("2.4 GB".into(), "1.1 GB".into()));
            }
            "original-running" => self.model.gate = Gate::WaitingLocal,
            "original-elsewhere" => self.model.gate = Gate::WaitingUnknown,
            "library-failed" => {
                self.entry = Entry::Failed {
                    details: "The library is in use by another copy of Powermove.".into(),
                }
            }
            "agent-waiting" => {
                self.entry = Entry::Entering;
                self.agent_busy = true;
            }
            "agent-working" => self.entry = Entry::AgentWorking,
            "agent-stop" => {
                self.entry = Entry::AgentWorking;
                self.stop = Some(StopAgent::Asked);
            }
            "agent-stopping" => {
                self.entry = Entry::Entering;
                self.agent_busy = true;
                self.stop = Some(StopAgent::Chosen);
            }
            _ => return false,
        }
        self.review = true;
        // The window outside the stage: no intro, no steps.
        self.plan.onboard = false;
        self.onboarding = None;
        true
    }
    fn after_migration(&mut self) -> Vec<Effect> {
        // The copy brought the original app's onboarding marker; the steps
        // the launch planned still follow (`Plan::onboard`).
        if self.plan.onboard {
            ONBOARDED.store(true, std::sync::atomic::Ordering::Relaxed);
            self.onboarding = Some(Onboarding::new(true));
            return vec![];
        }
        self.enter()
    }
    fn enter(&mut self) -> Vec<Effect> {
        self.entry = Entry::Entering;
        self.agent_busy = false;
        self.stop = None;
        self.stop_waited = false;
        vec![Effect::Enter(self.chosen.clone())]
    }
    /// The library opened and the app's first window is up: the first run is
    /// over for this launch.
    pub fn entered(&mut self) {
        self.entered = true;
    }
    /// An agent's helper is finishing a call before it lets go of the library.
    pub fn waiting_for_agent(&mut self) -> Vec<Effect> {
        self.agent_busy = matches!(self.entry, Entry::Entering) && !self.entered;
        vec![]
    }
    /// The library didn't open. The editor stays closed and the person can retry.
    pub fn enter_failed(&mut self, details: String) -> Vec<Effect> {
        self.entry = Entry::Failed { details };
        self.agent_busy = false;
        self.stop = None;
        vec![]
    }
    /// The agent let go of the library, which opens now.
    pub fn agent_let_go(&mut self) -> Vec<Effect> {
        self.agent_busy = false;
        self.stop = None;
        vec![]
    }
    /// The wait ended before the agent's call did. The agent goes on, and the
    /// person can try again. A question on screen stays there. A stop chosen
    /// late in the wait takes longer than what was left of it: one more follows.
    pub fn agent_still_working(&mut self) -> Vec<Effect> {
        if self.stop == Some(StopAgent::Chosen) {
            if !self.stop_waited {
                return self.wait_for_stop();
            }
            self.stop = None;
        }
        self.entry = Entry::AgentWorking;
        self.agent_busy = false;
        vec![]
    }
    /// Asks for the library again while the agent's task is being stopped.
    fn wait_for_stop(&mut self) -> Vec<Effect> {
        let effects = self.enter();
        self.agent_busy = true;
        self.stop = Some(StopAgent::Chosen);
        self.stop_waited = true;
        effects
    }
    /// The worker's live bytes and any unanswered folder prompt, polled. True if
    /// the frame changed.
    pub fn activity(&mut self, bytes: (u64, u64), waiting: Option<String>) -> bool {
        let bytes = Some(bytes).filter(|(_, total)| *total > 0);
        let changed = self.model.bytes != bytes || self.model.waiting_folder != waiting;
        self.model.bytes = bytes;
        self.model.waiting_folder = waiting;
        changed
    }
    pub fn message(&mut self, message: Message) -> Vec<Effect> {
        match message {
            Message::Powermove(identity) => {
                // A review's pretend account stays as it is.
                if !(cfg!(debug_assertions) && std::env::var_os("PM_NATIVE_REVIEW_ACCOUNT").is_some()) {
                    self.powermove = identity;
                }
                self.connected()
            }
            Message::AeroPlan(plan) => {
                if matches!(plan, AeroPlan::On(_)) {
                    self.ask.buying = false;
                }
                self.choices.aero = plan;
                self.connected()
            }
            Message::Interface(feed) => {
                // Ready beside the page that waits for it: shown at once.
                // On another step the window's top says so.
                if self.ask.feed(feed)
                    && self.onboarding.as_ref().map(|o| o.step) == Some(Onboard::Building)
                {
                    self.ask.viewing = true;
                }
                vec![]
            }
            Message::InterfaceLater(number) => {
                self.ask.later(number);
                vec![]
            }
            Message::Live(live) => {
                self.ask.live = Some(live);
                vec![]
            }
            Message::CodeSent(result) => self.code_sent(result),
            Message::Verified(result) => self.verified(result),
            Message::Google(result) => self.google_returned(result),
            Message::Models(provider, models) => {
                self.models.insert(provider.name().into(), models);
                vec![]
            }
            Message::Account(provider, line) => {
                match line {
                    Some(line) => self.accounts.insert(provider.name().into(), line),
                    None => self.accounts.remove(provider.name()),
                };
                self.connected()
            }
            Message::Event(event) => {
                if let Some(Recent::Running { step, progress }) = &mut self.recent {
                    match event {
                        Event::Started(started) => {
                            *step = Some(started);
                            *progress = None;
                        }
                        Event::Progress { done, total, .. } if total > 0 => {
                            *progress = Some((done, total))
                        }
                        _ => {}
                    }
                    return vec![];
                }
                self.model.event(&event);
                vec![]
            }
            Message::ElectronClosed if self.recent == Some(Recent::Waiting) => {
                self.recent = Some(Recent::Running {
                    step: None,
                    progress: None,
                });
                vec![Effect::BringIn]
            }
            Message::ElectronClosed => {
                self.model.electron_owner_local = false;
                vec![Effect::Run(Run::Ordinary)]
            }
            Message::Recent(end) => self.recent_end(end),
            Message::Finished(finished) => self.finished(finished),
            Message::Extensions(update) => self.extensions_update(update),
        }
    }
    fn recent_end(&mut self, end: RecentEnd) -> Vec<Effect> {
        match end {
            RecentEnd::Done => self.start_after_recent(),
            RecentEnd::WaitingForElectron => {
                self.recent = Some(Recent::Waiting);
                let local = self.plan.config.as_ref().is_some_and(|c| {
                    electron_owner(&c.electron_profile) == ElectronOwner::Local
                });
                if local { vec![Effect::Watch] } else { vec![] }
            }
            RecentEnd::Failed {
                reason,
                low_disk,
                details,
            } => {
                self.recent = Some(Recent::Failed {
                    reason,
                    low_disk: low_disk.map(|(needed, available)| (bytes(needed), bytes(available))),
                    details,
                });
                vec![]
            }
        }
    }
    /// After the bring-in the library opens. The extensions look waits for the
    /// next launch: the window already open would show it as a second step.
    fn start_after_recent(&mut self) -> Vec<Effect> {
        self.recent = None;
        self.enter()
    }
    fn recent_action(&mut self, id: &str) -> Vec<Effect> {
        match (&self.recent, id) {
            (_, "quit") => vec![Effect::Quit],
            (Some(Recent::Waiting), "open_native") => {
                let mut effects = vec![Effect::WithdrawRequest];
                effects.extend(self.start_after_recent());
                effects
            }
            (Some(Recent::Failed { .. }), "open_native") => self.start_after_recent(),
            _ => vec![],
        }
    }
    fn extensions_update(&mut self, update: Update) -> Vec<Effect> {
        match update {
            // Only while startup still waits: never after the library opened.
            Update::Scanned(scan) if matches!(self.entry, Entry::Waiting) => match scan {
                Ok(found) if found.scan.should_offer() && self.extensions.is_none() => {
                    self.extensions = Some(found.model(Place::Startup));
                    vec![]
                }
                Ok(_) => self.enter(),
                // Unreadable: say nothing and open; Settings can try again.
                Err(error) => {
                    eprintln!("Looking for the original app’s extensions stopped: {error}");
                    self.enter()
                }
            },
            Update::Scanned(_) => vec![],
            Update::Progress(progress) => {
                if let Some(model) = self.extensions.as_mut() {
                    model.progress(progress);
                }
                vec![]
            }
            Update::Finished(result) => {
                if let Some(model) = self.extensions.as_mut() {
                    model.finished(result);
                }
                vec![]
            }
        }
    }
    /// N004–N006. Declining never blocks the library: Not Now opens it.
    fn extensions_action(&mut self, id: &str) -> Vec<Effect> {
        let Some(model) = self.extensions.as_mut() else {
            return vec![];
        };
        match (model.gate, id) {
            (ExtensionGate::Offer, "bring_in") | (ExtensionGate::Failed, "try_again") => {
                model.start();
                vec![Effect::RunExtensions]
            }
            (ExtensionGate::Offer, "not_now") => {
                let mut effects = vec![Effect::DeclineExtensions];
                effects.extend(self.enter());
                effects
            }
            (ExtensionGate::Done | ExtensionGate::Failed, "open_native") => self.enter(),
            _ => vec![],
        }
    }
    fn finished(&mut self, finished: Finished) -> Vec<Effect> {
        let consent = std::mem::take(&mut self.consent_run);
        match finished {
            Finished::Outcome(outcome) => {
                self.model.outcome(&outcome);
                match outcome {
                    Outcome::WaitingForElectron => {
                        if let Some(config) = &self.plan.config {
                            self.model.electron_owner_local =
                                electron_owner(&config.electron_profile) == ElectronOwner::Local;
                        }
                        self.model.outcome(&Outcome::WaitingForElectron);
                        if self.model.electron_owner_local {
                            vec![Effect::Watch]
                        } else {
                            vec![]
                        }
                    }
                    Outcome::NeedsSecretConsent { .. }
                    | Outcome::NeedsFolderAccess { .. }
                    | Outcome::Complete { .. } => vec![],
                }
            }
            Finished::Ready(outcome, report) => {
                self.model.outcome(&outcome);
                // An unread report may hide conflicts, so it can't count as clean.
                let reported = match &report {
                    Ok(report) => {
                        self.model.report(report);
                        report.rows.is_empty()
                    }
                    Err(_) => {
                        self.report_unread = true;
                        self.model.report_needs_review = true;
                        false
                    }
                };
                let clean = reported
                    && self
                        .model
                        .summary
                        .as_ref()
                        .is_none_or(|s| s.rows().is_empty());
                if clean {
                    self.after_migration()
                } else {
                    vec![]
                }
            }
            Finished::Paused => {
                self.model.gate = Gate::Paused;
                vec![]
            }
            Finished::LowDisk(low) => {
                self.low_disk = Some((bytes(low.needed), bytes(low.available)));
                self.model.gate = Gate::LowDisk;
                vec![]
            }
            Finished::ProfileRefused(details) => {
                self.details = Some(details);
                self.model.gate = Gate::ProfileRefused;
                vec![]
            }
            Finished::Denied(reason) => {
                self.model.keychain_error = Some(reason);
                self.model.gate = Gate::Denied;
                vec![]
            }
            Finished::Failed(failure, details) => {
                self.details = Some(details);
                self.model.failure = failure;
                self.model.gate = if consent { Gate::Denied } else { Gate::Failed };
                vec![]
            }
        }
    }
    /// An agent's row: its sign-in, or, with that out in the browser, its page
    /// again (closed, or never seen).
    fn connect_or_reopen(&self, provider: pm_agents::Provider) -> Effect {
        match self.accounts.get(provider.name()) {
            Some(line) if line == REOPEN => Effect::SignInPage(provider),
            _ => Effect::Connect(provider),
        }
    }
    /// The account step's own actions; `None` for the step's ordinary ones
    /// (Back from the email, Not now).
    fn sign_in_action(&mut self, id: &str) -> Option<Vec<Effect>> {
        let signed_in = self.powermove.is_some() && !self.sign_in.switching;
        let s = &mut self.sign_in;
        let none = Some(vec![]);
        // The account step's own: who is signed in already, another
        // account, and on from the check.
        match (s.stage, id) {
            (SignInStage::Email, "continue") if signed_in => return None,
            (SignInStage::Email, "escape") if s.switching => {
                s.switching = false;
                s.error = None;
                return none;
            }
            (SignInStage::Email, "use_other") if signed_in => {
                s.switching = true;
                s.email.clear();
                s.revision += 1;
                return none;
            }
            // Leaving the check for the timeline: back on the step, who is
            // signed in.
            (SignInStage::Done, "back") => {
                s.stage = SignInStage::Email;
                return None;
            }
            (SignInStage::Done, "continue" | "signed_in") => {
                s.stage = SignInStage::Email;
                s.switching = false;
                self.onboarding.as_mut().map(|o| o.advance());
                return none;
            }
            // Continue with Google: the step waits on the browser.
            (SignInStage::Email, "google") => {
                if s.busy {
                    return none;
                }
                s.stage = SignInStage::Browser;
                s.error = None;
                // The answer is this step's, not the prompt box's.
                self.ask.google = false;
                return Some(vec![Effect::Google]);
            }
            // Back from the browser: the email again, as it was typed.
            (SignInStage::Browser, "back" | "escape") => {
                s.stage = SignInStage::Email;
                return Some(vec![Effect::CancelGoogle]);
            }
            (SignInStage::Browser, "not_now") => {
                s.stage = SignInStage::Email;
                self.onboarding.as_mut().map(|o| o.advance());
                return Some(vec![Effect::CancelGoogle]);
            }
            (SignInStage::Browser, _) => return none,
            _ => {}
        }
        // The email and the code, as everywhere the sign-in shows.
        if let Some(effects) = s.act(id) {
            return Some(effects.into_iter().map(Effect::from).collect());
        }
        match id {
            "escape" | "tick" | "signed_in" | "change" | "resend" | "retry" | "use_other" => none,
            _ => None,
        }
    }
    fn code_sent(&mut self, result: Result<(), String>) -> Vec<Effect> {
        let effects = self.sign_in.code_sent(result);
        effects.into_iter().map(Effect::from).collect()
    }
    fn verified(&mut self, result: Result<String, String>) -> Vec<Effect> {
        let effects = self.sign_in.verified(result);
        if self.sign_in.stage == SignInStage::Done
            && !(cfg!(debug_assertions) && std::env::var_os("PM_NATIVE_REVIEW_ACCOUNT").is_some())
        {
            self.powermove = Some(self.sign_in.email.clone());
        }
        effects.into_iter().map(Effect::from).collect()
    }
    fn standing(&self) -> Standing<'_> {
        Standing {
            accounts: &self.accounts,
            models: &self.models,
            powermove: self.powermove.as_deref(),
            aero: &self.choices.aero,
        }
    }
    /// A sign-in changed: a request that waited for one goes now.
    fn connected(&mut self) -> Vec<Effect> {
        if !self.ask.waiting || self.ask.agent(&self.standing()).is_none() {
            return vec![];
        }
        self.send_request()
    }
    /// Send in the prompt box, on either of its pages.
    fn send_request(&mut self) -> Vec<Effect> {
        if self.ask.text.trim().is_empty() {
            return vec![];
        }
        let Some(agent) = self.ask.agent(&self.standing()) else {
            self.ask.waiting = true;
            self.ask.menu += 1;
            return vec![];
        };
        let Some(onboarding) = self.onboarding.as_mut() else {
            return vec![];
        };
        // From "It's Yours Now": the same thread, then back where setup was.
        let follow = self.ask.viewing;
        if follow && onboarding.step != Onboard::Building {
            self.resume = Some(onboarding.step);
        }
        onboarding.ask();
        let runs = self.ask.runs(agent, &self.standing());
        vec![Effect::Interface(self.ask.send(agent, runs, follow))]
    }
    /// The prompt box, its menus, and what it asked for; `None` for the
    /// steps' own actions.
    fn request_action(&mut self, id: &str) -> Option<Vec<Effect>> {
        let step = self.onboarding.as_ref()?.step;
        let boxed = self.ask.viewing || matches!(step, Onboard::Animation | Onboard::Welcome);
        if boxed {
            if let Some(text) = id.strip_prefix("field:request:") {
                self.ask.text = text.into();
                self.ask.waiting = false;
                return Some(vec![]);
            }
            if let Some(idea) = id.strip_prefix("idea:") {
                self.ask.write(idea);
                return Some(vec![]);
            }
            if let Some(effort) = id.strip_prefix("effort:") {
                self.ask.effort = effort.into();
                return Some(vec![]);
            }
            if let Some(access) = id.strip_prefix("access:") {
                self.ask.access = access.into();
                return Some(vec![]);
            }
            if let Some(picked) = id.strip_prefix("model:") {
                let (provider, model) = picked.split_once(':').unwrap_or((picked, ""));
                self.ask.provider = Some(provider.into());
                if !model.is_empty() {
                    self.ask.models.insert(provider.into(), model.into());
                }
                return Some(vec![]);
            }
            if let Some(provider) = id.strip_prefix("connect:") {
                return Some(self.connect_agent(provider));
            }
            if id == "code:claude" {
                return Some(vec![Effect::EnterCode]);
            }
            if id == "send" {
                return Some(self.send_request());
            }
        }
        match id {
            // The window's top, on a later step: the editor is ready.
            "view" if self.ask.build == Build::Ready => {
                self.ask.viewing = true;
                Some(vec![])
            }
            "undo" if self.ask.viewing => {
                self.ask.edit();
                self.leave_request();
                Some(vec![Effect::UndoInterface])
            }
            "edit" if step == Onboard::Building => {
                let stop = matches!(self.ask.build, Build::Working | Build::Later);
                self.ask.edit();
                self.leave_request();
                Some(if stop { vec![Effect::StopInterface(self.ask.sent)] } else { vec![] })
            }
            "continue" if self.ask.viewing => {
                self.ask.viewing = false;
                self.after_request();
                Some(vec![])
            }
            "continue" if step == Onboard::Building => {
                self.after_request();
                Some(vec![])
            }
            "keep" if boxed => {
                // Nor does a sign-in still out in the browser send it later.
                self.ask.waiting = false;
                self.ask.google = false;
                self.onboarding.as_mut()?.asked = false;
                self.advance_from_prompt();
                Some(vec![])
            }
            // Nothing else passes "It's Yours Now", which covers its step.
            _ if self.ask.viewing => Some(vec![]),
            _ => None,
        }
    }
    /// Back to the prompt box, nothing asked for.
    fn leave_request(&mut self) {
        self.resume = None;
        if let Some(onboarding) = self.onboarding.as_mut() {
            onboarding.asked = false;
            onboarding.step = Onboard::Welcome;
        }
    }
    /// On from the request: where setup stood, else the step after it.
    fn after_request(&mut self) {
        let Some(onboarding) = self.onboarding.as_mut() else {
            return;
        };
        if onboarding.step != Onboard::Building {
            return;
        }
        match self.resume.take() {
            Some(step) => onboarding.step = step,
            None => self.advance_from_prompt(),
        }
    }
    fn advance_from_prompt(&mut self) {
        // Signed in to Powermove from the box's menu: the account step has
        // nothing left to ask.
        let signed_in = self.powermove.is_some();
        if let Some(onboarding) = self.onboarding.as_mut() {
            onboarding.skip_account = signed_in;
            let _ = onboarding.advance();
        }
    }
    /// A row of the agents' menu that is not connected yet.
    fn connect_agent(&mut self, provider: &str) -> Vec<Effect> {
        self.ask.trouble = None;
        match provider {
            "claude" => vec![self.connect_or_reopen(pm_agents::Provider::Claude)],
            "chatgpt" => vec![self.connect_or_reopen(pm_agents::Provider::Chatgpt)],
            // Powermove's own runs on the account, on a plan.
            _ if self.powermove.is_none() => {
                self.ask.google = true;
                vec![Effect::Google]
            }
            _ => self.buy(),
        }
    }
    /// Checkout for the plan offered, in the browser: it comes back here, on
    /// that plan (`Message::AeroPlan`).
    fn buy(&mut self) -> Vec<Effect> {
        match &self.choices.aero {
            AeroPlan::Offer { id, .. } => {
                self.ask.buying = true;
                vec![Effect::Subscribe(id.clone())]
            }
            AeroPlan::On(_) => vec![],
            AeroPlan::Unknown => {
                self.error = Some("Couldn’t read your account’s plan. Try again in a moment.".into());
                self.ask.trouble = self.error.clone();
                vec![]
            }
        }
    }
    /// Google's return link, as a checked code arrives: "You’re in", then
    /// the agent step; or the email again with the sheet's sentence.
    fn google_returned(&mut self, result: Result<String, String>) -> Vec<Effect> {
        // From the prompt box's Powermove row: signed in where they are.
        if std::mem::take(&mut self.ask.google) {
            match result {
                Ok(email) => self.powermove = Some(email),
                Err(message) => self.ask.trouble = Some(message),
            }
            return self.connected();
        }
        // Back from the browser meanwhile: not wanted.
        if self.sign_in.stage != SignInStage::Browser {
            return vec![];
        }
        match result {
            Ok(email) => {
                self.sign_in.stage = SignInStage::Code;
                self.sign_in.busy = true;
                self.verified(Ok(email))
            }
            Err(message) => {
                self.sign_in.stage = SignInStage::Email;
                self.sign_in.error = Some((message, None));
                vec![]
            }
        }
    }
    fn onboarding_action(&mut self, id: &str) -> Vec<Effect> {
        if let Some(effects) = self.request_action(id) {
            return effects;
        }
        if self.onboarding.as_ref().map(|o| o.step) == Some(Onboard::Account)
            && let Some(effects) = self.sign_in_action(id)
        {
            return effects;
        }
        let Some(onboarding) = self.onboarding.as_mut() else {
            return vec![];
        };
        if onboarding.step == Onboard::Transcription {
            // Cloud | Local, and the local model.
            if let Some(source @ ("cloud" | "local")) = id.strip_prefix("segment:") {
                self.choices.speech_source = Some(source.into());
                return vec![];
            }
            if let Some(model) = id.strip_prefix("choose:") {
                self.choices.speech = model.into();
                return vec![];
            }
            // Cloud runs on Aerolite: Checkout; signed out, the account
            // first (it leads back here, Cloud still chosen).
            if id == "offer:get" {
                if self.powermove.is_some() {
                    return self.buy();
                }
                onboarding.skip_account = false;
                let _ = onboarding.back();
                return vec![];
            }
        }
        match id {
            "not_now" if onboarding.step == Onboard::Account => {
                let _ = onboarding.advance();
            }
            "not_now" if onboarding.step == Onboard::Transcription => {
                self.choices.speech_later = true;
                let _ = onboarding.advance();
            }
            // Open Powermove finishes onboarding.
            "continue" if onboarding.step == Onboard::Workspace => {
                return self.finish_onboarding();
            }
            "continue" if speech_waits(onboarding.step, &self.choices) => {}
            "continue" => {
                if onboarding.step == Onboard::Transcription {
                    self.choices.speech_later = false;
                }
                let _ = onboarding.advance();
            }
            "back" => {
                let _ = onboarding.back();
            }
            "import" | "fresh" => return self.finish_onboarding(),
            "quit" => return vec![Effect::Quit],
            _ => {}
        }
        vec![]
    }
    fn finish_onboarding(&mut self) -> Vec<Effect> {
        let agent = self.ask.agent(&self.standing()).unwrap_or("aero");
        let mut raw = serde_json::json!({
            "timelineMode": self.choices.timeline,
            "workspaceImport": serde_json::Value::Null,
            "agent": {
                "provider": agent,
                "model": match agent {
                    "claude" => "claude-opus",
                    "aero" => "auto",
                    _ => "gpt-5",
                },
            },
        });
        if !self.choices.speech_later {
            if self.choices.speech_segment() == "local" && !self.choices.speech.is_empty() {
                raw["speechModels"] = serde_json::json!([self.choices.speech]);
            }
            // Only a pick is kept: untouched, it follows the plan.
            if let Some(source) = &self.choices.speech_source {
                raw["speechSource"] = source.clone().into();
            }
        }
        let Some(onboarding) = self.onboarding.as_mut() else {
            return vec![];
        };
        match Chosen::parse(raw.clone()).and_then(|choice| onboarding.begin(choice)) {
            Ok(_) => {
                self.chosen = Some(raw);
                self.enter()
            }
            Err(_) => {
                self.error = Some("Couldn’t open Powermove. Try again.".into());
                vec![]
            }
        }
    }
    pub fn action(&mut self, id: &str) -> Vec<Effect> {
        // A reviewed frame only quits: its buttons never copy, ask macOS or
        // touch the Keychain.
        if self.review {
            return if id == "quit" { vec![Effect::Quit] } else { vec![] };
        }
        self.error = None;
        match (&self.entry, id) {
            (Entry::Waiting, _) => {}
            (Entry::Entering | Entry::Failed { .. } | Entry::AgentWorking, "quit") => {
                return vec![Effect::Quit];
            }
            (Entry::Failed { .. } | Entry::AgentWorking, "try_again") => return self.enter(),
            (Entry::Entering, "stop_agent") if self.agent_busy && self.stop.is_none() => {
                self.stop = Some(StopAgent::Asked);
                return vec![];
            }
            (Entry::AgentWorking, "stop_agent") => {
                self.stop = Some(StopAgent::Asked);
                return vec![];
            }
            (Entry::Entering, "keep_waiting") if self.stop == Some(StopAgent::Asked) => {
                self.stop = None;
                return vec![];
            }
            // That wait is over: this starts another.
            (Entry::AgentWorking, "keep_waiting") => return self.enter(),
            (Entry::Entering, "stop_and_open") if self.stop == Some(StopAgent::Asked) => {
                self.stop = Some(StopAgent::Chosen);
                return vec![Effect::StopAgent];
            }
            (Entry::AgentWorking, "stop_and_open") if self.stop == Some(StopAgent::Asked) => {
                let mut effects = self.wait_for_stop();
                effects.push(Effect::StopAgent);
                return effects;
            }
            // Already on its way: a second click or a held Return does nothing.
            _ => return vec![],
        }
        if self.onboarding.is_some() {
            let effects = self.onboarding_action(id);
            let step = self.onboarding.as_ref().map(|o| o.step);
            if step != self.step_since.map(|(s, _)| s) {
                self.step_since = step.map(|s| (s, std::time::Instant::now()));
            }
            return effects;
        }
        if self.recent.is_some() {
            return self.recent_action(id);
        }
        if self.extensions.is_some() {
            return self.extensions_action(id);
        }
        match id {
            "quit" => vec![Effect::Quit],
            "pause" => {
                self.model.pause_at_boundary();
                if self.model.gate == Gate::Pausing {
                    vec![Effect::Pause]
                } else {
                    vec![]
                }
            }
            // Only once the worker has stopped: a second one would lose the lock.
            "resume" if self.model.gate == Gate::Paused => {
                self.model.resume();
                vec![Effect::Run(Run::Ordinary)]
            }
            "check_again" | "try_again" => {
                self.model.gate = Gate::Resuming;
                vec![Effect::Run(Run::Ordinary)]
            }
            "resume_with_secret_consent" => {
                self.model.keychain_error = None;
                self.details = None;
                self.model.gate = Gate::WaitingForMacos;
                self.consent_run = true;
                vec![Effect::Run(Run::WithConsent)]
            }
            "skip_secret_consent" => {
                self.model.gate = Gate::Resuming;
                vec![Effect::Run(Run::SkipConsent)]
            }
            "allow_folders" | "skip_folders" if self.model.gate == Gate::FolderAccess => {
                self.model.gate = Gate::Resuming;
                vec![Effect::Run(Run::Folders(if id == "allow_folders" {
                    FolderChoice::Allow
                } else {
                    FolderChoice::Skip
                }))]
            }
            "skip_folder" if self.model.waiting_folder.is_some() => vec![Effect::SkipFolder],
            "show_report" => vec![Effect::ShowReport],
            "open_native" => self.after_migration(),
            _ => vec![],
        }
    }
    /// The editor's own picture is in sight, and it has what was asked for.
    fn shows_live(&self) -> bool {
        self.ask.build == Build::Ready
            && (self.ask.viewing
                || self.onboarding.as_ref().is_some_and(|o| o.step == Onboard::Workspace))
    }
    fn migration_frame(&self) -> Frame {
        let view = match (&self.low_disk, self.model.gate) {
            (Some((needed, available)), Gate::LowDisk) => {
                self.model.low_disk_view(needed, available)
            }
            _ => self.model.view(),
        };
        let paused = self.model.gate == Gate::Paused;
        let steps = self
            .model
            .rows()
            .into_iter()
            .map(|row| StepRow {
                title: row.title,
                value: row.value,
                progress: row.active.map(|fraction| match fraction {
                    Some(fraction) => Progress::Determinate(fraction),
                    // A paused step with no total doesn't slide.
                    None if paused => Progress::Determinate(0.),
                    None => Progress::Indeterminate,
                }),
            })
            .collect();
        let unread = self.report_unread.then(|| Row {
            symbol: "exclamationmark.triangle.fill",
            severity: Severity::Warning,
            text: "The Migration Report couldn’t be read, so this list may be incomplete.".into(),
            detail: None,
        });
        let rows = self.model.summary.as_ref().map_or(vec![], |summary| {
            summary
                .rows()
                .into_iter()
                .map(|(id, text)| {
                    let (symbol, severity) = match id {
                        // An empty list entry lost nothing: a note, not a warning.
                        "history_refusals" => ("exclamationmark.triangle.fill", Severity::Warning),
                        "blocked_owners" => ("xmark.octagon.fill", Severity::Danger),
                        _ => ("info.circle", Severity::Note),
                    };
                    Row {
                        symbol,
                        severity,
                        text,
                        detail: None,
                    }
                })
                .chain(unread)
                .collect()
        });
        Frame {
            surface: view.surface.into(),
            title: view.title,
            line: view.line,
            spinner: matches!(
                self.model.gate,
                Gate::WaitingLocal | Gate::WaitingForMacos | Gate::Resuming
            ) || self.model.waiting_folder.is_some(),
            status: view.status.filter(|s| !s.is_empty()),
            steps,
            rows,
            details: self
                .details
                .clone()
                .filter(|_| self.model.details_available()),
            buttons: view
                .buttons
                .iter()
                .map(|b| Button {
                    id: b.id.into(),
                    label: b.label.into(),
                    enabled: b.enabled,
                    leading: b.id == "quit",
                    wide: false,
                })
                .collect(),
            default: view.default.map(str::to_owned),
            // On the stage, the library it fills: Home's recent projects.
            preview: Some("home".into()),
            ..Frame::default()
        }
    }
    fn onboarding_frame(&self, onboarding: &Onboarding) -> Frame {
        let mut frame = step_frame(
            onboarding.step,
            &self.choices,
            &self.ask,
            &self.standing(),
            self.error.clone(),
        );
        if onboarding.step == Onboard::Account && !self.ask.viewing {
            sign_in_frame(&self.sign_in, self.powermove.as_deref(), &mut frame);
        }
        frame
    }
}
/// The account step as its sign-in stands: the email, the code sent to it,
/// or the check; or who is signed in already.
fn sign_in_frame(s: &SignInFlow, powermove: Option<&str>, frame: &mut Frame) {
    {
        let signed_in = powermove.filter(|_| !s.switching);
        if s.stage == SignInStage::Email
            && let Some(identity) = signed_in
        {
            frame.title = "Your Powermove Account".into();
            frame.line = format!("Signed in as {identity}.");
            frame.buttons = vec![
                Button::new("continue", "Continue"),
                Button::new("use_other", "Use a Different Account"),
            ];
            frame.default = Some("continue".into());
            return;
        }
        // The onboarding's own words; the sheet's are its own.
        let (title, line) = match s.stage {
            SignInStage::Email => ("Create Your Account".to_owned(), frame.line.clone()),
            SignInStage::Code => (
                "Check Your Email".to_owned(),
                format!("We sent a 6-digit code to {}.", s.email.trim()),
            ),
            // The sign-in sheet's words.
            SignInStage::Browser => (
                "Continue in Your Browser".to_owned(),
                "Finish with Google, then come back here.".to_owned(),
            ),
            SignInStage::Done | SignInStage::Handle => (
                "You’re In".to_owned(),
                format!("Signed in as {}.", s.email),
            ),
        };
        let ready = s.ready();
        frame.title = title;
        frame.line = line;
        frame.fine = (s.stage == SignInStage::Email).then(|| crate::sign_in::NEWS.into());
        frame.error = s.error.as_ref().map(|(message, _)| message.clone());
        frame.busy = s.busy;
        let browser = s.stage == SignInStage::Browser;
        frame.buttons = vec![
            Button {
                // Clickable while it spins: a second press does nothing.
                // Waiting on the browser, it stays where it is, unpressable.
                enabled: (ready || s.busy) && !browser,
                ..Button::new("continue", "Continue")
            },
            Button::new("not_now", "Not Now"),
        ];
        // The other way in, under the email.
        if s.stage == SignInStage::Email {
            frame.buttons.push(Button {
                enabled: !s.busy,
                ..Button::new("google", "Continue with Google")
            });
        }
        frame.default = Some("continue".into());
        frame.sign_in = Some(s.frame());
    }
}
impl Flow {
    pub fn frame(&self) -> Frame {
        match (&self.entry, &self.onboarding) {
            (Entry::Failed { details }, _) => library_failed_frame(details),
            (Entry::Entering | Entry::AgentWorking, _) if self.stop == Some(StopAgent::Asked) => Frame {
                surface: "N001".into(),
                title: "Stop the agent’s task?".into(),
                line: "Changes from its unfinished task are undone, and an unfinished export is discarded.".into(),
                preview: Some("home".into()),
                buttons: vec![
                    Button::new("stop_and_open", "Stop and Open").leading(),
                    Button::new("keep_waiting", "Keep Waiting"),
                ],
                default: Some("keep_waiting".into()),
                ..Frame::default()
            },
            (Entry::Entering, _) if self.stop == Some(StopAgent::Chosen) => Frame {
                surface: "N003".into(),
                title: "Opening Powermove".into(),
                line: "Powermove opens when the agent’s task has stopped.".into(),
                status: Some("Stopping the agent’s task…".into()),
                spinner: true,
                preview: Some("home".into()),
                buttons: vec![Button::new("quit", "Quit Powermove").leading()],
                ..Frame::default()
            },
            (Entry::AgentWorking, _) => Frame {
                surface: "N001".into(),
                title: "An agent is still working".into(),
                line: "Powermove can’t open your library until the agent’s task finishes. Try again when it’s done.".into(),
                preview: Some("home".into()),
                buttons: vec![
                    Button::new("quit", "Quit Powermove").leading(),
                    Button::new("stop_agent", "Stop Agent and Open…").wide(),
                    Button::new("try_again", "Try Again"),
                ],
                default: Some("try_again".into()),
                ..Frame::default()
            },
            (Entry::Waiting, None) if self.recent.is_some() => {
                recent_frame(self.recent.as_ref().unwrap())
            }
            (Entry::Entering, _) if self.agent_busy => Frame {
                surface: "N003".into(),
                title: "Opening Powermove".into(),
                line: "An agent is still working in your library. Powermove opens when its current task finishes.".into(),
                status: Some("Waiting for the agent…".into()),
                spinner: true,
                preview: Some("home".into()),
                buttons: vec![
                    Button::new("quit", "Quit Powermove").leading(),
                    Button::new("stop_agent", "Stop Agent and Open…").wide(),
                ],
                ..Frame::default()
            },
            (Entry::Entering, None) => Frame {
                surface: "N003".into(),
                title: pm_first_launch::surfaces::migration::LIBRARY_READY.into(),
                status: Some("Opening Powermove…".into()),
                spinner: true,
                preview: Some("home".into()),
                ..Frame::default()
            },
            (_, Some(onboarding)) => self.onboarding_frame(onboarding),
            (_, None) => match &self.extensions {
                Some(extensions) => crate::extension_transfer::frame(extensions),
                None => self.migration_frame(),
            },
        }
    }
}

/// Cloud on the speech step runs on Aerolite: nothing on until there is a plan.
fn speech_waits(step: Onboard, choices: &Choices) -> bool {
    step == Onboard::Transcription
        && choices.speech_segment() == "cloud"
        && !matches!(choices.aero, AeroPlan::On(_))
}

/// An onboarding step's frame, with the person's choices so far. Every step is
/// one surface: the pages move over one window (`welcome_view::scene`).
pub(crate) fn step_frame(
    step: Onboard,
    choices: &Choices,
    ask: &Ask,
    standing: &Standing,
    error: Option<String>,
) -> Frame {
    let scene = |page: Page| Scene {
        page,
        build: ask.build,
        sent: ask.sent,
        request: ask.request.clone(),
        live: ask.live.clone(),
        ..Scene::default()
    };
    let base = Frame {
        surface: "S107".into(),
        error,
        ..Frame::default()
    };
    let primary = |label: &str| vec![Button::new("continue", label)];
    if ask.viewing {
        return Frame {
            title: "It’s Yours Now".into(),
            line: "Keep going, or change it later from Agent.".into(),
            buttons: vec![Button::new("undo", "Undo"), Button::new("continue", "Continue")],
            scene: Some(Scene {
                composer: Some(ask.composer(standing, true)),
                ..scene(Page::Yours)
            }),
            ..base
        };
    }
    match step {
        Onboard::Animation | Onboard::Welcome => Frame {
            // The film before the first page.
            animate: step == Onboard::Animation,
            title: "Make the interface you want".into(),
            buttons: vec![Button::new("keep", "Keep It As It Is")],
            scene: Some(Scene {
                intro: step == Onboard::Animation,
                composer: Some(ask.composer(standing, false)),
                ..scene(Page::Ask)
            }),
            ..base
        },
        Onboard::Building => {
            let (title, line) = match ask.build {
                Build::Failed => (
                    "Couldn’t Start Building",
                    "Your request is saved in Agent. Keep setting up, or edit it and try again.",
                ),
                Build::Later => (
                    "Building Starts After Setup",
                    "Your library isn’t ready yet. Your request starts when you finish.",
                ),
                _ => (
                    "Building Your Editor",
                    "This can take a few minutes. Finish setting up while it works.",
                ),
            };
            Frame {
                title: title.into(),
                line: line.into(),
                buttons: [primary("Continue"), vec![Button::new("edit", "Edit Request")]].concat(),
                default: Some("continue".into()),
                scene: Some(scene(Page::Building)),
                ..base
            }
        }
        // An email, then the code sent to it, in the window
        // (`sign_in_frame`); or carry on without one (no network, or later
        // from Settings).
        Onboard::Account => {
            let mut frame = Frame {
                back: Some("Back".into()),
                line: "Use your extensions on every Mac, and publish your own."
                    .into(),
                scene: Some(scene(Page::Account)),
                ..base
            };
            sign_in_frame(&SignInFlow::default(), standing.powermove, &mut frame);
            frame
        }
        Onboard::Transcription => {
            let cloud = choices.speech_segment() == "cloud";
            let plan = match &choices.aero {
                AeroPlan::On(plan) => Some(plan),
                _ => None,
            };
            // Every model in the catalogue, the recommended one first, each
            // line as Settings › Speech words it. A model Handy or Hex
            // already has is cloned from there when Powermove opens.
            let mut catalog = pm_transcribe::store::catalog();
            catalog.sort_by_key(|m| !m.recommended);
            let found = |id: &str| choices.found.get().and_then(|f| f.get(id)).copied();
            let models = catalog.into_iter().map(|model| {
                let mut facts = pm_builtins::speech::facts(&serde_json::json!({
                    "size": model.size(),
                    "languages": model.languages,
                    "languageCodes": model.language_codes,
                    "wordTimestamps": model.word_timestamps,
                    "timing": model.timing,
                }));
                if let Some(app) = found(&model.id) {
                    facts = format!("{facts} · Already in {app}");
                }
                Choice {
                    id: model.id.clone(),
                    label: model.name.clone(),
                    detail: Some(facts),
                    badge: model.recommended.then(|| "Recommended".into()),
                    ..Choice::default()
                }
            });
            let aligner =
                pm_transcribe::store::format_bytes(pm_transcribe::store::aligner().size());
            let note = match found(&choices.speech) {
                Some(_) => format!("Ready after setup. The Word Timing Aligner ({aligner}) downloads then."),
                None => format!("Downloads after setup, with the Word Timing Aligner ({aligner})."),
            };
            let source = |id: &str, label: &str, detail: &str, mark: &str| Choice {
                id: id.into(),
                label: label.into(),
                detail: Some(detail.into()),
                mark: Some(mark.into()),
                ..Choice::default()
            };
            Frame {
                back: Some("Back".into()),
                title: "Speech to Text".into(),
                line: "Transcribe speech for captions and editing.".into(),
                segments: Some(pm_shell::welcome::Segments {
                    label: "Transcribe with".into(),
                    options: vec![("cloud".into(), "Cloud".into()), ("local".into(), "Local".into())],
                    chosen: choices.speech_segment().into(),
                }),
                choices: models.collect(),
                chosen: Some(choices.speech.clone()),
                note: (!cloud).then_some(note),
                offer: cloud.then(|| aerolite(&choices.aero)),
                status: match (cloud, plan) {
                    (true, Some(_)) => Some("Subscribed. Cloud speech to text is ready.".into()),
                    (true, None) if ask.buying => Some(IN_BROWSER.into()),
                    _ => None,
                },
                busy: cloud && plan.is_none() && ask.buying,
                // Optional: Not Now sets nothing up.
                buttons: vec![
                    if cloud && plan.is_none() {
                        Button::new("offer:get", "Subscribe to Aerolite")
                    } else {
                        Button::new("continue", "Continue")
                    },
                    Button::new("not_now", "Not Now"),
                ],
                default: Some(if cloud && plan.is_none() { "offer:get" } else { "continue" }.into()),
                scene: Some(Scene {
                    sources: vec![
                        source("cloud", "Cloud", pm_builtins::speech::CLOUD_LINE, "cloud.fill"),
                        source("local", "Local", "On this Mac. Your audio is never uploaded.", "laptopcomputer"),
                    ],
                    ..scene(Page::Speech)
                }),
                ..base
            }
        }
        Onboard::Workspace | Onboard::Starting | Onboard::Complete => {
            let opening = step != Onboard::Workspace;
            Frame {
                back: (!opening).then(|| "Back".into()),
                title: format!("Welcome to {}", pm_environment::NAME),
                line: match ask.build {
                    Build::Working => "Your new editor is still being built. It’ll switch over when it’s ready.",
                    Build::Later => "Your new editor starts building when Powermove opens.",
                    _ => "",
                }
                .into(),
                busy: opening,
                buttons: primary("Open Powermove"),
                default: Some("continue".into()),
                scene: Some(scene(Page::Done)),
                ..base
            }
        }
    }
}
/// The plan Cloud speech to text runs on, as the backend offers it (its
/// published price until the account's billing is read).
fn aerolite(plan: &AeroPlan) -> pm_shell::welcome::Offer {
    let (price, credits) = match plan {
        AeroPlan::Offer { price, credits, .. } => (price.as_str(), credits.as_str()),
        _ => ("$9.99", "1,000"),
    };
    pm_shell::welcome::Offer {
        name: "Powermove Aerolite".into(),
        price: price.into(),
        period: "per month".into(),
        note: format!(
            "{credits} AI credits a month, used for Cloud speech to text and Powermove’s own agent."
        ),
        features: vec![],
        action: "Subscribe to Aerolite".into(),
    }
}

/// Checkout out in the browser.
const IN_BROWSER: &str = "Finish in your browser";
/// A sign-in out in the browser: its row opens the page again.
pub(crate) const REOPEN: &str = "Finish in browser · Click to reopen";
/// What an agent's row says in place of its Connect button, as Settings ›
/// Providers says it: `None` while it is not connected.
fn account_line(status: &pm_agents::account::Status) -> Option<String> {
    use pm_agents::account::State;
    match status.state {
        State::Connected => Some(match status.email.as_ref().or(status.plan.as_ref()) {
            Some(who) => format!("Connected · {who}"),
            None => "Connected".into(),
        }),
        // Work under way, in a word: the row already names the agent, and
        // the word sits in a pill of one width beside it (a ring fills with
        // the download's percentage), so nothing beside it moves.
        State::Connecting if status.download.is_some() => {
            use pm_agents::account::Download;
            match status.download? {
                Download::Receiving { .. } => Some(match status.download?.fraction() {
                    Some(f) => format!("{}%", (f * 100.).floor() as u64),
                    None => "Fetching…".into(),
                }),
                Download::Verifying => Some("Verifying…".into()),
                Download::Installing => Some("Installing…".into()),
                Download::Failed(_) => status.detail.clone(),
            }
        }
        State::Connecting if status.code.is_some() || status.sign_in_url.is_some() => {
            Some(REOPEN.into())
        }
        State::Connecting => Some("Signing in…".into()),
        State::Checking => Some("Checking…".into()),
        State::Disconnected | State::Unavailable => None,
    }
}

/// Account lines for only the providers whose sign-in the prompt box started.
fn account_updates(
    accounts: &pm_agents::account::Accounts,
    requested: &[pm_agents::Provider],
) -> Vec<(pm_agents::Provider, Option<String>)> {
    requested
        .iter()
        .copied()
        .map(|provider| (provider, account_line(&accounts.status(provider))))
        .collect()
}

/// The first page: Powermove's editor, then the prompt box.
pub(crate) fn welcome_frame() -> Frame {
    step_frame(
        Onboard::Animation,
        &Choices::default(),
        &Ask::default(),
        &Standing {
            accounts: &Default::default(),
            models: &Default::default(),
            powermove: None,
            aero: &AeroPlan::Unknown,
        },
        None,
    )
}

fn library_failed_frame(details: &str) -> Frame {
    Frame {
        surface: "N001".into(),
        title: "Your library couldn’t open".into(),
        line: "Nothing was changed. If Powermove is open in another window or on another account, quit it, then try again.".into(),
        details: Some(details.to_owned()),
        preview: Some("home".into()),
        buttons: vec![
            Button::new("quit", "Quit Powermove").leading(),
            Button::new("try_again", "Try Again"),
        ],
        default: Some("try_again".into()),
        ..Frame::default()
    }
}
/// The bring-in the person asked for, in the first launch's language.
fn recent_frame(recent: &Recent) -> Frame {
    let quit = Button::new("quit", "Quit Powermove").leading();
    match recent {
        Recent::Running { step, progress } => {
            let doing = match step {
                None | Some(Step::Checkpoint) => "Reading the original app",
                Some(Step::Library) => "Bringing in projects",
                Some(Step::Media | Step::Inventory) => "Bringing in media",
                Some(Step::Extensions) => "Bringing in extensions",
                Some(_) => "Bringing in settings",
            };
            Frame {
                surface: "N001".into(),
                title: "Bringing in recent work".into(),
                line: "Your original app stays unchanged.".into(),
                status: Some(match progress {
                    Some((done, total)) => format!("{doing}… {done} of {total}"),
                    None => format!("{doing}…"),
                }),
                spinner: true,
                buttons: vec![quit],
                preview: Some("home".into()),
                ..Frame::default()
            }
        }
        Recent::Waiting => Frame {
            surface: "N001".into(),
            title: "Quit the original app".into(),
            line: "Powermove brings in your recent work once the original app is closed. The original app stays unchanged.".into(),
            status: Some("Waiting for the original app to quit…".into()),
            spinner: true,
            buttons: vec![quit, Button::new("open_native", "Open Without It")],
            preview: Some("home".into()),
                ..Frame::default()
        },
        Recent::Failed {
            reason,
            low_disk,
            details,
        } => Frame {
            surface: "N001".into(),
            title: "Recent work couldn’t come in".into(),
            line: match low_disk {
                Some((needed, available)) => format!(
                    "It needs {needed} free on this Mac, and there’s {available}. Nothing in the original app changed. You can try again from Settings › Storage."
                ),
                None => format!(
                    "{reason} Nothing in the original app changed. You can try again from Settings › Storage."
                ),
            },
            details: Some(details.clone()),
            buttons: vec![quit, Button::new("open_native", "Open Powermove")],
            default: Some("open_native".into()),
            preview: Some("home".into()),
                ..Frame::default()
        },
    }
}
/// The requested bring-in, before the library opens, on its own thread.
fn spawn_bring_in(config: Config, tx: async_channel::Sender<Message>) {
    std::thread::spawn(move || {
        let events = tx.clone();
        let result = later::bring_in(&config, |event| {
            let _ = events.send_blocking(Message::Event(event));
            Ok(())
        });
        let end = match result {
            Ok(Outcome::WaitingForElectron) => RecentEnd::WaitingForElectron,
            Ok(_) => RecentEnd::Done,
            Err(error) => {
                let failure = later::last_failure(&config.native_profile);
                RecentEnd::Failed {
                    reason: failure.as_ref().map_or_else(
                        || "Something in the original app’s library couldn’t be read.".into(),
                        |f| f.reason.clone(),
                    ),
                    low_disk: failure
                        .and_then(|f| f.low_disk)
                        .map(|l| (l.needed, l.available)),
                    details: format!("{error:#}"),
                }
            }
        };
        crate::diag::line(serde_json::json!({"recent_work": format!("{end:?}")
            .chars()
            .take(300)
            .collect::<String>()}));
        let _ = tx.send_blocking(Message::Recent(end));
    });
}
/// Runs the coordinator on a worker, and reads the report there too: it walks the
/// store and replays journals. Pausing lands on the next durable boundary.
pub fn spawn_run(
    config: Config,
    run: Run,
    pause: Arc<AtomicBool>,
    activity: Arc<Activity>,
    tx: async_channel::Sender<Message>,
) {
    spawn_run_with_keychain(config, run, pause, activity, tx, None);
}
fn spawn_run_with_keychain(
    config: Config,
    run: Run,
    pause: Arc<AtomicBool>,
    activity: Arc<Activity>,
    tx: async_channel::Sender<Message>,
    keychain: Option<MacKeychain>,
) {
    let native = config.native_profile.clone();
    std::thread::spawn(move || {
        // Originals in folders macOS protects are opened only after the person
        // saw the explanation, and never waited on past an unanswered prompt.
        let _folders = source_access::install(FolderChoice::Ask, activity);
        let events = tx.clone();
        let stop = pause.clone();
        let hook = move |event: Event| -> Result<()> {
            let _ = events.send_blocking(Message::Event(event));
            anyhow::ensure!(!stop.load(Ordering::Acquire), PauseRequested);
            Ok(())
        };
        let result = match run {
            Run::Ordinary => pm_first_launch::run(&config, hook),
            Run::SkipConsent => pm_first_launch::skip_secret_consent(&config, hook),
            Run::Folders(choice) => pm_first_launch::run_with_folder_access(&config, choice, hook),
            // Each attempt owns a fresh backend after the person’s click.
            Run::WithConsent => pm_first_launch::resume_with_secret_consent(
                &config,
                &mut keychain.unwrap_or_else(MacKeychain::after_user_consent),
                hook,
            ),
        };
        let finished = match classify(result) {
            Finished::Outcome(outcome @ Outcome::Complete { .. }) => {
                let report = pm_first_launch::report::load(&native).map_err(|e| format!("{e:#}"));
                Finished::Ready(outcome, report)
            }
            finished => finished,
        };
        // `PM_NATIVE_MAIN_TRACE`: how the copy ended, for unattended checks.
        crate::diag::line(serde_json::json!({"migration": format!("{finished:?}")
            .chars()
            .take(300)
            .collect::<String>()}));
        let _ = tx.send_blocking(Message::Finished(finished));
    });
}
#[derive(Debug)]
struct PauseRequested;
impl std::fmt::Display for PauseRequested {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("paused")
    }
}
fn classify(result: Result<Outcome>) -> Finished {
    let error = match result {
        Ok(outcome) => return Finished::Outcome(outcome),
        Err(error) => error,
    };
    if error.to_string() == PauseRequested.to_string() {
        return Finished::Paused;
    }
    if let Some(low) = error.downcast_ref::<LowDisk>() {
        return Finished::LowDisk(*low);
    }
    if error.downcast_ref::<KeychainDenied>().is_some()
        || error
            .downcast_ref::<pm_first_launch::secrets::KeychainError>()
            .is_some()
    {
        // The underlying backend error carries only a status and safe copy.
        eprintln!("PM_KEYCHAIN consent failed: {error:#}");
        return Finished::Denied(
            error
                .downcast_ref::<pm_first_launch::secrets::KeychainError>()
                .map_or(
                    "macOS couldn’t read the sign-in key. Try again, or continue and sign in here.",
                    |e| e.message(),
                )
                .into(),
        );
    }
    let details = format!("{error:#}");
    if error.downcast_ref::<ProfileRefused>().is_some() {
        return Finished::ProfileRefused(details);
    }
    let permission = error
        .chain()
        .filter_map(|e| e.downcast_ref::<std::io::Error>())
        .any(|e| e.kind() == std::io::ErrorKind::PermissionDenied);
    let failure = if permission {
        Failure::Permission
    } else if error.downcast_ref::<serde_json::Error>().is_some() {
        Failure::InvalidData
    } else {
        Failure::Unknown
    };
    Finished::Failed(failure, details)
}
/// The local original app quit, or its lock turned unreadable. Polled off main.
pub fn spawn_watch(profile: PathBuf, tx: async_channel::Sender<Message>) {
    std::thread::spawn(move || {
        while electron_owner(&profile) == ElectronOwner::Local {
            std::thread::sleep(std::time::Duration::from_secs(1));
            if tx.is_closed() {
                return;
            }
        }
        let _ = tx.send_blocking(Message::ElectronClosed);
    });
}
/// Durable onboarding marker. Written last, so a closed window runs it again.
pub fn write_marker(profile: &Path, choices: &serde_json::Value) -> std::io::Result<()> {
    use std::{io::Write, os::unix::fs::OpenOptionsExt};
    let mut record = choices.clone();
    record["version"] = 1.into();
    let marker = pm_first_launch::ONBOARDING_MARKER;
    let target = profile.join(marker);
    let temporary = profile.join(format!("{marker}.{}.tmp", std::process::id()));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temporary)?;
    file.write_all(format!("{record}\n").as_bytes())?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(temporary, target)
}
/// A later launch, before the library attaches: finishes a capture an earlier
/// attempt already took, and never starts one (`later::resume_pending`). The
/// caller logs an error and carries on; the failure is recorded, so no launch
/// tries that capture again on its own.
pub fn later_store(plan: &Plan, events: impl FnMut(Event) -> Result<()>) -> Result<bool> {
    let Some(config) = &plan.config else {
        return Ok(false);
    };
    if plan.launch != Launch::Later || !config.electron_profile.is_dir() {
        return Ok(false);
    }
    Ok(matches!(
        later::resume_pending(config, events)?,
        DeltaPrepared::MediaPending
    ))
}

/// One window, one flow. With nothing to show, a later launch merges and opens.
pub fn gate(
    plan: Plan,
    kernel: pm_kernel::KernelHandle,
    tools: crate::mcp::Tools,
    server: Server,
) -> pm_shell::Gate {
    Box::new(move |finish, cx| {
        let (tx, rx) = async_channel::unbounded();
        let driver = Driver {
            started: Default::default(),
            starting: Default::default(),
            library: Library {
                plan: plan.clone(),
                kernel,
                tools,
                server,
                attached: Default::default(),
                handing_over: Default::default(),
                agent_wait: pm_mcp::transport::HANDOFF_WAIT,
                opening: Default::default(),
            },
            finish,
            pause: Default::default(),
            activity: Default::default(),
            running: Default::default(),
            flow: Rc::new(RefCell::new(Flow::new(plan))),
            window: Rc::default(),
            tx,
            accounts: Rc::default(),
            connecting: Arc::default(),
        };
        driver.begin(rx, cx);
    })
}
pub type Server = Arc<std::sync::Mutex<Option<pm_mcp::transport::LoopbackServer>>>;
/// How long an interface asked for during setup waits for an agent's call.
const SETUP_AGENT_WAIT: std::time::Duration = std::time::Duration::from_secs(5);
#[derive(Clone)]
struct Library {
    plan: Plan,
    kernel: pm_kernel::KernelHandle,
    tools: crate::mcp::Tools,
    server: Server,
    /// A retry after a later step failed must not attach a second time.
    attached: Arc<AtomicBool>,
    /// An agent's helper agreed to let go of the library, after its call.
    handing_over: Arc<AtomicBool>,
    /// How long such a call is waited for.
    agent_wait: std::time::Duration,
    /// One opening at a time: setup may end while the interface asked for is
    /// still opening the library.
    opening: Arc<std::sync::Mutex<()>>,
}
struct Opened {
    /// A pending capture still has media to bring in.
    media: bool,
    /// The person chose Bring My Workspace on the last step.
    bring_workspace: bool,
    /// The merge before the attach stopped.
    later_failed: bool,
}
const LATER_FAILED: &str = "Recent changes from the original app couldn’t be brought in. Powermove will try again next launch.";
#[derive(Clone)]
struct Driver {
    /// The app's first window opened early, for the interface asked for
    /// (`start_interface`): the end of setup opens no other.
    started: Rc<std::cell::Cell<bool>>,
    /// The library is being opened for it.
    starting: Rc<std::cell::Cell<bool>>,
    library: Library,
    finish: pm_shell::Finish,
    pause: Arc<AtomicBool>,
    /// The worker's live bytes and folder prompt, polled while it runs.
    activity: Arc<Activity>,
    running: Rc<std::cell::Cell<bool>>,
    flow: Rc<RefCell<Flow>>,
    window: Rc<RefCell<Option<GateWindow>>>,
    tx: async_channel::Sender<Message>,
    /// The prompt box's sign-ins, made when a person first presses Connect
    /// (nothing reads an account before that).
    accounts: Rc<RefCell<Option<Arc<pm_agents::account::Accounts>>>>,
    /// Providers the person asked to connect in the prompt box. `Accounts::new`
    /// starts every slot in `State::Checking`, so only requested providers are
    /// published back to the step.
    connecting: Arc<std::sync::Mutex<Vec<pm_agents::Provider>>>,
}
/// Where the first run shows: the stage on the launch that onboards (the
/// film, then the steps on its card), else the Welcome window.
#[derive(Clone)]
enum GateWindow {
    Welcome(gpui::WindowHandle<pm_shell::welcome_view::WelcomeView>),
    Stage(crate::first_run_stage::StageWindow),
}
impl GateWindow {
    fn activate(&self, cx: &mut gpui::App) {
        let _ = match self {
            Self::Welcome(h) => h.update(cx, |_, window, _| window.activate()),
            Self::Stage(s) => {
                s.activate(cx);
                Ok(())
            }
        };
    }
}
/// A sound the film's cue sheet reached (`stage::OnSound`).
pub fn play_sound(id: &str, _: &mut gpui::App) {
    if id == "chime" {
        play_chime();
    }
}
impl Driver {
    /// Settings › Providers' sign-in for `provider`, from the prompt box.
    fn connect(&self, provider: pm_agents::Provider) {
        {
            let mut connecting = self.connecting.lock().unwrap();
            if !connecting.contains(&provider) {
                connecting.push(provider);
            }
        }
        let mut slot = self.accounts.borrow_mut();
        let accounts = slot.get_or_insert_with(|| {
            let mut environment = pm_agents::launch::Environment::current(
                self.library.plan.profile.clone(),
                pm_mcp::catalog::names(),
                pm_mcp::catalog::composition_names(),
            );
            environment.runtime_updates = Arc::new(crate::updates::runtime_updates_switch(true));
            let tx = self.tx.clone();
            let connecting = self.connecting.clone();
            let accounts = Arc::new(std::sync::OnceLock::<std::sync::Weak<pm_agents::account::Accounts>>::new());
            let reader = accounts.clone();
            let made = pm_agents::account::Accounts::new(
                environment,
                Arc::new(pm_agents::account::open_in_browser),
                Arc::new(move || {
                    let Some(accounts) = reader.get().and_then(std::sync::Weak::upgrade) else {
                        return;
                    };
                    let active = connecting.lock().unwrap().clone();
                    for (provider, line) in account_updates(&accounts, &active) {
                        // First: a request that waited goes with its model.
                        let _ = tx.try_send(Message::Models(provider, accounts.models(provider)));
                        let _ = tx.try_send(Message::Account(provider, line));
                    }
                }),
            );
            let _ = accounts.set(Arc::downgrade(&made));
            made
        });
        accounts.connect(provider);
    }
    fn open_sign_in(&self, provider: pm_agents::Provider) {
        if let Some(accounts) = self.accounts.borrow().clone()
            && let Err(error) = accounts.open_sign_in(provider)
        {
            eprintln!("The sign-in page could not be opened: {error}");
        }
    }
    /// The code Claude's page showed, over the steps.
    fn enter_code(&self, cx: &mut gpui::App) {
        let Some(accounts) = self.accounts.borrow().clone() else {
            return;
        };
        let gate = self.window.borrow().clone();
        let window = match gate {
            Some(GateWindow::Welcome(h)) => h
                .update(cx, |_, window, _| pm_shell::appkit::ns_window(window))
                .ok()
                .flatten(),
            Some(GateWindow::Stage(stage)) => stage.ns_window(cx),
            None => None,
        };
        if let Some(window) = window {
            crate::provider_keys::open_code(window, accounts, cx);
        }
    }
    fn begin(self, rx: async_channel::Receiver<Message>, cx: &mut gpui::App) {
        let effects = self.flow.borrow_mut().start();
        // The account step shows who is signed in to Powermove: the stored
        // session, read off the main thread, and every change after it.
        if self.library.plan.onboard {
            crate::cloud::init(self.library.plan.profile.clone(), cx);
            let tx = self.tx.clone();
            let _ = tx.try_send(Message::Powermove(crate::cloud::identity(cx)));
            crate::cloud::on_change(cx, move |identity, cx| {
                let _ = tx.try_send(Message::Powermove(identity));
                let billing = crate::cloud::fact(cx)["billing"].clone();
                let _ = tx.try_send(Message::AeroPlan(AeroPlan::from_fact(&billing)));
            });
        }
        self.show(cx);
        cx.spawn({
            let driver = self.clone();
            async move |cx| {
                while let Ok(message) = rx.recv().await {
                    cx.update(|cx| {
                        if let Message::Finished(_) = &message {
                            driver.running.set(false);
                        }
                        if let Message::Finished(Finished::Failed(_, details)) = &message {
                            crate::error_log::shared(cx)
                                .borrow_mut()
                                .push("Library", details);
                        }
                        driver.step(|flow| flow.message(message), cx);
                    });
                }
            }
        })
        .detach();
        self.apply(effects, cx);
    }
    fn step(&self, change: impl FnOnce(&mut Flow) -> Vec<Effect>, cx: &mut gpui::App) {
        let effects = change(&mut self.flow.borrow_mut());
        self.show(cx);
        self.apply(effects, cx);
    }
    /// Puts the flow's frame on screen. The first frame that needs a window opens it.
    fn show(&self, cx: &mut gpui::App) {
        let (frame, visible) = {
            let flow = self.flow.borrow();
            (flow.frame(), flow.visible())
        };
        // The intro's chime plays to its end (7 s) whichever step the
        // person moves on to: it is never cut off mid-phrase.
        let handle = self.window.borrow().clone();
        let animating = frame.animate;
        let began = match handle {
            Some(GateWindow::Stage(stage)) => {
                stage.set_frame(frame, cx);
                false
            }
            Some(GateWindow::Welcome(handle)) => handle
                .update(cx, |view, _, cx| {
                    let began = animating && !view.frame.animate;
                    view.set_frame(frame, cx);
                    began
                })
                .unwrap_or(false),
            None if visible => {
                // Waiting for an agent is no part of a first run.
                if !self.flow.borrow().agent_busy {
                    crate::telemetry::welcome_shown();
                }
                let on_action: pm_shell::welcome_view::OnAction = Rc::new({
                    let driver = self.clone();
                    move |id, cx| driver.step(|flow| flow.action(id), cx)
                });
                // The launch that onboards plays on the stage; its cue
                // sheet plays the chime. A launch that copies the original
                // app's library opens on the intro too, its wave drawing the
                // window the copy runs in; the steps follow the copy.
                let (staged, intro) = {
                    let flow = self.flow.borrow();
                    (
                        flow.plan.onboard,
                        frame.animate || flow.plan.launch == Launch::Migrate,
                    )
                };
                let staged = staged
                    && crate::first_run_stage::open(
                        frame.clone(),
                        on_action.clone(),
                        intro,
                        true,
                        Rc::new(play_sound),
                        cx,
                    )
                    .map(|stage| *self.window.borrow_mut() = Some(GateWindow::Stage(stage)))
                    .inspect_err(|e| eprintln!("The first-run stage could not open: {e:#}"))
                    .is_ok();
                let opened = if staged {
                    Err(anyhow::anyhow!("staged"))
                } else {
                    let busy = self.flow.borrow().agent_busy;
                    let (tokens, action) = (pm_shell::tokens(), on_action.clone());
                    if busy {
                        pm_shell::welcome_view::open_welcome_window(
                            tokens, frame, action, "Opening Powermove", true, cx,
                        )
                    } else {
                        pm_shell::welcome_view::open_welcome(tokens, frame, action, cx)
                    }
                };
                match opened {
                    Err(_) if staged => false,
                    Ok(handle) => {
                        *self.window.borrow_mut() = Some(GateWindow::Welcome(handle));
                        if self.flow.borrow().extensions.is_some() {
                            crate::extension_transfer::review(on_action.clone(), cx);
                        }
                        // A development review walks to a step: the steps it
                        // names (`--review-onboarding begin,continue`), never
                        // the last one, which finishes and writes.
                        #[cfg(debug_assertions)]
                        if let Ok(steps) = std::env::var("PM_NATIVE_REVIEW_ONBOARDING") {
                            let ids: Vec<String> = steps
                                .split(',')
                                .filter(|s| {
                                    matches!(*s, "keep" | "continue" | "not_now" | "back")
                                        || s.starts_with("choose:")
                                        || s.starts_with("segment:")
                                })
                                .map(str::to_owned)
                                .collect();
                            let driver = self.clone();
                            cx.spawn(async move |cx| {
                                cx.background_executor()
                                    .timer(std::time::Duration::from_secs(1))
                                    .await;
                                let _ = cx.update(|cx| {
                                    for id in ids {
                                        driver.step(|flow| flow.action(&id), cx);
                                    }
                                });
                            })
                            .detach();
                        }
                        animating
                    }
                    Err(error) => {
                        eprintln!("Could not open Welcome: {error:#}");
                        false
                    }
                }
            }
            None => false,
        };
        if began {
            play_chime();
        }
    }
    fn apply(&self, effects: Vec<Effect>, cx: &mut gpui::App) {
        for effect in effects {
            match effect {
                Effect::StopAgent => {
                    let profile = self.library.plan.profile.clone();
                    std::thread::spawn(move || {
                        pm_mcp::transport::stop_headless_host(
                            &profile,
                            pm_mcp::transport::STOP_WAIT,
                        );
                    });
                }
                Effect::Connect(provider) => self.connect(provider),
                Effect::EnterCode => self.enter_code(cx),
                Effect::SignInPage(provider) => self.open_sign_in(provider),
                Effect::Subscribe(plan) => crate::cloud::subscribe(plan, cx),
                Effect::SendCode(email) => {
                    let tx = self.tx.clone();
                    crate::cloud::send_code(email, cx, move |result, _| {
                        let _ = tx.try_send(Message::CodeSent(result));
                    });
                }
                Effect::VerifyCode { email, code } => {
                    let tx = self.tx.clone();
                    crate::cloud::verify_code(email, code, cx, move |result, _| {
                        let _ = tx.try_send(Message::Verified(result));
                    });
                }
                Effect::Google => {
                    let tx = self.tx.clone();
                    let started = crate::cloud::sign_in_with_google(cx, move |result, _| {
                        let _ = tx.try_send(Message::Google(result));
                    });
                    // The browser could not open: the step says so.
                    if let Err(message) = started {
                        let _ = self.tx.try_send(Message::Google(Err(message)));
                    }
                }
                Effect::CancelGoogle => crate::cloud::cancel_google(cx),
                Effect::After(wait, id) => {
                    let driver = self.clone();
                    cx.spawn(async move |cx| {
                        cx.background_executor().timer(wait).await;
                        let _ = cx.update(|cx| driver.step(|flow| flow.action(id), cx));
                    })
                    .detach();
                }
                Effect::Run(run) => {
                    self.pause.store(false, Ordering::Release);
                    if let Some(config) = self.library.plan.config.clone() {
                        if run == Run::WithConsent {
                            let (request, requested) = async_channel::bounded(1);
                            let (reply, response) = std::sync::mpsc::sync_channel(1);
                            let window = self.window.borrow().clone();
                            // The worker asks only after validation and the durable
                            // AccessStarted checkpoint. This task runs on main.
                            cx.spawn(async move |cx| {
                                if requested.recv().await.is_ok() {
                                    let result = cx.update(|cx| {
                                        cx.activate(true);
                                        if let Some(window) = window {
                                            window.activate(cx);
                                        }
                                        MacKeychain::read_on_main_thread()
                                    });
                                    let _ = reply.send(result);
                                }
                            })
                            .detach();
                            let access = MacKeychain::with_legacy_reader(move || {
                                request.send_blocking(())?;
                                response.recv()?
                            });
                            spawn_run_with_keychain(
                                config,
                                run,
                                self.pause.clone(),
                                self.activity.clone(),
                                self.tx.clone(),
                                Some(access),
                            );
                        } else {
                            spawn_run(
                                config,
                                run,
                                self.pause.clone(),
                                self.activity.clone(),
                                self.tx.clone(),
                            );
                        }
                        self.poll(cx);
                    }
                }
                Effect::SkipFolder => self.activity.skip_waiting(),
                Effect::Pause => self.pause.store(true, Ordering::Release),
                Effect::Watch => {
                    if let Some(config) = &self.library.plan.config {
                        spawn_watch(config.electron_profile.clone(), self.tx.clone());
                    }
                }
                Effect::Quit => cx.quit(),
                Effect::ShowReport => {
                    crate::migration_report::open(self.library.plan.profile.clone(), cx)
                }
                Effect::Enter(choices) => self.enter(choices, cx),
                Effect::ScanExtensions => self.extensions(false),
                Effect::RunExtensions => self.extensions(true),
                // One small file, written before the library opens.
                Effect::DeclineExtensions => {
                    crate::extension_transfer::decline(&self.library.plan.profile)
                }
                Effect::Interface(request) => self.start_interface(request, cx),
                Effect::StopInterface(number) => {
                    // Not taken by an editor yet: there is nothing to stop.
                    if request::take_request().is_none() {
                        request::with_editor(cx, |c, _, cx| c.stop_interface_request(number, cx));
                    }
                }
                Effect::UndoInterface => {
                    request::with_editor(cx, |c, _, cx| c.use_standard_interface(cx));
                }
                Effect::BringIn => {
                    if let Some(config) = self.library.plan.config.clone() {
                        spawn_bring_in(config, self.tx.clone());
                    }
                }
                Effect::WithdrawRequest => {
                    later::cancel_request(&self.library.plan.profile)
                }
            }
        }
    }
    /// The extension scan or transfer on its own thread, reporting to the flow.
    fn extensions(&self, run: bool) {
        let Some(config) = crate::extension_transfer::eligible(self.library.plan.original.as_ref())
        else {
            // The original app went away meanwhile: nothing to offer, so open.
            let update = if run {
                Update::Finished(Err("The original app’s folder is no longer there.".into()))
            } else {
                Update::Scanned(Ok(Default::default()))
            };
            let _ = self.tx.try_send(Message::Extensions(update));
            return;
        };
        let (tx, rx) = async_channel::unbounded();
        if run {
            crate::extension_transfer::spawn_run(config, tx);
        } else {
            crate::extension_transfer::spawn_scan(config, tx);
        }
        let forward = self.tx.clone();
        std::thread::spawn(move || {
            while let Ok(update) = rx.recv_blocking() {
                if forward.send_blocking(Message::Extensions(update)).is_err() {
                    return;
                }
            }
        });
    }
    /// Four times a second while the worker runs: its bytes and any folder prompt.
    fn poll(&self, cx: &mut gpui::App) {
        if self.running.replace(true) {
            return;
        }
        let driver = self.clone();
        cx.spawn(async move |cx| {
            while driver.running.get() {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(250))
                    .await;
                let (bytes, waiting) = (driver.activity.bytes(), driver.activity.waiting());
                cx.update(|cx| {
                    let changed = driver.flow.borrow_mut().activity(bytes, waiting);
                    if changed {
                        driver.show(cx);
                    }
                });
            }
        })
        .detach();
    }
    /// The interface asked for: the library opens and the app's first window
    /// with it, unseen behind setup, whose Agent takes the request at once
    /// (`firstRunInterface`). Setup keeps the keys and shows how it goes
    /// until it ends (`opened`). A later request goes straight there.
    fn start_interface(&self, asked: pm_builtins::InterfaceRequest, cx: &mut gpui::App) {
        if self.started.get() {
            let sent = asked.clone();
            if !request::with_editor(cx, |c, window, cx| c.send_interface_request(sent, window, cx)) {
                request::note_request(asked);
            }
            return;
        }
        request::note_request(asked);
        // Sent again before the library had opened: that open takes it.
        if self.starting.replace(true) {
            return;
        }
        let library = self.library.during_setup();
        let work = cx
            .background_executor()
            .spawn(async move { library.open(None) });
        // Making the editor's window takes the main thread for a moment: it
        // waits until the words sent have become the editor in dots.
        let shown = cx
            .background_executor()
            .timer(std::time::Duration::from_secs_f64(pm_shell::welcome_view::SENT_SECONDS));
        let driver = self.clone();
        cx.spawn(async move |cx| {
            let result = work.await;
            shown.await;
            driver.starting.set(false);
            cx.update(|cx| match result {
                Ok(_) if driver.started.replace(true) => {}
                Ok(_) => {
                    request::set_onboarding_up(true);
                    // The app's windows open unseen: off every display,
                    // drawing, never taking the keys, until setup ends.
                    gpui_macos::hold_windows();
                    (driver.finish)(cx);
                    driver.watch_interface(cx);
                }
                Err(error) => {
                    // An agent at work is no failure of the library.
                    if !error.is::<AgentWorking>() {
                        crate::error_log::shared(cx)
                            .borrow_mut()
                            .push("Library", &format!("{error:#}"));
                    }
                    // Setup goes on; its end tries the library again, and the
                    // editor that opens then takes the request.
                    if let Some(number) = request::waiting_request() {
                        driver.step(|flow| flow.message(Message::InterfaceLater(number)), cx);
                    }
                }
            });
        })
        .detach();
    }
    /// How the agent's thread stands, read into the steps until setup ends;
    /// and, once the editor is made and in sight, its window as it draws.
    fn watch_interface(&self, cx: &mut gpui::App) {
        let driver = self.clone();
        cx.spawn(async move |cx| {
            let mut last = None;
            let mut shown: Option<Arc<gpui::RenderImage>> = None;
            while request::onboarding_up() {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(300))
                    .await;
                let feed = cx
                    .background_executor()
                    .spawn(async { pm_builtins::interface_feed() })
                    .await;
                if feed.is_some() && feed != last {
                    last = feed;
                    if let Some(feed) = feed {
                        cx.update(|cx| {
                            driver.step(|flow| flow.message(Message::Interface(feed)), cx)
                        });
                    }
                }
                let window = cx.update(|cx| {
                    let shows = driver.flow.borrow().shows_live();
                    shows.then(|| request::editor_window(cx)).flatten()
                });
                let Some((number, scale)) = window else {
                    continue;
                };
                let before = shown.clone();
                let image = cx
                    .background_executor()
                    .spawn(async move {
                        // The same picture again changes nothing.
                        live_picture(number)
                            .filter(|now| before.is_none_or(|b| b.as_bytes(0) != now.as_bytes(0)))
                    })
                    .await;
                if let Some(image) = image {
                    shown = Some(image.clone());
                    let live = pm_shell::welcome::LiveImage(image, scale);
                    cx.update(|cx| driver.step(|flow| flow.message(Message::Live(live)), cx));
                }
            }
        })
        .detach();
    }
    /// Library first, then the MCP server, then windows. Off main until the last.
    fn enter(&self, choices: Option<serde_json::Value>, cx: &mut gpui::App) {
        let library = self.library.clone();
        let work = cx
            .background_executor()
            .spawn(async move { library.open(choices) });
        // Most launches never wait, and show nothing before the editor. The
        // wait can also begin later, for a helper that starts meanwhile.
        let done = Rc::new(std::cell::Cell::new(false));
        cx.spawn({
            let (driver, done) = (self.clone(), done.clone());
            async move |cx| {
                let mut said = false;
                loop {
                    cx.background_executor()
                        .timer(std::time::Duration::from_secs(1))
                        .await;
                    if done.get() {
                        return;
                    }
                    let waiting = driver.library.handing_over.load(Ordering::Acquire);
                    if waiting != said {
                        said = waiting;
                        let change = if waiting {
                            Flow::waiting_for_agent
                        } else {
                            Flow::agent_let_go
                        };
                        cx.update(|cx| driver.step(change, cx));
                    }
                }
            }
        })
        .detach();
        let driver = self.clone();
        cx.spawn(async move |cx| {
            let result = work.await;
            done.set(true);
            cx.update(|cx| match result {
                Ok(opened) => driver.opened(opened, cx),
                Err(error) => {
                    // From here on the person decides how long it takes.
                    crate::telemetry::welcome_shown();
                    if error.is::<AgentWorking>() {
                        driver.step(Flow::agent_still_working, cx);
                        return;
                    }
                    let details = format!("{error:#}");
                    crate::error_log::shared(cx)
                        .borrow_mut()
                        .push("Library", &details);
                    driver.step(|flow| flow.enter_failed(details), cx);
                }
            });
        })
        .detach();
    }
    fn opened(&self, opened: Opened, cx: &mut gpui::App) {
        let log = crate::error_log::shared(cx);
        if opened.later_failed {
            log.borrow_mut().tell("Library", LATER_FAILED);
        }
        // The editor that opens next starts the transfer (`firstRunWorkspace`).
        note_workspace_request(opened.bring_workspace);
        // Before anything else can call `show`: the first run never opens a
        // window again (the stage came back on a billing change).
        self.flow.borrow_mut().entered();
        crate::telemetry::welcome_finished();
        request::set_onboarding_up(false);
        if self.started.replace(true) {
            // The app's first window, at work behind the steps: it comes
            // forward as they leave.
            gpui_macos::release_held_windows();
        } else {
            (self.finish)(cx);
        }
        match self.window.borrow_mut().take() {
            Some(GateWindow::Welcome(handle)) => {
                let _ = handle.update(cx, |_, window, _| window.remove_window());
            }
            // The wave carries the card away; the lights come up on the app.
            Some(GateWindow::Stage(stage)) => stage.hand_off(cx),
            None => {}
        }
        if opened.media {
            self.library.finish_media(log, cx);
        }
        // Newer work in the original app: a quiet line on Home, never a wait.
        if self.library.plan.launch == Launch::Later
            && let Some(config) = self.library.plan.config.clone()
        {
            crate::recent_work::check(config, cx);
        }
    }
}
impl Library {
    /// Nothing on the steps of setup says that an agent is waited for, or can
    /// stop it: the end of setup does both, and asks again.
    fn during_setup(&self) -> Self {
        Self {
            agent_wait: SETUP_AGENT_WAIT,
            ..self.clone()
        }
    }
    fn open(&self, choices: Option<serde_json::Value>) -> Result<Opened> {
        let _one = self.opening.lock().unwrap_or_else(|p| p.into_inner());
        if !self.attached.load(Ordering::Acquire) {
            match request_handoff(&self.plan.profile, &self.handing_over, self.agent_wait) {
                // Nothing here may touch a library an agent is working in.
                Ok(pm_mcp::transport::HandoffOutcome::StillWorking) => {
                    return Err(AgentWorking.into());
                }
                Ok(_) => {}
                Err(error) => {
                    eprintln!("Headless MCP library handoff did not complete: {error}")
                }
            }
        }
        let later = later_store(&self.plan, |_| Ok(()));
        if let Err(error) = &later {
            eprintln!("Bringing in later changes stopped: {error:#}");
        }
        if !self.attached.load(Ordering::Acquire) {
            attach_with_handoff(
                &self.kernel,
                &self.plan.profile,
                &self.handing_over,
                self.agent_wait,
            )?;
            if let Err(error) =
                gpui_macos::clear_incoming_drops(&self.plan.profile.join("media/received"))
            {
                eprintln!("Could not clear unfinished media drops: {error}");
            }
            self.attached.store(true, Ordering::Release);
        }
        if self.server.lock().unwrap().is_none() {
            let tools = self.tools.clone();
            let server =
                pm_mcp::transport::LoopbackServer::start_with(&self.plan.profile, move || {
                    tools.connect()
                })?;
            *self.server.lock().unwrap() = Some(server);
        }
        let choices_bring_workspace = choices.as_ref().is_some_and(requests_workspace);
        if let Some(choices) = choices {
            std::fs::create_dir_all(&self.plan.profile)?;
            if let Some(provider) = choices["agent"]["provider"].as_str() {
                let _pending = self
                    .kernel
                    .state_transaction(pm_kernel::state::StateTransaction {
                        ops: vec![pm_kernel::state::StateOp::Setting {
                            key: "agentProvider".into(),
                            value: Some(provider.into()),
                        }],
                        ..Default::default()
                    });
            }
            write_marker(&self.plan.profile, &choices)?;
            // The speech models the person chose download while they work,
            // one after another.
            let speech: Vec<String> = choices["speechModels"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|id| id.as_str().map(str::to_owned))
                .collect();
            let source = match choices["speechSource"].as_str() {
                Some("cloud") => Some(pm_transcribe::store::Source::Powermove),
                Some("local") => Some(pm_transcribe::store::Source::Local),
                _ => None,
            };
            if !speech.is_empty() || source.is_some() {
                crate::transcription::install(&self.plan.profile);
                if let Some(store) = crate::transcription::store() {
                    if let Some(source) = source
                        && let Err(e) = store.set_source(source)
                    {
                        eprintln!("[onboarding] the speech choice wasn’t saved: {e}");
                    }
                    if !speech.is_empty() {
                        store.download_in_turn(speech);
                    }
                }
            }
        }
        Ok(Opened {
            bring_workspace: choices_bring_workspace,
            media: *later.as_ref().unwrap_or(&false),
            later_failed: later.is_err(),
        })
    }
    /// Lands behind the open library, on its own thread.
    fn finish_media(&self, log: crate::error_log::Shared, cx: &mut gpui::App) {
        let Some(config) = self.plan.config.clone() else {
            return;
        };
        let (tx, rx) = async_channel::bounded(1);
        std::thread::spawn(move || {
            let result = pm_first_launch::delta_media(&config, |_| Ok(()));
            if let Err(error) = &result {
                eprintln!("Bringing in new media stopped: {error:#}");
            }
            let _ = tx.send_blocking(result.is_ok());
        });
        cx.spawn(async move |cx| {
            match rx.recv().await {
                Ok(true) => {
                    // Protected folders it couldn't open show in Settings › Media.
                    cx.update(crate::pro_media::MediaPassDone::bump);
                }
                Ok(false) => log.borrow_mut().tell("Library", LATER_FAILED),
                Err(_) => {}
            }
        })
        .detach();
    }
}
/// An agent's helper keeps the library until its call ends.
#[derive(Debug)]
struct AgentWorking;
impl std::fmt::Display for AgentWorking {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("An agent is still working in your library.")
    }
}
impl std::error::Error for AgentWorking {}
/// Asks a headless helper for the library. `waiting` is set while only the
/// call it is working on is in the way.
fn request_handoff(
    profile: &Path,
    waiting: &AtomicBool,
    busy: std::time::Duration,
) -> pm_mcp::Result<pm_mcp::transport::HandoffOutcome> {
    let outcome = pm_mcp::transport::request_headless_handoff(
        profile,
        std::time::Duration::from_secs(5),
        busy,
        || waiting.store(true, Ordering::Release),
    );
    waiting.store(false, Ordering::Release);
    outcome
}
/// The window `number` as it shows, for the steps (BGRA, as GPUI's sprites
/// are). Off the main thread.
fn live_picture(number: u32) -> Option<Arc<gpui::RenderImage>> {
    let mut rgba = pm_shell::window_capture::capture(number, None, true)?;
    for p in rgba.pixels_mut() {
        p.0.swap(0, 2);
    }
    Some(Arc::new(gpui::RenderImage::new([image::Frame::new(rgba)])))
}
/// Attach the app's native library, requesting a clean handoff if a headless
/// `--powermove-mcp` host currently holds `library.lock` (including a startup
/// race where a headless MCP host acquires the lock right before attach, or a
/// legacy pre-handoff `--powermove-mcp` process left over from an older build).
fn attach_with_handoff(
    kernel: &pm_kernel::KernelHandle,
    profile: &Path,
    waiting: &AtomicBool,
    busy: std::time::Duration,
) -> Result<()> {
    let retry_attach = |timeout: std::time::Duration| -> Result<()> {
        let deadline = std::time::Instant::now() + timeout;
        loop {
            match crate::mcp::attach(kernel, profile) {
                Ok(()) => return Ok(()),
                Err(_) if std::time::Instant::now() < deadline => {
                    std::thread::sleep(std::time::Duration::from_millis(25));
                }
                Err(error) => return Err(error),
            }
        }
    };
    match crate::mcp::attach(kernel, profile) {
        Ok(()) => Ok(()),
        Err(first) => {
            let deadline = std::time::Instant::now() + std::time::Duration::from_millis(1500);
            loop {
                match request_handoff(profile, waiting, busy) {
                    Ok(pm_mcp::transport::HandoffOutcome::StillWorking) => {
                        return Err(AgentWorking.into());
                    }
                    Ok(pm_mcp::transport::HandoffOutcome::HandedOff) => {
                        return retry_attach(std::time::Duration::from_secs(1));
                    }
                    Ok(pm_mcp::transport::HandoffOutcome::NoHeadlessHost) => {
                        if let Ok(()) = crate::mcp::attach(kernel, profile) {
                            return Ok(());
                        }
                        if std::time::Instant::now() >= deadline {
                            if pm_mcp::transport::stop_legacy_headless_lock_holder(
                                profile,
                                std::time::Duration::from_secs(2),
                            )
                            .unwrap_or(false)
                            {
                                return retry_attach(std::time::Duration::from_secs(1));
                            }
                            return Err(first);
                        }
                        std::thread::sleep(std::time::Duration::from_millis(25));
                    }
                    Err(error) => {
                        eprintln!("Headless MCP library handoff did not complete: {error}");
                        return Err(first);
                    }
                }
            }
        }
    }
}
/// The choices ask to bring the After Effects workspace (v1's
/// `workspaceImport`).
pub fn requests_workspace(choices: &serde_json::Value) -> bool {
    choices["workspaceImport"] == "after-effects"
}
thread_local! {
    /// Bring My Workspace was chosen and no editor has taken it yet.
    static WORKSPACE_REQUEST: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
/// The library opened after onboarding; `on`: Bring My Workspace was chosen.
pub(crate) fn note_workspace_request(on: bool) {
    WORKSPACE_REQUEST.with(|r| r.set(on));
}
/// The first-run request for the workspace transfer, taken once.
pub fn take_workspace_request() -> bool {
    WORKSPACE_REQUEST.with(|r| r.replace(false))
}
static ONBOARDED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// This launch ran onboarding: its first session, which the star notice
/// leaves alone.
pub(crate) fn onboarded_this_launch() -> bool {
    ONBOARDED.load(std::sync::atomic::Ordering::Relaxed)
}
static CHIME_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// The original scene's sound, once, with the animation. Reduce Motion is silent.
/// Plays on a background thread so CoreAudio initialization never stalls the
/// intro's animation frames on the main UI thread.
fn play_chime() {
    use objc2::{AnyThread, MainThreadMarker};
    use objc2_app_kit::NSSound;
    use objc2_foundation::NSData;
    use std::sync::atomic::Ordering;
    const SOUND: &[u8] = include_bytes!("../assets/onboarding-chime.wav");
    if MainThreadMarker::new().is_none()
        || pm_shell::motion_reduced()
    {
        return;
    }
    let id = CHIME_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    let _ = std::thread::Builder::new()
        .name("onboarding-chime".into())
        .spawn(move || {
            let sound = NSSound::initWithData(NSSound::alloc(), &NSData::with_bytes(SOUND));
            let Some(sound) = sound else { return };
            if CHIME_GEN.load(Ordering::SeqCst) != id {
                return;
            }
            sound.play();
            while sound.isPlaying() {
                if CHIME_GEN.load(Ordering::SeqCst) != id {
                    sound.stop();
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        });
}
#[cfg(test)]
#[path = "first_run_tests.rs"]
mod tests;

#[cfg(test)]
mod step_frame_tests {
    use super::*;

    fn shown(step: Onboard, choices: &Choices, powermove: Option<&str>) -> Frame {
        let standing = Standing {
            accounts: &Default::default(),
            models: &Default::default(),
            powermove,
            aero: &choices.aero,
        };
        step_frame(step, choices, &Ask::default(), &standing, None)
    }

    /// Pressing Connect on one provider must not publish the other untouched
    /// provider's initial `State::Checking` slot as "Checking…".
    #[test]
    fn connecting_one_agent_leaves_the_other_provider_untouched() {
        let dir = std::env::temp_dir().join(format!(
            "pm-first-run-accounts-{}",
            std::process::id()
        ));
        let environment = pm_agents::launch::Environment::current(dir, vec![], vec![]);
        let accounts = pm_agents::account::Accounts::new(
            environment,
            Arc::new(|_| Ok(())),
            Arc::new(|| {}),
        );
        // Fresh `Accounts::new` starts both slots in `State::Checking`.
        assert_eq!(
            account_updates(&accounts, &[pm_agents::Provider::Chatgpt]),
            vec![(pm_agents::Provider::Chatgpt, Some("Checking…".into()))]
        );
        assert_eq!(
            account_updates(&accounts, &[pm_agents::Provider::Claude]),
            vec![(pm_agents::Provider::Claude, Some("Checking…".into()))]
        );
        // Apply only the ChatGPT update into the onboarding flow: Claude keeps Connect.
        let mut flow = Flow::new(Plan {
            config: None,
            original: None,
            profile: PathBuf::from("/tmp/pm-unused"),
            launch: Launch::Fresh,
            onboard: true,
            speech_places: None,
        });
        flow.start();
        for (provider, line) in account_updates(&accounts, &[pm_agents::Provider::Chatgpt]) {
            flow.message(Message::Account(provider, line));
        }
        let rows = flow.frame().scene.unwrap().composer.unwrap().agents;
        let claude = rows.iter().find(|r| r.label == "Claude").unwrap();
        let chatgpt = rows.iter().find(|r| r.label == "ChatGPT").unwrap();
        assert_eq!(chatgpt.detail.as_deref(), Some("Checking…"));
        assert!(chatgpt.busy);
        assert_eq!(claude.detail.as_deref(), Some("Use your Claude subscription"));
        assert!(!claude.busy);
    }

    /// Local lists every model in the catalogue, the recommended one first
    /// and picked, with the line Settings › Speech shows; it says what
    /// downloads and when.
    #[test]
    fn the_speech_step_lists_every_catalogue_model() {
        let mut catalog = pm_transcribe::store::catalog();
        assert!(catalog.len() >= 7, "{}", catalog.len());
        catalog.sort_by_key(|m| !m.recommended);
        let frame = shown(Onboard::Transcription, &Choices::default(), None);
        let ids: Vec<_> = frame.choices.iter().map(|c| c.id.as_str()).collect();
        let want: Vec<_> = catalog.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, want);
        assert_eq!(frame.chosen.as_deref(), Some(ids[0]));
        for (row, model) in frame.choices.iter().zip(&catalog) {
            assert_eq!(row.label, model.name);
            assert_eq!(row.badge.is_some(), model.recommended, "{}", model.id);
            let detail = row.detail.as_deref().unwrap();
            assert!(
                detail.contains(&pm_transcribe::store::format_bytes(model.size())),
                "{detail}"
            );
            assert_eq!(
                detail.contains("English only"),
                model.languages == "en",
                "{detail}"
            );
        }
        assert_eq!(ids[..3], ["cohere-transcribe-2.0-nano", "cohere-transcribe-2.0", "parakeet-ultra"]);
        assert_eq!(
            frame.note.as_deref(),
            Some("Downloads after setup, with the Word Timing Aligner (378 MB).")
        );
        assert_eq!(frame.offer, None);
    }
    /// Cloud | Local: Free starts on Local, Aerolite on Cloud; a pick wins
    /// over the plan. Cloud without the plan offers it, with the backend's
    /// price, and its one button subscribes.
    #[test]
    fn the_speech_step_switches_cloud_and_local_by_plan() {
        let offer = AeroPlan::Offer {
            id: "aerolite".into(),
            name: "Aerolite".into(),
            price: "$8.99".into(),
            credits: "900".into(),
        };
        let chosen = |frame: &Frame| frame.segments.as_ref().unwrap().chosen.clone();
        let free = Choices { aero: offer, ..Choices::default() };
        let frame = shown(Onboard::Transcription, &free, Some("ana@example.com"));
        assert_eq!(chosen(&frame), "local");
        assert_eq!(frame.default_action(), Some("continue"));
        let cloud = Choices { speech_source: Some("cloud".into()), ..free };
        let frame = shown(Onboard::Transcription, &cloud, Some("ana@example.com"));
        assert_eq!(chosen(&frame), "cloud");
        let plan = frame.offer.as_ref().unwrap();
        assert_eq!((plan.name.as_str(), plan.price.as_str()), ("Powermove Aerolite", "$8.99"));
        assert!(plan.note.starts_with("900 AI credits"), "{}", plan.note);
        assert_eq!(frame.default_action(), Some("offer:get"));
        let aerolite = Choices { aero: AeroPlan::On("Aerolite".into()), ..Choices::default() };
        let frame = shown(Onboard::Transcription, &aerolite, Some("ana@example.com"));
        assert_eq!(chosen(&frame), "cloud");
        assert_eq!(frame.default_action(), Some("continue"));
        assert_eq!(frame.status.as_deref(), Some("Subscribed. Cloud speech to text is ready."));
        let picked = Choices { speech_source: Some("local".into()), ..aerolite };
        assert_eq!(chosen(&shown(Onboard::Transcription, &picked, None)), "local");
    }

    /// A model Handy already has says so, and picked it needs no download.
    #[test]
    fn the_speech_step_offers_another_apps_copy() {
        const PARAKEET: &str = "parakeet-unified-en-0.6b";
        let mut choices = Choices::default();
        let found = std::collections::BTreeMap::from([(PARAKEET.to_owned(), "Handy")]);
        choices.found = std::sync::Arc::new(std::sync::OnceLock::from(found));
        let frame = shown(Onboard::Transcription, &choices, None);
        for row in &frame.choices {
            let here = row.detail.as_ref().unwrap().ends_with(" · Already in Handy");
            assert_eq!(here, row.id == PARAKEET, "{}", row.id);
        }
        choices.speech = PARAKEET.into();
        assert_eq!(
            shown(Onboard::Transcription, &choices, None).note.as_deref(),
            Some("Ready after setup. The Word Timing Aligner (378 MB) downloads then.")
        );
    }

    /// Every page after the prompt box has a title in title case, without a
    /// full stop, and one main action that Return presses.
    #[test]
    fn step_titles_are_title_case_and_return_moves_on() {
        let choices = Choices::default();
        for step in [Onboard::Building, Onboard::Account, Onboard::Transcription, Onboard::Workspace] {
            let frame = shown(step, &choices, None);
            assert!(!frame.title.ends_with('.'), "{}", frame.title);
            assert!(
                frame.title.split(' ').all(|w| w == "to" || w.chars().next().is_some_and(char::is_uppercase)),
                "{}",
                frame.title
            );
            assert_eq!(frame.default.as_deref(), Some("continue"), "{}", frame.title);
        }
    }
}
