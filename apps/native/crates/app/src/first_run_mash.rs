//! Onboarding's "Your interface" section: the agent will build Powermove
//! around the person, so it opens on that (the Agent button up close), then
//! asks what they will make, how much they have edited, the one editor they
//! are switching from (its window beside the list) and what they love about
//! it (its strengths as chips, and the Agent panel's
//! composer for their own words). Send shows a check forming in the
//! generation dots with the plan beside it, and setup carries on with the
//! agent's button in the window's corner to come back to it. The section
//! has its own violet field and accent.
//!
//! The request goes to a new Agent thread as soon as Powermove opens, carrying
//! every answer; the agent builds the mash as an interface mod (theme,
//! chrome, control styles, workspace and keys) that Settings › Mods &
//! Extensions turns off.
use pm_services::surface_backing::onboarding::Step as Onboard;
use pm_shell::welcome::{
    AgentButton, Button, Chip, ChipGroup, Choice, Frame, MenuRow, Request, Sent, TaskState, Tasks,
};
use std::collections::BTreeMap;

/// An editor someone may be switching from: its id, name, the short name
/// its strengths go by ("Resolve’s page bar"), those strengths (its chips,
/// how it works and where things are in it, never its look; the first two
/// stand for it when none is picked) and its mark.
pub(crate) struct Editor {
    pub id: &'static str,
    pub name: &'static str,
    pub short: &'static str,
    pub strengths: &'static [&'static str],
    /// The editor's own icon (`app:<file name>|<bundle id>|<symbol>`): the
    /// installed app's, else the copy in `pm-shell`'s `assets/editors`, else
    /// its symbol.
    pub mark: &'static str,
}
pub(crate) const EDITORS: [Editor; 5] = [
    Editor {
        id: "davinci-resolve",
        name: "DaVinci Resolve",
        short: "Resolve",
        strengths: &[
            "Page bar",
            "Media Pool",
            "Track timeline",
            "Inspector",
            "Color page",
            "Keyboard shortcuts",
        ],
        mark: "app:DaVinci Resolve|com.blackmagic-design.DaVinciResolve|slider.horizontal.3",
    },
    Editor {
        id: "after-effects",
        name: "After Effects",
        short: "AE",
        strengths: &[
            "Switch columns",
            "Motion shortcuts",
            "Layers timeline",
            "Effect Controls",
            "Pre-compose",
            "Graph Editor",
        ],
        mark: "app:Adobe After Effects|com.adobe.AfterEffects|square.stack.3d.up",
    },
    Editor {
        id: "premiere-pro",
        name: "Premiere Pro",
        short: "Premiere",
        strengths: &[
            "Track timeline",
            "Classic panels",
            "Workspace tabs",
            "Effect Controls",
            "Ripple edits",
            "Keyboard shortcuts",
        ],
        mark: "app:Adobe Premiere Pro|com.adobe.PremierePro|film",
    },
    Editor {
        id: "final-cut-pro",
        name: "Final Cut Pro",
        short: "Final Cut",
        strengths: &[
            "Magnetic timeline",
            "Compact toolbar",
            "Libraries sidebar",
            "Skimming",
            "Inspector",
            "Keyboard shortcuts",
        ],
        mark: "app:Final Cut Pro|com.apple.FinalCut|play.rectangle",
    },
    Editor {
        id: "capcut",
        name: "CapCut",
        short: "CapCut",
        strengths: &[
            "Big preview",
            "Simple toolbar",
            "Auto captions",
            "Quick split",
            "Vertical canvas",
        ],
        mark: "app:CapCut|com.lemon.lvoverseas|scissors",
    },
];
fn editor(id: &str) -> Option<&'static Editor> {
    EDITORS.iter().find(|e| e.id == id)
}

/// What someone may make with Powermove: its id, label, symbol, and how the
/// request words it.
pub(crate) const PURPOSES: [(&str, &str, &str, &str); 8] = [
    ("youtube", "YouTube videos", "play.rectangle", "YouTube videos"),
    ("short-form", "Short-form social", "rectangle.portrait", "short-form social"),
    ("motion", "Motion graphics & titles", "sparkles", "motion graphics and titles"),
    ("ads", "Ads & brand work", "megaphone", "ads and brand work"),
    ("film", "Film & documentary", "film", "film and documentary"),
    ("podcasts", "Podcasts & interviews", "mic", "podcasts and interviews"),
    ("tutorials", "Tutorials & screen recordings", "display", "tutorials and screen recordings"),
    ("3d", "3D & VFX", "cube", "3D and VFX"),
];
/// How much someone has edited: its id, label, and the request's sentence.
/// How someone who edits for real wants to work: id, label, its line, and
/// what the request says.
pub(crate) const CONTROLS: [(&str, &str, &str, &str); 3] = [
    (
        "agent",
        "Let the agent do most of it",
        "Ask for what you want; it does the editing.",
        "I want the agent to handle most of the work.",
    ),
    (
        "both",
        "Both",
        "Hand off what you like, do the rest yourself.",
        "I want both: the agent doing the work I hand it, and every tool close at hand.",
    ),
    (
        "control",
        "Maximum control",
        "Every tool and key at hand; the agent when you call it.",
        "I want maximum control: every tool and key at hand, the agent only when I call it.",
    ),
];
pub(crate) const LEVELS: [(&str, &str, &str); 4] = [
    ("new", "New to editing", "I’m new to editing."),
    ("some", "A few projects", "I’ve edited a few projects."),
    ("regular", "I edit regularly", "I edit regularly."),
    ("pro", "It’s my job", "Editing is my job."),
];

