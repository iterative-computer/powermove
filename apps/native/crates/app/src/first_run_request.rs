//! Onboarding's prompt box: the interface the person asks for before anything
//! else, the subscription it runs on (connected from the box's own menu), and
//! the editor working on it behind setup. The request goes to a real thread in
//! the app's Agent panel: the app's first window opens unseen for it
//! (`Driver::start_interface`) and comes forward as setup ends.
use crate::first_run::{AeroPlan, REOPEN};
use gpui::{AnyWindowHandle, App, WeakEntity};
use pm_agents::account::Model;
use pm_builtins::{InterfaceFeed, InterfaceRequest, InterfaceState};
use pm_shell::welcome::{Build, Composer, LiveImage, MenuRow};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    sync::atomic::{AtomicBool, Ordering},
};

/// An agent the box runs on: its provider, name, mark, and what connecting it
/// uses.
struct Agent {
    provider: &'static str,
    name: &'static str,
    mark: &'static str,
    line: &'static str,
}
const AGENTS: [Agent; 3] = [
    Agent {
        provider: "claude",
        name: "Claude",
        mark: "provider.claude",
        line: "Use your Claude subscription",
    },
    Agent {
        provider: "chatgpt",
        name: "ChatGPT",
        mark: "provider.chatgpt",
        line: "Use your ChatGPT subscription",
    },
    Agent {
        provider: "aero",
        name: "Powermove",
        mark: "powermove",
        line: "Use your Powermove account",
    },
];
/// The Agent panel's own words (`js/v4/panels/agent/present.ts` › EFFORT and
/// ACCESS). Full access stands behind a consent card there, so it waits.
const EFFORTS: [(&str, &str); 8] = [
    ("none", "None"),
    ("minimal", "Minimal"),
    ("low", "Low"),
    ("medium", "Medium"),
    ("high", "High"),
    ("xhigh", "Extra high"),
    ("max", "Max"),
    ("ultra", "Ultra"),
];
/// The levels offered until the model says its own.
const USUAL: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];
fn effort_label(id: &str) -> String {
    EFFORTS.iter().find(|(e, _)| *e == id).map_or_else(|| id.to_owned(), |(_, label)| (*label).into())
}
/// A model as the Agent panel names it (`view.tsx` › chooserName): without
/// its context note, unless another listed one has the same name.
fn model_name(models: &[Model], model: &Model) -> String {
    let base = |label: &str| match label.split_once(" (") {
        Some((name, note)) if note.to_lowercase().contains("context") => name.to_owned(),
        _ => label.to_owned(),
    };
    let name = base(&model.label);
    let shared = models.iter().any(|m| m.id != model.id && base(&m.label) == name);
    if shared { model.label.clone() } else { name }
}
const ACCESSES: [(&str, &str, &str); 3] = [
    ("editor", "Composition only", "Edit the composition. No shell, files or web."),
    ("supervised", "Supervised", "Ask before anything outside the project sandbox."),
    ("auto", "Auto", "Codex and Claude approve routine actions; API models still ask."),
];
const IDEAS: [&str; 4] = [
    "Make it light, with a bigger timeline",
    "Just the viewer and the timeline",
    "Everything on the left, in blue",
    "Make it like After Effects",
];
const NEXT_IDEAS: [&str; 4] = [
    "Now make it purple",
    "Put the timeline on top",
    "Hide the effects",
    "Go dark",
];

