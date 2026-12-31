//! S107–S110. Source: main/onboarding, onboarding/welcome, workspace-import.
use super::{Ticket, invalid, ticket, unavailable};
use crate::Result;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Timeline {
    #[default]
    Layers,
    Tracks,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Agent {
    pub provider: String,
    pub model: String,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    pub timeline: Timeline,
    pub agent: Option<Agent>,
    pub import_after_effects: bool,
    /// Exact authored choices, including future keys, retained in completion record.
    pub raw: Value,
}
impl Choice {
    pub fn parse(raw: Value) -> Result<Self> {
        if !raw.is_object() {
            return Err(invalid("onboarding choice must be an object"));
        }
        let timeline = match raw.get("timelineMode").and_then(Value::as_str) {
            None if raw.get("timelineMode").is_none() => Timeline::Layers,
            Some("layers") => Timeline::Layers,
            Some("tracks") => Timeline::Tracks,
            _ => return Err(invalid("invalid timeline mode")),
        };
        let import_after_effects = match raw.get("workspaceImport") {
            Some(Value::Null) => false,
            Some(Value::String(s)) if s == "after-effects" => true,
            _ => return Err(invalid("unsupported creative app")),
        };
        let agent = match raw.get("agent") {
            None | Some(Value::Null) => None,
            Some(v) => {
                let agent: Agent = serde_json::from_value(v.clone())?;
                let bytes = agent.model.as_bytes();
                if !["aero", "chatgpt", "claude", "compatible"].contains(&agent.provider.as_str())
                    || bytes.is_empty()
                    || bytes.len() > 120
                    || !bytes[0].is_ascii_alphanumeric()
                    || !bytes
                        .iter()
                        .all(|c| c.is_ascii_alphanumeric() || b"._:/-".contains(c))
                {
                    return Err(invalid("invalid agent choice"));
                }
                Some(agent)
            }
        };
        Ok(Self {
            timeline,
            agent,
            import_after_effects,
            raw,
        })
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// The intro, then "This is Powermove" and the prompt box.
    Animation,
    /// The prompt box again: the interface the person wants.
    Welcome,
    /// The request went to the agent; setup goes on while it works.
    Building,
    /// The Powermove account: sign in or create one (or not now).
    Account,
    Transcription,
    Workspace,
    Starting,
    Complete,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Begin {
    pub ticket: Ticket,
    pub choice: Choice,
}
pub struct Onboarding {
    pub step: Step,
    pub first_run_pending: bool,
    /// An interface was asked for: its step stands between the prompt and
    /// the rest of setup.
    pub asked: bool,
    /// Signed in to Powermove already (from the prompt box's menu): the
    /// account step has nothing to ask.
    pub skip_account: bool,
    active: Option<Begin>,
}
impl Onboarding {
    pub fn new(first_run_pending: bool) -> Self {
        Self {
            step: Step::Animation,
            first_run_pending,
            asked: false,
            skip_account: false,
            active: None,
        }
    }
    /// Animation completion, skip, load failure and watchdog all reach welcome.
    pub fn welcome(&mut self) {
        if self.step == Step::Animation {
            self.step = Step::Welcome;
        }
    }
    /// The request was sent.
    pub fn ask(&mut self) {
        self.asked = true;
        self.step = Step::Building;
    }
    fn after_prompt(&self) -> Step {
        if self.skip_account { Step::Transcription } else { Step::Account }
    }
    pub fn advance(&mut self) -> Result<()> {
        self.step = match self.step {
            Step::Animation | Step::Welcome | Step::Building => self.after_prompt(),
            Step::Account => Step::Transcription,
            Step::Transcription => Step::Workspace,
            _ => return Err(invalid("onboarding cannot advance")),
        };
        Ok(())
    }
    pub fn back(&mut self) -> Result<()> {
        let prompt = if self.asked { Step::Building } else { Step::Welcome };
        self.step = match self.step {
            Step::Building => Step::Welcome,
            Step::Account => prompt,
            Step::Transcription if self.skip_account => prompt,
            Step::Transcription => Step::Account,
            Step::Workspace => Step::Transcription,
            _ => return Err(invalid("onboarding cannot go back")),
        };
        Ok(())
    }
    pub fn begin(&mut self, choice: Choice) -> Result<Begin> {
        if self.step != Step::Workspace || self.active.is_some() {
            return Err(unavailable("onboarding already starting or incomplete"));
        }
        let request = Begin {
            ticket: ticket(),
            choice,
        };
        self.active = Some(request.clone());
        self.step = Step::Starting;
        Ok(request)
    }
}