/// A model the mash may run on: `provider:model` (the model empty for the
/// provider's own default), its name, the harness, and the provider's mark.
pub(crate) struct Model {
    pub id: &'static str,
    pub label: &'static str,
    pub mark: &'static str,
    /// The primary while it can't run ("Connect Claude").
    pub connect: &'static str,
    /// Its reasoning levels, as its harness lists them, and the one it
    /// runs at unless another is picked. None for Aero's Auto.
    pub efforts: &'static [&'static str],
    pub default_effort: &'static str,
}
/// Claude 5-family models' levels (`pm_agents::keys::claude_efforts`).
const CLAUDE_EFFORTS: &[&str] = &["low", "medium", "high", "xhigh", "max"];
pub(crate) const MODELS: [Model; 4] = [
    Model {
        id: "aero:",
        label: "Aero",
        mark: "powermove",
        connect: "Sign In to Powermove",
        efforts: &[],
        default_effort: "",
    },
    Model {
        id: "claude:opus",
        label: "Opus",
        mark: "provider.claude",
        connect: "Connect Claude",
        efforts: CLAUDE_EFFORTS,
        default_effort: "high",
    },
    Model {
        id: "claude:sonnet",
        label: "Sonnet",
        mark: "provider.claude",
        connect: "Connect Claude",
        efforts: CLAUDE_EFFORTS,
        default_effort: "high",
    },
    Model {
        // Codex's own default: the newest model the plan has.
        id: "chatgpt:",
        label: "ChatGPT",
        mark: "provider.chatgpt",
        connect: "Connect ChatGPT",
        efforts: &["low", "medium", "high", "xhigh"],
        default_effort: "medium",
    },
];
/// A level's name, as the Agent panel's pill words it.
pub(crate) fn effort_label(id: &str) -> String {
    match id {
        "xhigh" => "Extra high".into(),
        other => {
            let mut c = other.chars();
            c.next().map_or_else(String::new, |f| f.to_uppercase().collect::<String>() + c.as_str())
        }
    }
}
/// `provider:model` split; an empty model is the provider's default.
pub(crate) fn split(id: &str) -> (&str, &str) {
    id.split_once(':').unwrap_or((id, ""))
}