/// The prompt box and the editor it asked for.
#[derive(Debug)]
pub(crate) struct Ask {
    pub text: String,
    /// Rises when the text is written for the person.
    pub revision: u64,
    /// Rises to open the agents' menu.
    pub menu: u64,
    /// The agent picked, else the first one connected.
    pub provider: Option<String>,
    /// The model picked for each provider, else the provider's default.
    pub models: BTreeMap<String, String>,
    /// Send was pressed with no agent connected: it goes once one is.
    pub waiting: bool,
    pub effort: String,
    pub access: String,
    /// The last request sent, and how many there have been.
    pub request: String,
    pub sent: u64,
    pub build: Build,
    pub live: Option<LiveImage>,
    /// "It's Yours Now" shows over whichever step is on.
    pub viewing: bool,
    /// Google's sign-in is out in the browser for the box's Powermove row.
    pub google: bool,
    /// Checkout is out in the browser.
    pub buying: bool,
    /// Why the Powermove row's sign-in did not finish.
    pub trouble: Option<String>,
}
impl Default for Ask {
    fn default() -> Self {
        Self {
            text: String::new(),
            revision: 0,
            menu: 0,
            provider: None,
            models: BTreeMap::new(),
            waiting: false,
            effort: "medium".into(),
            access: "auto".into(),
            request: String::new(),
            sent: 0,
            build: Build::None,
            live: None,
            viewing: false,
            google: false,
            buying: false,
            trouble: None,
        }
    }
}
/// Who can run it: the providers' sign-ins and the Powermove account.
pub(crate) struct Standing<'a> {
    pub accounts: &'a BTreeMap<String, String>,
    /// Each provider's models, once it has listed them.
    pub models: &'a BTreeMap<String, Vec<Model>>,
    pub powermove: Option<&'a str>,
    pub aero: &'a AeroPlan,
}
impl Standing<'_> {
    pub fn connected(&self, provider: &str) -> bool {
        match provider {
            "aero" => self.powermove.is_some() && matches!(self.aero, AeroPlan::On(_)),
            p => self.accounts.get(p).is_some_and(|line| line.starts_with("Connected")),
        }
    }
}
impl Ask {
    /// Text written for the person (an idea taken, a request to edit).
    pub fn write(&mut self, text: &str) {
        self.text = text.into();
        self.revision += 1;
    }
    /// The agent it runs on now: the one picked while it is connected, else
    /// the first that is.
    pub fn agent(&self, standing: &Standing) -> Option<&'static str> {
        AGENTS
            .iter()
            .find(|a| self.provider.as_deref() == Some(a.provider) && standing.connected(a.provider))
            .or_else(|| AGENTS.iter().find(|a| standing.connected(a.provider)))
            .map(|a| a.provider)
    }
    /// The model `provider` runs: the one picked, else its default, else the
    /// first it lists.
    fn model<'a>(&self, provider: &str, standing: &Standing<'a>) -> Option<&'a Model> {
        let models = standing.models.get(provider)?;
        let picked = self.models.get(provider);
        models
            .iter()
            .find(|m| Some(&m.id) == picked)
            .or_else(|| models.iter().find(|m| m.default))
            .or_else(|| models.first())
    }
    /// The level the model runs at: the one picked when it has it, else its
    /// own; empty for a model with none.
    fn level(&self, model: Option<&Model>) -> String {
        match model {
            Some(m) if !m.efforts.contains(&self.effort) => m
                .default_effort
                .clone()
                .filter(|e| m.efforts.contains(e))
                .or_else(|| m.efforts.first().cloned())
                .unwrap_or_default(),
            _ => self.effort.clone(),
        }
    }
    /// What the request runs on: `provider`'s model and its level.
    pub fn runs(&self, provider: &str, standing: &Standing) -> (String, String) {
        let model = self.model(provider, standing);
        (model.map(|m| m.id.clone()).unwrap_or_default(), self.level(model))
    }
    /// The request goes: its words become the editor being built.
    pub fn send(&mut self, provider: &str, runs: (String, String), follow: bool) -> InterfaceRequest {
        self.request = self.text.trim().to_owned();
        self.sent += 1;
        self.build = Build::Working;
        self.live = None;
        self.waiting = false;
        self.viewing = false;
        self.provider = Some(provider.into());
        InterfaceRequest {
            prompt: prompt(&self.request, follow),
            provider: provider.into(),
            model: runs.0,
            effort: runs.1,
            access: self.access.clone(),
            follow,
            number: self.sent,
        }
    }
    /// The thread's news; whether the editor has just become ready.
    pub fn feed(&mut self, feed: InterfaceFeed) -> bool {
        if feed.number != self.sent || self.build != Build::Working {
            return false;
        }
        match feed.state {
            InterfaceState::Working => false,
            InterfaceState::Failed => {
                self.build = Build::Failed;
                false
            }
            InterfaceState::Done => {
                self.build = Build::Ready;
                self.write("");
                true
            }
        }
    }
    /// The library didn't open for request `number`, which waits for the end
    /// of setup.
    pub fn later(&mut self, number: u64) {
        if number == self.sent && self.build == Build::Working {
            self.build = Build::Later;
        }
    }
    /// Back to the words, nothing building (Edit Request, Undo).
    pub fn edit(&mut self) {
        self.build = Build::None;
        self.live = None;
        self.viewing = false;
        let request = std::mem::take(&mut self.request);
        self.write(&request);
    }
    pub fn composer(&self, standing: &Standing, next: bool) -> Composer {
        let agent = self.agent(standing);
        let model = agent.and_then(|a| self.model(a, standing));
        let level = self.level(model);
        let rows = AGENTS
            .iter()
            .flat_map(|a| {
                let mut row = match a.provider {
                    "aero" => self.powermove_row(a, standing, agent),
                    _ => account_row(a, standing.accounts.get(a.provider), agent),
                };
                let listed = standing.models.get(a.provider).filter(|m| !m.is_empty());
                let mut under = vec![];
                if let Some(models) = listed.filter(|_| standing.connected(a.provider)) {
                    // Its models follow: the check is theirs.
                    row.checked = false;
                    row.stays = true;
                    if agent == Some(a.provider) {
                        under = models
                            .iter()
                            .map(|m| MenuRow {
                                action: format!("model:{}:{}", a.provider, m.id),
                                label: model_name(models, m),
                                checked: model.is_some_and(|on| on.id == m.id),
                                under: true,
                                ..MenuRow::default()
                            })
                            .collect();
                    }
                }
                std::iter::once(row).chain(under)
            })
            .collect();
        Composer {
            label: "What should your editor look like?".into(),
            text: self.text.clone(),
            revision: self.revision,
            ideas: if next { NEXT_IDEAS } else { IDEAS }.map(str::to_owned).to_vec(),
            agent: AGENTS
                .iter()
                .find(|a| Some(a.provider) == agent)
                .map(|a| {
                    let name = model.map(|m| model_name(&standing.models[a.provider], m));
                    (a.mark.into(), name.unwrap_or_else(|| a.name.into()))
                }),
            agents_title: match (agent, self.waiting) {
                (Some(_), _) => "Build with",
                (None, true) => "Connect a subscription to start building",
                (None, false) => "Connect a subscription",
            }
            .into(),
            agents: rows,
            effort: (agent.is_some() && !level.is_empty()).then(|| effort_label(&level)),
            efforts: model
                .map_or_else(|| USUAL.map(str::to_owned).to_vec(), |m| m.efforts.clone())
                .into_iter()
                .map(|id| MenuRow {
                    action: format!("effort:{id}"),
                    label: effort_label(&id),
                    checked: id == level,
                    ..MenuRow::default()
                })
                .collect(),
            access: ACCESSES
                .iter()
                .find(|(id, ..)| *id == self.access)
                .map_or_else(String::new, |(_, label, _)| (*label).into()),
            accesses: ACCESSES
                .iter()
                .map(|(id, label, detail)| MenuRow {
                    action: format!("access:{id}"),
                    label: (*label).into(),
                    detail: Some((*detail).into()),
                    checked: *id == self.access,
                    ..MenuRow::default()
                })
                .collect(),
            ask: self.menu,
        }
    }
    /// Powermove's own agent runs on the account and its Aerolite plan.
    fn powermove_row(&self, a: &Agent, standing: &Standing, agent: Option<&str>) -> MenuRow {
        let base = MenuRow {
            action: "connect:aero".into(),
            label: a.name.into(),
            detail: Some(a.line.into()),
            mark: Some(a.mark.into()),
            ..MenuRow::default()
        };
        if standing.connected("aero") {
            return MenuRow {
                action: "model:aero".into(),
                detail: match standing.aero {
                    AeroPlan::On(plan) => Some(plan.clone()),
                    _ => None,
                },
                checked: agent == Some("aero"),
                ..base
            };
        }
        if self.google || self.buying {
            return MenuRow { detail: Some(REOPEN.into()), busy: true, ..base };
        }
        if let Some(trouble) = &self.trouble {
            return MenuRow { detail: Some(trouble.clone()), ..base };
        }
        match (standing.powermove, standing.aero) {
            (Some(_), AeroPlan::Offer { price, .. }) => MenuRow {
                detail: Some(format!("Needs Powermove Aerolite, {price} per month")),
                pill: Some("Subscribe".into()),
                ..base
            },
            (Some(who), _) => MenuRow { detail: Some(format!("Signed in as {who}")), ..base },
            _ => base,
        }
    }
}
fn account_row(a: &Agent, line: Option<&String>, agent: Option<&str>) -> MenuRow {
    let connect = format!("connect:{}", a.provider);
    let row = |action: String, detail: &str| MenuRow {
        action,
        label: a.name.into(),
        detail: Some(detail.into()),
        mark: Some(a.mark.into()),
        ..MenuRow::default()
    };
    match line.map(String::as_str) {
        None => row(connect, a.line),
        Some(line) if line.starts_with("Connected") => MenuRow {
            checked: agent == Some(a.provider),
            ..row(format!("model:{}", a.provider), line)
        },
        // A press opens its page again. Claude's may show a code to bring back.
        Some(REOPEN) if a.provider == "claude" => MenuRow {
            pill: Some("Enter Code…".into()),
            pill_action: Some("code:claude".into()),
            ..row(connect, REOPEN)
        },
        Some(line) => MenuRow { busy: true, ..row(connect, line) },
    }
}
/// What the Agent is asked: the person's words, and that nobody is there to
/// answer a question yet.
fn prompt(words: &str, follow: bool) -> String {
    if follow {
        return words.into();
    }
    format!(
        "Change Powermove’s interface for me: {words}\n\nI’m still setting up Powermove and will see it when I’m done, so make the choices yourself instead of asking."
    )
}