/// The section's answers so far: what they will make, how much they have
/// edited, the one editor picked, the strengths picked
/// among them, the model, and their own words.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Mash {
    pub purposes: Vec<String>,
    pub level: Option<String>,
    pub editors: Vec<String>,
    /// Picked strengths, `<editor>:<index>`.
    pub chips: Vec<String>,
    pub model: Option<String>,
    /// The reasoning level picked in the composer's pill (kept while the
    /// model takes it).
    pub effort: Option<String>,
    /// What the person typed (and the chips added) in the composer.
    pub edited: Option<String>,
    /// Bumped whenever the composer's text is written for the person (a
    /// chip), so the field takes it even mid-edit.
    pub revision: u64,
    /// Send was pressed: the request goes when Powermove opens.
    pub sent: bool,
    /// The step the person left for the agent's progress (its corner
    /// button): Continue Setup goes back there.
    pub resume: Option<Onboard>,
    /// The section step Skip was pressed on: Back from past the section
    /// returns there.
    pub skipped: Option<Onboard>,
    /// How they want to work (`CONTROLS`), asked of those who edit regularly
    /// or for a living.
    pub control: Option<String>,
    /// On "How much have you edited?", its second question (`control`).
    pub asking_control: bool,
    /// The agent's thread on the request, once a window has started it.
    pub feed: Option<pm_builtins::InterfaceFeed>,
    /// That window's Agent panel, as it draws now.
    pub live: Option<pm_shell::welcome::LiveImage>,
}
impl Mash {
    /// The one editor they are switching from: picking another replaces it
    /// (and its strengths), picking it again changes nothing.
    pub(crate) fn pick(&mut self, id: &str) {
        if editor(id).is_none() || self.editors.first().map(String::as_str) == Some(id) {
            return;
        }
        self.editors = vec![id.to_owned()];
        self.chips.clear();
        self.rewrite();
        // A new editor: the request waits to be sent again.
        self.sent = false;
        self.resume = None;
    }
    pub(crate) fn toggle_purpose(&mut self, id: &str) {
        if !PURPOSES.iter().any(|p| p.0 == id) {
            return;
        }
        if let Some(at) = self.purposes.iter().position(|p| p == id) {
            self.purposes.remove(at);
        } else {
            self.purposes.push(id.to_owned());
        }
        self.rewrite();
        self.sent = false;
    }
    pub(crate) fn set_level(&mut self, id: &str) {
        if LEVELS.iter().any(|l| l.0 == id) {
            self.level = Some(id.to_owned());
            if !self.edits_for_real() {
                self.control = None;
            }
            self.rewrite();
            self.sent = false;
        }
    }
    /// An answer changed: the composer's prompt is written again from the
    /// answers (what was typed into the old one goes with it).
    fn rewrite(&mut self) {
        self.edited = None;
        self.revision += 1;
    }
    /// Edits regularly or for a living: asked how they want to work.
    pub(crate) fn edits_for_real(&self) -> bool {
        matches!(self.level.as_deref(), Some("regular" | "pro"))
    }
    pub(crate) fn set_control(&mut self, id: &str) {
        if CONTROLS.iter().any(|c| c.0 == id) {
            self.control = Some(id.to_owned());
            self.rewrite();
            self.sent = false;
        }
    }
    /// New to editing: there is no editor to switch from.
    pub(crate) fn new_to_editing(&self) -> bool {
        self.level.as_deref() == Some("new")
    }
    /// A strength's chip: picked, its words go into the composer (and out
    /// again when it is unpicked).
    pub(crate) fn toggle_chip(&mut self, id: &str) {
        let Some(phrase) = chip_phrase(id) else { return };
        if !self.editors.iter().any(|e| id.starts_with(&format!("{e}:"))) {
            return;
        }
        // The prompt as written from the answers: the chip changes the
        // strengths it names.
        if self.edited.is_none() {
            match self.chips.iter().position(|c| c == id) {
                Some(at) => {
                    self.chips.remove(at);
                }
                None => self.chips.push(id.to_owned()),
            }
            self.revision += 1;
            return;
        }
        let words = self.edited.clone().unwrap_or_default();
        let words = if let Some(at) = self.chips.iter().position(|c| c == id) {
            self.chips.remove(at);
            remove_phrase(&words, &phrase)
        } else {
            self.chips.push(id.to_owned());
            match words.trim_end() {
                "" => phrase,
                rest => format!("{}, {phrase}", rest.trim_end_matches([',', ' '])),
            }
        };
        self.edited = Some(words);
        self.revision += 1;
    }
    /// The model shown chosen: the person's pick, else the agent chosen on
    /// the step before (its strongest model).
    pub(crate) fn model_for(&self, agent: &str) -> String {
        if let Some(model) = &self.model {
            return model.clone();
        }
        MODELS
            .iter()
            .find(|m| split(m.id).0 == agent)
            .unwrap_or(&MODELS[0])
            .id
            .to_owned()
    }
    /// The level the chosen model runs at: the one picked when it takes
    /// it, else its default ("" for a model with none).
    pub(crate) fn effort_for(&self, agent: &str) -> String {
        let m = model(&self.model_for(agent));
        match &self.effort {
            Some(e) if m.efforts.contains(&e.as_str()) => e.clone(),
            _ => m.default_effort.to_owned(),
        }
    }
    /// What the composer holds: the prompt the agent gets, written from
    /// the answers until the person changes it.
    pub(crate) fn words(&self) -> String {
        self.edited.clone().unwrap_or_else(|| written(self))
    }
    /// The request the agent gets: the composer's prompt, as it stands.
    pub(crate) fn request(&self) -> String {
        self.words().trim().to_owned()
    }
    /// Something to send: an answer to build on.
    pub(crate) fn has_answers(&self) -> bool {
        !self.editors.is_empty() || !self.purposes.is_empty() || !self.words().trim().is_empty()
    }
}

/// A chip's words in the composer: "Resolve’s page bar".
fn chip_phrase(id: &str) -> Option<String> {
    let (editor_id, index) = id.split_once(':')?;
    let e = editor(editor_id)?;
    let strength = e.strengths.get(index.parse::<usize>().ok()?)?;
    Some(format!("{}’s {}", e.short, strength.to_lowercase()))
}
/// The words without one chip's phrase, and the comma that joined it.
fn remove_phrase(words: &str, phrase: &str) -> String {
    let parts: Vec<&str> = words.split(", ").filter(|p| p.trim() != phrase).collect();
    parts.join(", ")
}

/// Names in a sentence: "A", "A and B", "A, B and C".
fn sentence(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// The section's answers in words, ahead of the person's own: "I make
/// YouTube videos and short-form social. Editing is my job. I’m switching
/// from DaVinci Resolve (page bar, media pool) and After Effects (switch
/// columns, motion shortcuts). Fit Powermove’s interface to how I work."
pub(crate) fn written(mash: &Mash) -> String {
    let mut out: Vec<String> = vec![];
    let made: Vec<String> = mash
        .purposes
        .iter()
        .filter_map(|id| PURPOSES.iter().find(|p| p.0 == id))
        .map(|p| p.3.to_owned())
        .collect();
    if !made.is_empty() {
        out.push(format!("I make {}.", sentence(&made)));
    }
    if let Some(level) = mash.level.as_deref().and_then(|id| LEVELS.iter().find(|l| l.0 == id)) {
        out.push(level.2.to_owned());
    }
    if let Some(control) = mash.control.as_deref().and_then(|id| CONTROLS.iter().find(|c| c.0 == id)) {
        out.push(control.3.to_owned());
    }
    let editors: Vec<String> = mash
        .editors
        .iter()
        .filter_map(|id| editor(id))
        .map(|e| {
            let picked: Vec<String> = (0..e.strengths.len())
                .filter(|i| mash.chips.contains(&format!("{}:{i}", e.id)))
                .map(|i| e.strengths[i].to_lowercase())
                .collect();
            // None picked: its first two stand for it.
            let strengths = if picked.is_empty() {
                e.strengths.iter().take(2).map(|s| s.to_lowercase()).collect::<Vec<_>>()
            } else {
                picked
            };
            format!("{} ({})", e.name, strengths.join(", "))
        })
        .collect();
    if !editors.is_empty() {
        out.push(format!("I’m switching from {}.", sentence(&editors)));
    }
    if out.is_empty() {
        return String::new();
    }
    out.push("Fit Powermove’s interface to how I work.".into());
    out.join(" ")
}

/// The plan the request asks the agent for, a task a row: reading what is
/// there, each editor's strengths, what the person makes, their own words,
/// then checking the result. Queued until the agent starts (as Powermove
/// opens).
pub(crate) fn plan(mash: &Mash) -> Vec<(String, TaskState)> {
    let mut items = vec!["Read the layout, toolbar and timeline".to_owned()];
    for e in mash.editors.iter().filter_map(|id| editor(id)) {
        let picked: Vec<&str> = (0..e.strengths.len())
            .filter(|i| mash.chips.contains(&format!("{}:{i}", e.id)))
            .map(|i| e.strengths[i])
            .collect();
        let strengths = if picked.is_empty() { e.strengths[..2].to_vec() } else { picked };
        for strength in strengths {
            items.push(format!("{strength}, from {}", e.name));
        }
    }
    if mash.purposes.iter().any(|p| p == "short-form") {
        items.push("9:16 and 16:9 canvas presets".into());
    }
    if mash.purposes.iter().any(|p| p == "motion") {
        items.push("The layer timeline first".into());
    }
    if mash.new_to_editing() {
        items.push("Keep the essentials up front".into());
    }
    items.push("Check it before and after".into());
    items.into_iter().map(|t| (t, TaskState::Queued)).collect()
}

/// The chosen model's row.
fn model(id: &str) -> &'static Model {
    MODELS.iter().find(|m| m.id == id).unwrap_or(&MODELS[0])
}

/// "Your interface · 2 of 5": where a question sits in the section.
fn eyebrow(n: Option<usize>) -> Option<String> {
    Some(match n {
        Some(n) => format!("Your interface · {n} of 5"),
        None => "Your interface".into(),
    })
}

/// The section's first screen: what the agent will do with the answers,
/// the questions ahead, and the editor's Agent button up close.
pub(crate) fn intro_frame(outline: pm_shell::welcome::Outline) -> Frame {
    Frame {
        surface: "S109-interface".into(),
        back: Some("Back to Agent Choice".into()),
        eyebrow: eyebrow(None),
        title: "Made for how you work".into(),
        line: "Your agent builds Powermove around you.\nFirst, a few quick questions.".into(),
        outline: Some(outline),
        section: true,
        numbered: vec![
            "What you’ll make".into(),
            "How much you’ve edited".into(),
            "The editor you know".into(),
            "What you love about it".into(),
        ],
        preview: Some("agent-closeup".into()),
        buttons: vec![Button::new("continue", "Start"), Button::new("skip", "Skip")],
        default: Some("continue".into()),
        ..Frame::default()
    }
}