// ── The app's first window, at work behind setup ─────────────────────────

/// The steps are up over the app's first window, which opened early for the
/// request: that window leaves the keys and the front to them.
static UP: AtomicBool = AtomicBool::new(false);
pub(crate) fn onboarding_up() -> bool {
    UP.load(Ordering::Acquire)
}
pub(crate) fn set_onboarding_up(up: bool) {
    UP.store(up, Ordering::Release);
}
/// The editor that took the first request; later ones go straight to it.
#[derive(Clone)]
pub(crate) struct Editor {
    pub window: AnyWindowHandle,
    pub controller: WeakEntity<crate::session::Controller>,
}
thread_local! {
    /// The first request, until an editor takes it (`firstRunInterface`).
    static REQUEST: RefCell<Option<InterfaceRequest>> = const { RefCell::new(None) };
    static EDITOR: RefCell<Option<Editor>> = const { RefCell::new(None) };
}
pub(crate) fn note_request(request: InterfaceRequest) {
    REQUEST.with(|r| *r.borrow_mut() = Some(request));
}
pub(crate) fn request_waits() -> bool {
    REQUEST.with(|r| r.borrow().is_some())
}
/// The number of the request that waits.
pub(crate) fn waiting_request() -> Option<u64> {
    REQUEST.with(|r| r.borrow().as_ref().map(|asked| asked.number))
}
pub(crate) fn take_request() -> Option<InterfaceRequest> {
    REQUEST.with(|r| r.borrow_mut().take())
}
pub(crate) fn note_editor(editor: Editor) {
    EDITOR.with(|e| *e.borrow_mut() = Some(editor));
}
/// Runs `act` on the editor that took the request; false with none yet.
pub(crate) fn with_editor(
    cx: &mut App,
    act: impl FnOnce(
        &mut crate::session::Controller,
        &mut gpui::Window,
        &mut gpui::Context<crate::session::Controller>,
    ),
) -> bool {
    let Some(editor) = EDITOR.with(|e| e.borrow().clone()) else {
        return false;
    };
    editor
        .window
        .update(cx, |_, window, cx| editor.controller.update(cx, |c, cx| act(c, window, cx)).is_ok())
        .unwrap_or(false)
}
/// That editor's window as the window server knows it, and its scale.
#[cfg(target_os = "macos")]
pub(crate) fn editor_window(cx: &mut App) -> Option<(u32, f32)> {
    let editor = EDITOR.with(|e| e.borrow().clone())?;
    editor
        .window
        .update(cx, |_, window, _| {
            pm_shell::os_window(window)
                .map(|ns| (ns.windowNumber() as u32, window.scale_factor()))
        })
        .ok()
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn standing<'a>(
        accounts: &'a BTreeMap<String, String>,
        powermove: Option<&'a str>,
        aero: &'a AeroPlan,
    ) -> Standing<'a> {
        static NONE: BTreeMap<String, Vec<Model>> = BTreeMap::new();
        Standing { accounts, models: &NONE, powermove, aero }
    }

    #[test]
    fn the_box_runs_on_the_agent_picked_or_the_first_connected() {
        let none = BTreeMap::new();
        let free = AeroPlan::Unknown;
        let mut ask = Ask::default();
        assert_eq!(ask.agent(&standing(&none, None, &free)), None);
        // Under way is not connected.
        let signing = BTreeMap::from([("claude".to_owned(), "Signing in…".to_owned())]);
        assert_eq!(ask.agent(&standing(&signing, None, &free)), None);
        let both = BTreeMap::from([
            ("claude".to_owned(), "Connected".to_owned()),
            ("chatgpt".to_owned(), "Connected · a@b.c".to_owned()),
        ]);
        assert_eq!(ask.agent(&standing(&both, None, &free)), Some("claude"));
        ask.provider = Some("chatgpt".into());
        assert_eq!(ask.agent(&standing(&both, None, &free)), Some("chatgpt"));
        // Powermove's own needs the account and its plan.
        let on = AeroPlan::On("Powermove Aerolite".into());
        assert_eq!(ask.agent(&standing(&none, None, &on)), None);
        assert_eq!(ask.agent(&standing(&none, Some("Ana"), &free)), None);
        assert_eq!(ask.agent(&standing(&none, Some("Ana"), &on)), Some("aero"));
    }

    #[test]
    fn an_answer_counts_only_for_its_own_request() {
        let mut ask = Ask { text: " Make it blue ".into(), ..Ask::default() };
        let first = ask.send("claude", Default::default(), false);
        assert_eq!((first.number, ask.request.as_str()), (1, "Make it blue"));
        assert!(first.prompt.starts_with("Change Powermove’s interface for me: Make it blue"));
        let feed = |number, state| InterfaceFeed { number, state };
        assert!(!ask.feed(feed(1, InterfaceState::Working)));
        assert!(ask.feed(feed(1, InterfaceState::Done)));
        assert_eq!((ask.build, ask.text.as_str()), (Build::Ready, ""));
        ask.write("Now purple");
        let next = ask.send("claude", Default::default(), true);
        assert_eq!((next.number, next.prompt.as_str()), (2, "Now purple"));
        // The first one's end, read again before the second has started.
        assert!(!ask.feed(feed(1, InterfaceState::Done)));
        assert_eq!(ask.build, Build::Working);
        assert!(!ask.feed(feed(2, InterfaceState::Failed)));
        assert_eq!(ask.build, Build::Failed);
        ask.edit();
        assert_eq!((ask.build, ask.text.as_str()), (Build::None, "Now purple"));
    }

    #[test]
    fn a_request_the_library_did_not_open_for_goes_on_waiting() {
        let mut ask = Ask { text: "Make it blue".into(), ..Ask::default() };
        note_request(ask.send("claude", Default::default(), false));
        ask.later(waiting_request().unwrap());
        assert_eq!(ask.build, Build::Later);
        // The editor that opens after setup takes it (`firstRunInterface`).
        assert!(request_waits());
        assert_eq!(take_request().unwrap().number, 1);
        assert_eq!(waiting_request(), None);
        // The next one has its own answer.
        ask.edit();
        ask.send("claude", Default::default(), false);
        ask.later(1);
        assert_eq!(ask.build, Build::Working);
    }

    #[test]
    fn a_sign_in_in_the_browser_offers_to_enter_its_code() {
        let accounts = ["claude", "chatgpt"].map(|p| (p.to_owned(), REOPEN.to_owned())).into();
        let box_ = Ask::default().composer(&standing(&accounts, None, &AeroPlan::Unknown), false);
        let claude = &box_.agents[0];
        assert_eq!(claude.pill.as_deref(), Some("Enter Code…"));
        assert_eq!(claude.pill_action.as_deref(), Some("code:claude"));
        assert_eq!(claude.action, "connect:claude");
        let chatgpt = &box_.agents[1];
        assert_eq!((chatgpt.busy, chatgpt.action.as_str()), (true, "connect:chatgpt"));
        assert_eq!(chatgpt.detail.as_deref(), Some(REOPEN));
        assert_eq!(box_.agent, None);
        assert_eq!(box_.agents_title, "Connect a subscription");
    }

    /// The box names the model that runs, its menu lists the provider's, and
    /// the request goes with the one picked, at a level it has.
    #[test]
    fn the_box_names_its_model_and_the_request_goes_with_it() {
        let model = |id: &str, label: &str, efforts: &[&str], default| Model {
            id: id.into(),
            label: label.into(),
            efforts: efforts.iter().map(|e| (*e).to_owned()).collect(),
            default,
            aliases: vec![],
            default_effort: None,
        };
        let accounts = BTreeMap::from([("claude".to_owned(), "Connected".to_owned())]);
        let models = BTreeMap::from([(
            "claude".to_owned(),
            vec![
                model("sonnet", "Sonnet 5.6", &["low", "medium", "high"], false),
                model("opus", "Opus 5.6 (1M context)", &["low", "medium", "high"], true),
                model("haiku", "Haiku 5.5", &[], false),
            ],
        )]);
        let aero = AeroPlan::Unknown;
        let standing = Standing { accounts: &accounts, models: &models, powermove: None, aero: &aero };
        let mut ask = Ask { text: "Go dark".into(), ..Ask::default() };
        let box_ = ask.composer(&standing, false);
        assert_eq!(box_.agent.unwrap().1, "Opus 5.6");
        assert_eq!(box_.effort.as_deref(), Some("Medium"));
        let rows: Vec<_> = box_.agents.iter().map(|r| (r.label.as_str(), r.under, r.checked)).collect();
        assert_eq!(
            rows,
            [
                ("Claude", false, false),
                ("Sonnet 5.6", true, false),
                ("Opus 5.6", true, true),
                ("Haiku 5.5", true, false),
                ("ChatGPT", false, false),
                ("Powermove", false, false),
            ]
        );
        assert_eq!(box_.agents[1].action, "model:claude:sonnet");
        ask.models.insert("claude".into(), "sonnet".into());
        ask.effort = "high".into();
        assert_eq!(ask.runs("claude", &standing), ("sonnet".into(), "high".into()));
        // A model with no levels shows none, and one it lacks gives way.
        ask.models.insert("claude".into(), "haiku".into());
        assert_eq!(ask.composer(&standing, false).effort, None);
        ask.models.insert("claude".into(), "sonnet".into());
        ask.effort = "max".into();
        assert_eq!(ask.runs("claude", &standing).1, "low");
        let runs = ask.runs("claude", &standing);
        assert_eq!(ask.send("claude", runs, false).model, "sonnet");
    }
}