/// "What will you make?": checkboxes, labels only.
pub(crate) fn purpose_frame(mash: &Mash, outline: pm_shell::welcome::Outline) -> Frame {
    Frame {
        surface: "S109-purpose".into(),
        back: Some("Back".into()),
        eyebrow: eyebrow(Some(1)),
        title: "What will you make?".into(),
        line: "Pick all that apply.".into(),
        outline: Some(outline),
        section: true,
        choices: PURPOSES
            .iter()
            .map(|(id, label, mark, _)| Choice {
                id: (*id).into(),
                label: (*label).into(),
                mark: Some((*mark).into()),
                ..Choice::default()
            })
            .collect(),
        multi: true,
        picks: mash.purposes.clone(),
        preview: Some("welcome".into()),
        buttons: vec![
            Button {
                enabled: !mash.purposes.is_empty(),
                ..Button::new("continue", "Continue")
            },
            Button::new("skip", "Skip"),
        ],
        default: Some("continue".into()),
        ..Frame::default()
    }
}

/// "How much have you edited?": one of four.
pub(crate) fn expertise_frame(mash: &Mash, outline: pm_shell::welcome::Outline) -> Frame {
    if mash.asking_control {
        return control_frame(mash, outline);
    }
    Frame {
        surface: "S109-expertise".into(),
        back: Some("Back".into()),
        eyebrow: eyebrow(Some(2)),
        title: "How much have you edited?".into(),
        outline: Some(outline),
        section: true,
        choices: LEVELS
            .iter()
            .map(|(id, label, _)| Choice {
                id: (*id).into(),
                label: (*label).into(),
                ..Choice::default()
            })
            .collect(),
        chosen: mash.level.clone(),
        preview: Some("welcome".into()),
        buttons: vec![
            Button {
                enabled: mash.level.is_some(),
                ..Button::new("continue", "Continue")
            },
            Button::new("skip", "Skip"),
        ],
        default: Some("continue".into()),
        ..Frame::default()
    }
}

/// "How do you want to work?", for those who edit regularly or for a living:
/// the agent doing most of it, maximum control, or both.
fn control_frame(mash: &Mash, outline: pm_shell::welcome::Outline) -> Frame {
    Frame {
        surface: "S109-control".into(),
        back: Some("Back".into()),
        eyebrow: eyebrow(Some(2)),
        title: "How do you want to work?".into(),
        line: "Powermove's agent can do the editing, or stay out of your way.".into(),
        outline: Some(outline),
        section: true,
        choices: CONTROLS
            .iter()
            .map(|(id, label, detail, _)| Choice {
                id: (*id).into(),
                label: (*label).into(),
                detail: Some((*detail).into()),
                ..Choice::default()
            })
            .collect(),
        chosen: mash.control.clone(),
        preview: Some("welcome".into()),
        buttons: vec![
            Button {
                enabled: mash.control.is_some(),
                ..Button::new("continue", "Continue")
            },
            Button::new("skip", "Skip"),
        ],
        default: Some("continue".into()),
        ..Frame::default()
    }
}

/// "Switching from?": one editor, its macOS window beside the list.
pub(crate) fn switch_frame(mash: &Mash, outline: pm_shell::welcome::Outline) -> Frame {
    Frame {
        surface: "S109-switch".into(),
        back: Some("Back".into()),
        eyebrow: eyebrow(Some(3)),
        title: "Switching from?".into(),
        outline: Some(outline),
        section: true,
        choices: EDITORS
            .iter()
            .map(|e| Choice {
                id: e.id.into(),
                label: e.name.into(),
                mark: Some(e.mark.into()),
                ..Choice::default()
            })
            .collect(),
        chosen: mash.editors.first().cloned(),
        preview: Some(match mash.editors.first() {
            None => "welcome".into(),
            Some(id) => format!("stack:{id}"),
        }),
        buttons: vec![
            Button {
                enabled: !mash.editors.is_empty(),
                ..Button::new("continue", "Continue")
            },
            Button::new("skip", "Skip"),
        ],
        default: Some("continue".into()),
        ..Frame::default()
    }
}

/// "What do you love about them?" ("…it?" for one editor; "Anything it
/// should know?" with none): each editor's strengths as chips, and the
/// Agent panel's composer alone on the other half for their own words; its
/// Send sends. Once sent: a check forming in the generation dots there, and
/// the plan beside it, with Continue Setup and Edit Request.
pub(crate) fn mashup_frame(
    mash: &Mash,
    agent: &str,
    accounts: &BTreeMap<String, String>,
    aero_ready: bool,
    outline: pm_shell::welcome::Outline,
) -> Frame {
    let chosen = mash.model_for(agent);
    let picked = model(&chosen);
    // The agent does the mash, so the model must be able to run: Aero on a
    // Powermove plan, or a signed-in Claude or ChatGPT account.
    let connected = |provider: &str| match provider {
        "aero" => aero_ready,
        p => accounts.contains_key(p),
    };
    let provider = split(&chosen).0;
    // A sign-in out in the browser takes the code its page may show.
    let in_browser = accounts.get(provider).is_some_and(|line| line == crate::first_run::IN_BROWSER);
    let ready = connected(provider) && !in_browser;
    let effort = mash.effort_for(agent);
    let sendable = ready && mash.has_answers();
    let examples: Vec<String> = mash
        .editors
        .iter()
        .filter_map(|id| editor(id))
        .take(2)
        .map(|e| format!("{}’s {}", e.short, e.strengths[0].to_lowercase()))
        .collect();
    let request = Request {
        title: "Message your agent".into(),
        text: mash.words(),
        revision: mash.revision,
        model: picked.label.into(),
        mark: Some(picked.mark.into()),
        models: MODELS
            .iter()
            .map(|m| MenuRow {
                action: format!("choose:{}", m.id),
                label: m.label.into(),
                mark: Some(m.mark.into()),
                checked: m.id == chosen,
            })
            .collect(),
        can_send: sendable,
        placeholder: if examples.is_empty() {
            "Say what you want it to feel like…".into()
        } else {
            format!("e.g. {}…", examples.join(", "))
        },
        effort: (!effort.is_empty()).then(|| effort_label(&effort)),
        efforts: picked
            .efforts
            .iter()
            .map(|e| MenuRow {
                action: format!("effort:{e}"),
                label: effort_label(e),
                mark: None,
                checked: *e == effort,
            })
            .collect(),
        sent: mash.sent.then(|| Sent {
            feed: mash
                .feed
                .iter()
                .flat_map(|f| f.steps.iter())
                .map(|s| pm_shell::welcome::FeedLine {
                    kind: s.kind.clone(),
                    text: s.text.clone(),
                    running: s.running,
                })
                .collect(),
            working: mash.feed.as_ref().is_none_or(|f| f.working),
            live: mash.live.clone(),
            preview: "welcome".into(),
            status: format!("{} is building your interface", picked.label),
            check: true,
        }),
    };
    if mash.sent {
        let items = plan(mash);
        let done = items.iter().filter(|(_, s)| *s == TaskState::Done).count();
        return Frame {
            surface: "S109-mash".into(),
            back: Some("Back".into()),
            eyebrow: eyebrow(Some(5)),
            title: "Your agent is on it".into(),
            outline: Some(outline),
            line: "Keep setting up. You’ll see it when Powermove opens.".into(),
            section: true,
            tasks: Some(Tasks {
                title: format!("{}’s plan · {done} of {}", picked.label, items.len()),
                items,
            }),
            request: Some(request),
            buttons: vec![
                Button::new("continue", "Continue Setup"),
                Button::new("edit", "Edit Request"),
            ],
            default: Some("continue".into()),
            ..Frame::default()
        };
    }
    let title = match mash.editors.len() {
        0 => "Any finishing touches?",
        _ => "What do you love about it?",
    };
    Frame {
        surface: "S109-mash".into(),
        back: Some("Back".into()),
        eyebrow: eyebrow(Some(4)),
        title: title.into(),
        outline: Some(outline),
        line: if mash.editors.is_empty() {
            String::new()
        } else {
            "Tap what you’d keep, or change the prompt.".into()
        },
        section: true,
        chips: mash
            .editors
            .iter()
            .filter_map(|id| editor(id))
            .map(|e| ChipGroup {
                mark: Some(e.mark.into()),
                chips: e
                    .strengths
                    .iter()
                    .enumerate()
                    .map(|(i, label)| {
                        let id = format!("{}:{i}", e.id);
                        Chip {
                            picked: mash.chips.contains(&id),
                            id,
                            label: (*label).into(),
                        }
                    })
                    .collect(),
            })
            .collect(),
        // A prompt to send: Send is the primary (as the composer's square
        // is), Skip the link under it; nothing to send, Skip alone. Not
        // connected yet: the primary connects the chosen model's provider
        // first (its row's Connect).
        buttons: if !ready {
            vec![
                Button::new(
                    &format!("pill:{chosen}"),
                    if in_browser { "Enter Code…" } else { picked.connect },
                ),
                Button::new("skip", "Skip"),
            ]
        } else if sendable {
            vec![Button::new("send", "Send"), Button::new("skip", "Skip")]
        } else {
            vec![Button::new("skip", "Skip")]
        },
        request: Some(request),
        default: Some(match (ready, sendable) {
            (false, _) => format!("pill:{chosen}"),
            (true, true) => "send".into(),
            (true, false) => "skip".into(),
        }),
        ..Frame::default()
    }
}

/// The chosen model can run the request now: Aero on a Powermove plan, or a
/// signed-in Claude or ChatGPT account.
pub(crate) fn can_run(
    mash: &Mash,
    agent: &str,
    accounts: &BTreeMap<String, String>,
    aero_ready: bool,
) -> bool {
    match split(&mash.model_for(agent)).0 {
        "aero" => aero_ready,
        provider => accounts
            .get(provider)
            .is_some_and(|line| line != crate::first_run::IN_BROWSER),
    }
}

/// The agent's button on the steps after a sent request: its mark and
/// "Your interface", back to the plan.
pub(crate) fn agent_button(mash: &Mash, step: Onboard) -> Option<AgentButton> {
    (mash.sent && matches!(step, Onboard::Transcription | Onboard::Workspace)).then(|| {
        let steps: Vec<String> = plan(mash).into_iter().map(|(title, _)| title).collect();
        AgentButton {
            label: format!("Your interface · {} tasks", steps.len()),
            text: Some("Your interface".into()),
            steps,
        }
    })
}

/// What the completion record keeps of a sent mash, and what the editor
/// that opens next sends (`firstRunInterfaceMash`).
pub(crate) fn record(mash: &Mash, agent: &str) -> Option<serde_json::Value> {
    if !mash.sent || !mash.has_answers() {
        return None;
    }
    let model = mash.model_for(agent);
    let (provider, model) = split(&model);
    Some(serde_json::json!({
        "editors": mash.editors,
        "purposes": mash.purposes,
        "level": mash.level,
        "control": mash.control,
        "strengths": mash.chips,
        "provider": provider,
        "model": model,
        "effort": mash.effort_for(agent),
        "prompt": mash.request(),
    }))
}

thread_local! {
    /// The mash sent on onboarding that no editor has taken yet.
    static REQUEST: std::cell::RefCell<Option<serde_json::Value>> = const { std::cell::RefCell::new(None) };
}
/// The library opened after onboarding: the mash sent, if any.
pub(crate) fn note_request(request: Option<serde_json::Value>) {
    REQUEST.with(|r| *r.borrow_mut() = request);
}
/// The first-run mash, taken once.
pub fn take_request() -> Option<serde_json::Value> {
    REQUEST.with(|r| r.borrow_mut().take())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn outline() -> pm_shell::welcome::Outline {
        pm_shell::welcome::Outline::default()
    }

    #[test]
    fn the_request_carries_every_answer_then_their_words() {
        let mut mash = Mash::default();
        assert_eq!(written(&mash), "");
        mash.toggle_purpose("youtube");
        mash.toggle_purpose("short-form");
        mash.set_level("pro");
        mash.pick("davinci-resolve");
        assert_eq!(
            mash.request(),
            "I make YouTube videos and short-form social. Editing is my job. I’m switching \
             from DaVinci Resolve (page bar, media pool). Fit Powermove’s interface to how I \
             work."
        );
        // The composer holds that prompt; picked strengths narrow the
        // editor's in it.
        assert_eq!(mash.words(), mash.request());
        mash.toggle_chip("davinci-resolve:0");
        mash.toggle_chip("davinci-resolve:2");
        assert!(mash.words().contains("DaVinci Resolve (page bar, "), "{}", mash.words());
        mash.toggle_chip("davinci-resolve:2");
        assert!(mash.request().contains("DaVinci Resolve (page bar)"));
        // Typed over, it is theirs: a chip adds its words to the end…
        mash.edited = Some("Keep it simple.".into());
        mash.toggle_chip("davinci-resolve:1");
        assert_eq!(mash.request(), "Keep it simple., Resolve’s media pool");
        // …and a changed answer writes the prompt again.
        mash.set_level("some");
        assert!(mash.request().starts_with("I make YouTube videos"));
        // A chip of an editor not picked does nothing.
        let chips = mash.chips.clone();
        mash.toggle_chip("blender:0");
        assert_eq!(mash.chips, chips);
        // One editor: another replaces it and its strengths.
        mash.pick("after-effects");
        assert_eq!(mash.editors, vec!["after-effects".to_owned()]);
        assert!(mash.chips.is_empty());
    }

    #[test]
    fn the_section_has_its_field_and_asks_in_order() {
        let mut mash = Mash::default();
        let intro = intro_frame(outline());
        assert!(intro.section);
        assert_eq!(intro.numbered.len(), 4);
        assert_eq!(intro.preview.as_deref(), Some("agent-closeup"));
        let purpose = purpose_frame(&mash, outline());
        assert!(purpose.multi && !purpose.buttons[0].enabled);
        assert_eq!(purpose.eyebrow.as_deref(), Some("Your interface · 1 of 5"));
        mash.set_level("regular");
        let level = expertise_frame(&mash, outline());
        assert_eq!(level.chosen.as_deref(), Some("regular"));
        assert!(level.line.is_empty(), "no subtitle");
        let switch = switch_frame(&mash, outline());
        assert!(switch.line.is_empty(), "no subtitle");
        assert_eq!(switch.preview.as_deref(), Some("welcome"));
        assert!(!switch.multi, "one editor");
        mash.pick("davinci-resolve");
        mash.pick("final-cut-pro");
        let switch = switch_frame(&mash, outline());
        assert_eq!(switch.chosen.as_deref(), Some("final-cut-pro"));
        assert_eq!(switch.preview.as_deref(), Some("stack:final-cut-pro"));
    }

    #[test]
    fn a_sent_request_shows_its_plan_and_the_later_steps_show_the_agent() {
        let mut mash = Mash::default();
        mash.pick("after-effects");
        let none = BTreeMap::new();
        let frame = mashup_frame(&mash, "claude", &none, false, outline());
        assert_eq!(frame.default.as_deref(), Some("pill:claude:opus"));
        assert_eq!(frame.buttons[0].label, "Connect Claude");
        assert!(!frame.request.as_ref().unwrap().can_send);
        assert_eq!(frame.title, "What do you love about it?");
        assert_eq!(frame.chips.len(), 1);
        assert_eq!(frame.chips[0].chips[0].label, "Switch columns");
        let connected =
            BTreeMap::from([("claude".to_owned(), "Connected · ana@example.com".to_owned())]);
        let frame = mashup_frame(&mash, "claude", &connected, false, outline());
        let request = frame.request.clone().unwrap();
        assert!(request.can_send, "Opus can run");
        assert_eq!(request.text, mash.request(), "the composer holds the prompt sent");
        assert!(request.text.contains("After Effects"));
        assert_eq!(frame.default.as_deref(), Some("send"), "a prompt to send: Send");
        assert_eq!(frame.buttons[0].label, "Send");
        assert!(agent_button(&mash, Onboard::Transcription).is_none());
        mash.sent = true;
        let frame = mashup_frame(&mash, "claude", &connected, false, outline());
        let sent = frame.request.unwrap().sent.unwrap();
        assert!(sent.check, "a check forms, not the old editor");
        let tasks = frame.tasks.unwrap();
        assert!(tasks.title.starts_with("Opus’s plan · 0 of"));
        assert!(tasks.items.iter().any(|(t, _)| t == "Switch columns, from After Effects"));
        assert!(tasks.items.iter().all(|(_, s)| *s == TaskState::Queued));
        assert!(agent_button(&mash, Onboard::Transcription).is_some());
        assert!(agent_button(&mash, Onboard::Workspace).is_some());
        assert!(agent_button(&mash, Onboard::Mashup).is_none());
    }

    #[test]
    fn new_to_editing_asks_for_their_words_alone() {
        let mut mash = Mash::default();
        mash.toggle_purpose("short-form");
        mash.set_level("new");
        assert!(mash.new_to_editing());
        let frame = mashup_frame(&mash, "aero", &BTreeMap::new(), true, outline());
        assert_eq!(frame.title, "Any finishing touches?");
        assert!(frame.chips.is_empty());
        assert!(frame.request.unwrap().can_send, "what they make is enough");
        assert!(plan(&mash).iter().any(|(t, _)| t == "9:16 and 16:9 canvas presets"));
        assert!(plan(&mash).iter().any(|(t, _)| t == "Keep the essentials up front"));
    }

    #[test]
    fn the_model_follows_the_agent_until_one_is_picked() {
        let mut mash = Mash::default();
        assert_eq!(mash.model_for("claude"), "claude:opus");
        assert_eq!(mash.model_for("chatgpt"), "chatgpt:");
        assert_eq!(mash.model_for("compatible"), "aero:");
        mash.model = Some("claude:sonnet".into());
        assert_eq!(mash.model_for("aero"), "claude:sonnet");
    }

    #[test]
    fn only_a_sent_mash_with_answers_is_recorded() {
        let mut mash = Mash::default();
        mash.pick("premiere-pro");
        mash.toggle_purpose("film");
        assert!(record(&mash, "aero").is_none());
        mash.sent = true;
        let r = record(&mash, "claude").unwrap();
        assert_eq!(r["provider"], "claude");
        assert_eq!(r["model"], "opus");
        assert_eq!(r["editors"][0], "premiere-pro");
        assert_eq!(r["purposes"][0], "film");
        assert!(r["prompt"].as_str().unwrap().contains("Premiere Pro"));
        // ChatGPT names no model: Codex's own default, at a level it takes.
        let r = record(&mash, "chatgpt").unwrap();
        assert_eq!((&r["provider"], &r["model"], &r["effort"]), (&"chatgpt".into(), &"".into(), &"medium".into()));
    }
}
