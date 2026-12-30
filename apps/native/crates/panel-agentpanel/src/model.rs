//! Thread-scoped model. External work is a fenced effect, not a success-shaped
//! placeholder. Store is supplied by the kernel's storage owner on a worker.
use crate::{
    Error, Result,
    activity::{Rows, Trace},
    composer::{Attachment, Draft},
    input::Catalog,
    questions::{Answers, QuestionDraft, shown_answers},
    view::{Follow, ThreadSummary},
};
use pm_agents::{
    Access, ApprovalMode, Provider,
    persistence::{Store, Threads},
};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    io,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Idle,
    Prompt,
    Running,
    Preview,
    Result,
}
#[derive(Clone, Debug)]
pub struct Run {
    pub id: String,
    pub request_id: String,
    pub started_at: u64,
    pub sequence: u64,
    pub stopping: bool,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub project: String,
    pub thread: String,
    pub run: Option<String>,
}
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    pub provider: Provider,
    pub model: String,
    pub effort: String,
    pub access: Access,
    #[serde(rename = "approvalMode")]
    pub approval: ApprovalMode,
    pub scope: String,
    pub auto_apply_panels: bool,
}
impl Settings {
    fn from_record(v: &Value) -> Self {
        Self {
            provider: match v["provider"].as_str() {
                Some("claude") => Provider::Claude,
                Some("compatible") => Provider::Compatible,
                Some("aero") => Provider::Aero,
                _ => Provider::Chatgpt,
            },
            model: v["model"].as_str().unwrap_or_default().into(),
            effort: v["reasoningEffort"].as_str().unwrap_or_default().into(),
            // A persisted computer grant is intent, never live authority.
            access: match v["access"].as_str() {
                None | Some("project" | "computer") => Access::Project,
                _ => Access::Editor,
            },
            approval: if v["approvalMode"] == "supervised" {
                ApprovalMode::Supervised
            } else {
                ApprovalMode::Auto
            },
            scope: v["scope"].as_str().unwrap_or("workspace").into(),
            auto_apply_panels: v["autoApplyPanels"].as_bool().unwrap_or(true),
        }
    }
}
#[derive(Clone, Debug)]
pub struct Session {
    pub draft: Draft,
    pub(crate) composer_epoch: u64,
    /// Rises each time words are put in the draft for the person (a menu's
    /// choice, their last message, an agent's prompt): an open composer
    /// takes them even while it is being typed in.
    pub(crate) draft_put: u64,
    queued_messages: VecDeque<String>,
    /// The queued message whose words are in the composer for an edit: it
    /// keeps its place in the queue and holds the queue until it is saved.
    pub(crate) editing: Option<String>,
    pub conversation: Rows,
    pub trace: Trace,
    pub run: Option<Run>,
    pub(crate) starting: bool,
    last_run: Option<String>,
    /// The run admitted before `last_run`: the one whose session the latest
    /// may continue, whether or not it left a row in the thread.
    previous_run: Option<String>,
    /// An unacknowledged completion: true for failure; session-local only.
    toolbar_notice: Option<bool>,
    settings_dirty: bool,
    access_dirty: bool,
    /// The thread's record names no provider (a new thread, or one never
    /// set): the host's default provider applies until the person picks one
    /// (`adopt_default_provider`).
    provider_unset: bool,
    /// The person accepted Full access for this thread in this session (its
    /// consent card). Never saved: a restored or new thread asks again. A
    /// run gets computer authority only with it (`launch`'s `Authority`).
    pub computer_consent: bool,
    pub settings: Settings,
    pub catalog: Catalog,
    pub slash: crate::input::SlashMenu,
    pub follow: Follow,
    pub phase: Phase,
    pub applying: bool,
    pub archiving: bool,
    pub activity: String,
    pub progress: Vec<String>,
    /// Since when the live turn's provider has been silent, while the panel
    /// offers Keep Waiting and Restart Turn (a `stall` trace).
    pub stalled: Option<u64>,
    pub plan: Option<Value>,
    pub result: Option<Value>,
    result_message: Option<String>,
    admitted_request: Option<Value>,
    recovery: Option<Value>,
    resume_request: Option<Value>,
    pub stop_error: Option<String>,
    pub disclosures: HashMap<String, bool>,
    pub(crate) questions: HashMap<String, QuestionDraft>,
    pub(crate) next_message: u64,
    /// The live direction last sent: its message, the trace row its sending
    /// sealed, and the trace as it was, for a refusal to take up again.
    steered: Option<Steered>,
}
#[derive(Clone, Debug)]
struct Steered {
    message: String,
    row: String,
    trace: Trace,
}
impl Session {
    /// The run admitted before `current`, the thread's latest, even one
    /// that left no row (a reply only, or a stop before its first step);
    /// for a thread saved before that was kept, the latest run before
    /// `current` that left a message in the thread.
    pub fn previous_run(&self, current: &str) -> Option<&str> {
        if self.last_run.as_deref() == Some(current)
            && let Some(previous) = self.previous_run.as_deref()
        {
            return Some(previous);
        }
        self.conversation
            .values()
            .filter_map(|message| message["runId"].as_str())
            .filter(|run| *run != current)
            .last()
    }
    /// The thread's latest run, live or finished.
    pub fn last_run(&self) -> Option<&str> {
        self.run
            .as_ref()
            .map(|r| r.id.as_str())
            .or(self.last_run.as_deref())
    }
    fn from_record(v: &Value) -> Result<Self> {
        if v.get("provider").is_some_and(|p| {
            !p.is_null()
                && !matches!(
                    p.as_str(),
                    Some("chatgpt" | "claude" | "compatible" | "aero")
                )
        }) {
            return Err(Error::Invalid("unsupported provider record"));
        }
        let files = v["attachments"].as_array().cloned().unwrap_or_default();
        let mut conversation = Rows::default();
        let messages = v["conversation"]
            .as_array()
            .ok_or(Error::Invalid("conversation"))?;
        let mut queued_messages = VecDeque::new();
        for (i, message) in messages.iter().enumerate() {
            let mut message = message.clone();
            if let Some(steps) = message.get_mut("steps").and_then(Value::as_array_mut) {
                for step in steps {
                    if step["kind"] == "question"
                        && step["transport"] == "reply"
                        && step["status"] == "open"
                    {
                        step["status"] = json!("closed");
                    }
                }
            }
            let id = format!("message-{i}");
            if message["role"] == "user" && message["delivery"] == "queued" {
                queued_messages.push_back(id.clone());
            }
            conversation.upsert(id, message)?;
        }
        let mut trace = Trace::default();
        // A restart keeps checkpoints visible but does not invent a live process.
        for step in v["nativeLiveTrace"].as_array().into_iter().flatten() {
            let id = step["id"].as_str().ok_or(Error::Invalid("trace id"))?;
            if trace.rows.get(id).is_some() {
                return Err(Error::Invalid("duplicate trace id"));
            }
            trace.rows.upsert(id.into(), step.clone())?;
        }
        let mut restored_draft = Draft::from_legacy(
            v["composerDraft"]
                .as_str()
                .ok_or(Error::Invalid("composer draft"))?,
            &files,
        )?;
        if let Some(citations) = v["composerCitations"].as_array() {
            restored_draft.set_citations(citations.clone())?;
        }
        let mut s = Self {
            draft: restored_draft,
            composer_epoch: 0,
            draft_put: 0,
            queued_messages,
            editing: None,
            conversation,
            trace,
            run: None,
            starting: false,
            toolbar_notice: None,
            last_run: v["lastRunId"].as_str().map(str::to_owned),
            previous_run: v["previousRunId"].as_str().map(str::to_owned),
            settings_dirty: false,
            access_dirty: false,
            provider_unset: v["provider"].as_str().is_none(),
            computer_consent: false,
            settings: Settings::from_record(v),
            catalog: Catalog::default(),
            slash: crate::input::SlashMenu::default(),
            follow: Follow::default(),
            phase: if messages.is_empty() {
                Phase::Idle
            } else {
                Phase::Prompt
            },
            applying: false,
            archiving: false,
            activity: String::new(),
            progress: vec![],
            stalled: None,
            plan: None,
            result: None,
            result_message: None,
            admitted_request: v.get("nativeRunRequest").filter(|v| v.is_object()).cloned(),
            recovery: (v["lastRunStatus"] == "interrupted").then(|| recovery::notice(v)),
            resume_request: None,
            stop_error: None,
            disclosures: HashMap::new(),
            questions: HashMap::new(),
            next_message: messages.len() as u64,
            steered: None,
        };
        s.trace.seal(v["updatedAt"].as_u64().unwrap_or_default())?;
        s.trace.close_held_questions()?;
        Ok(s)
    }
    fn append(&mut self, value: Value) -> Result<String> {
        let id = format!("message-{}", self.next_message);
        self.next_message += 1;
        self.conversation.upsert(id.clone(), value)?;
        Ok(id)
    }
    /// A question the run is blocked on; the composer's text answers it.
    pub fn needs_answer(&self) -> bool {
        self.trace
            .rows
            .values()
            .any(|row| row["kind"] == "question" && row["status"] == "open")
    }
    pub fn elapsed_ms(&self, now: u64) -> Option<u64> {
        self.run.as_ref().map(|r| now.saturating_sub(r.started_at))
    }
    pub fn composer_disabled(&self) -> bool {
        self.applying || self.archiving
    }
    pub fn composer_epoch(&self) -> u64 {
        self.composer_epoch
    }
    pub fn has_queued_messages(&self) -> bool {
        !self.queued_messages.is_empty()
    }
    /// What the run is doing, whole, for the toolbar and the launcher: the
    /// call in flight ("Running bun test titles"), else the host's own
    /// progress line, else the newest thought's heading or its newest finished
    /// sentence; empty when there is nothing whole to say yet. A line with no
    /// word in it ("…", "**") never stands as the step.
    pub fn live_step(&self) -> String {
        let words = |s: &str| s.chars().any(char::is_alphanumeric);
        let rows: Vec<&Value> = self.trace.rows.values().collect();
        if let Some(tool) = rows
            .iter()
            .rev()
            .find(|r| r["kind"] == "tool" && r["status"] == "running")
        {
            let label = tool["label"].as_str().unwrap_or_default().trim();
            let verb = match label.to_lowercase().as_str() {
                "run" => "Running",
                "edit" => "Editing",
                "read" => "Reading",
                "write" => "Writing",
                "search" => "Searching",
                "search web" => "Searching the web for",
                "list" => "Listing",
                "fetch" => "Fetching",
                _ => label,
            };
            let detail = tool["subjectName"]
                .as_str()
                .or(tool["detail"].as_str())
                .filter(|d| Some(*d) != tool["toolName"].as_str())
                .unwrap_or_default();
            let detail = detail.split_whitespace().collect::<Vec<_>>().join(" ");
            let step = [verb, detail.as_str()]
                .iter()
                .filter(|s| !s.is_empty())
                .copied()
                .collect::<Vec<_>>()
                .join(" ");
            if words(&step) {
                return step;
            }
        }
        if words(&self.activity) {
            return self.activity.clone();
        }
        let thought = rows
            .iter()
            .rev()
            .find(|r| r["kind"] == "thought")
            .and_then(|r| r["label"].as_str())
            .unwrap_or_default();
        let flat = thought.split_whitespace().collect::<Vec<_>>().join(" ");
        // A thought that opens with a bold heading ("**Planning the cuts**")
        // names its step.
        if let Some(rest) = flat.strip_prefix("**")
            && let Some((heading, _)) = rest.split_once("**")
            && words(heading)
        {
            return heading.trim().to_owned();
        }
        let flat = flat.replace("**", "");
        // The newest sentence that has ended: never words still arriving.
        let mut start = 0;
        let mut newest = "";
        for (i, c) in flat.char_indices() {
            if matches!(c, '.' | '!' | '?')
                && flat[i + 1..].chars().next().is_none_or(char::is_whitespace)
            {
                let sentence = flat[start..=i].trim();
                if words(sentence) {
                    newest = sentence;
                }
                start = i + 1;
            }
        }
        newest.to_owned()
    }
    /// The queue as the panel lists it above the composer, in sending order.
    pub fn queued(&self) -> Vec<Value> {
        self.queued_messages
            .iter()
            .filter_map(|id| {
                let row = self.conversation.get(id)?;
                Some(json!({
                    "id": id,
                    "text": row.value["text"].as_str().unwrap_or_default(),
                    "attachments": row.value["attachments"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(crate::v4::attachment_card)
                        .collect::<Vec<_>>(),
                    "editing": self.editing.as_deref() == Some(id.as_str()),
                }))
            })
            .collect()
    }
    fn queued_position(&self, message: &str) -> Result<usize> {
        self.queued_messages
            .iter()
            .position(|id| id == message)
            .ok_or_else(|| Error::UnknownId(message.into()))
    }
    pub fn disclosure_open(&self, id: &str, live_group: bool) -> bool {
        self.disclosures.get(id).copied().unwrap_or_else(|| {
            self.trace.rows.get(id).is_some_and(|r| {
                r.value["kind"] == "thought" && r.value["live"] == true
                    || r.value["task"].is_object() && r.value["status"] == "error"
            }) || live_group
        })
    }
    fn archive_trace(&mut self, now: u64, steering: bool) -> Result<Option<String>> {
        self.trace.seal(now)?;
        if !steering {
            self.trace.close_held_questions()?;
            self.steered = None;
        }
        let mut archived_row = None;
        if !self.trace.rows.is_empty() {
            let duration = self.run.as_ref().map(|r| now.saturating_sub(r.started_at));
            let live_quotes = self.draft.citations().iter().any(|q| {
                q["messageId"]
                    .as_str()
                    .is_some_and(|id| id.starts_with("live:"))
            });
            let aliases: Vec<_> = if live_quotes {
                self.trace
                    .rows
                    .page(0..self.trace.rows.len())
                    .iter()
                    .enumerate()
                    .map(|(index, row)| {
                        (
                            format!("live:{}", row.id),
                            format!(
                                "/step-{index}:{}",
                                row.value["id"].as_str().unwrap_or_default()
                            ),
                        )
                    })
                    .collect()
            } else {
                Vec::new()
            };
            let archived = self.append(json!({"role":"trace","steps":self.trace.rows.values().collect::<Vec<_>>(),"steering":steering,"durationMs":duration,"runId":self.run.as_ref().map(|r| r.id.as_str()).or_else(|| self.recovery.as_ref().and_then(|v| v["runId"].as_str()))}))?;
            if live_quotes {
                let mut quotes = self.draft.citations().to_vec();
                for quote in &mut quotes {
                    if let Some((_, suffix)) = aliases
                        .iter()
                        .find(|(live, _)| quote["messageId"].as_str() == Some(live.as_str()))
                    {
                        quote["messageId"] = json!(format!("history:{archived}{suffix}"));
                    }
                }
                self.draft.set_citations(quotes)?;
            }
            // Step ids run on across a run's checkpoints: a refused
            // direction's steps rejoin those streamed since without a clash.
            let serial = self.trace.serial;
            self.trace = Trace::default();
            if steering {
                self.trace.serial = serial;
            }
            archived_row = Some(archived);
        }
        Ok(archived_row)
    }
    /// A live direction the run refused: the checkpoint its sending sealed
    /// leaves the thread, and the run's steps read on unbroken, a thought or
    /// reply it cut mid-sentence whole again.
    fn rejoin_steered(&mut self, message: &str, now: u64) -> Result<()> {
        let Some(steered) = self.steered.take_if(|s| s.message == message) else {
            return Ok(());
        };
        let before = self
            .conversation
            .position(message)
            .and_then(|at| at.checked_sub(1))
            .and_then(|at| self.conversation.at(at));
        if before.is_none_or(|row| row.id != steered.row) {
            return Ok(());
        }
        let row = self.conversation.remove(&steered.row)?;
        let steps = row.value["steps"].as_array().cloned().unwrap_or_default();
        let live = std::mem::take(&mut self.trace);
        self.trace = steered.trace.rejoin(&steps, live, now)?;
        Ok(())
    }
    fn archive_result(&mut self) -> Result<()> {
        if let Some(result) = self.result.clone() {
            if let Some(id) = &self.result_message {
                self.conversation.update(id, |v| {
                    v["nativeResult"] = result;
                })?;
            } else {
                self.result_message = Some(
                    self.append(json!({"role":"assistant","nativeResult":result}))?,
                );
            }
        }
        Ok(())
    }
    fn step(&self, id: &str) -> Option<&Value> {
        self.trace
            .rows
            .get(id)
            .map(|r| r.value.as_ref())
            .or_else(|| {
                self.conversation
                    .values()
                    .flat_map(|m| m["steps"].as_array().into_iter().flatten())
                    .find(|s| s["id"] == id)
            })
    }
    pub fn question(&self, id: &str) -> Option<&Value> {
        self.trace
            .rows
            .get(id)
            .filter(|r| r.value["kind"] == "question")
            .map(|r| r.value.as_ref())
            .or_else(|| {
                self.conversation
                    .values()
                    .flat_map(|m| m["steps"].as_array().into_iter().flatten())
                    .find(|s| s["id"] == id && s["kind"] == "question")
            })
    }
    fn change_question(&mut self, id: &str, f: impl FnOnce(&mut Value)) -> Result<()> {
        if self.trace.rows.get(id).is_some() {
            self.trace.rows.update(id, f)?;
            return Ok(());
        }
        let message = self
            .conversation
            .page(0..self.conversation.len())
            .iter()
            .find(|r| {
                r.value["steps"]
                    .as_array()
                    .is_some_and(|a| a.iter().any(|s| s["id"] == id))
            })
            .map(|r| r.id.clone())
            .ok_or_else(|| Error::UnknownId(id.into()))?;
        self.conversation.update(&message, |v| {
            if let Some(step) = v["steps"]
                .as_array_mut()
                .and_then(|a| a.iter_mut().find(|s| s["id"] == id))
            {
                f(step);
            }
        })?;
        Ok(())
    }
}

/// Raw answers are deliberately excluded from Debug and never persisted.
#[derive(Clone)]
pub struct PrivateAnswers(pub Answers);
impl std::fmt::Debug for PrivateAnswers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PrivateAnswers(<redacted>)")
    }
}
#[derive(Clone, Debug)]
pub enum EffectKind {
    Send {
        text: String,
        attachments: Vec<Value>,
        settings: Settings,
        steer: bool,
    },
    Queued,
    Stop,
    /// The person's answer to a stalled turn: keep waiting, or restart it.
    ResolveStall {
        restart: bool,
    },
    Answer {
        question: String,
        request_id: Option<String>,
        transport: String,
        answers: PrivateAnswers,
    },
    StopTask {
        task: String,
        request_id: String,
    },
    ComputerConsent,
    RevokeComputerConsent,
    ApplyPlan(Value),
    UndoResult(Value),
    OpenAttachment {
        attachment: Value,
        preview: bool,
        restore_focus: String,
    },
    RevealArtifact(Value),
    ImportArtifact(Value),
    SelectProvider(String),
    NewThread,
    OpenSettings(SettingsPage),
    /// Settings › Transcription: a tool needs a speech model.
    OpenSpeechSettings,
    /// Checkout for Aero's plan, in the browser.
    Subscribe,
    ChooseFiles,
    Shell(ShellAction),
    ConfirmArchive,
    Retry {
        message: String,
        continue_with_project: bool,
    },
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsPage {
    Providers,
    Account,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShellAction {
    Open,
    Close,
    /// The docked composer gives the keyboard back to the editor (Escape).
    Blur,
    Pin,
    BeginDrag,
    CancelDrag,
    CommitDrag {
        dock: Option<String>,
    },
}
#[derive(Clone, Debug)]
pub(crate) struct ComposerSubmission {
    epoch: u64,
    draft: Draft,
}

#[derive(Clone, Debug)]
pub struct Effect {
    pub id: u64,
    pub target: Target,
    pub kind: EffectKind,
    message: Option<String>,
    composer: Option<ComposerSubmission>,
    live_or_queue: bool,
}
impl Effect {
    pub fn message_id(&self) -> Option<&str> {
        self.message.as_deref()
    }
    pub fn live_or_queue(&self) -> bool {
        self.live_or_queue
    }
    pub fn has_composer_submission(&self) -> bool {
        self.composer.is_some()
    }
    pub(crate) fn composer_submission(&self) -> Option<&ComposerSubmission> {
        self.composer.as_ref()
    }
}
#[derive(Clone, Debug)]
enum Pending {
    Answer { target: Target, question: String },
    Consent(Target),
    Stop(Target),
    Task { target: Target, task: String },
    Apply(Target),
    Undo(Target),
    Import { target: Target, path: String },
}
#[derive(Clone, Debug)]
pub enum Update {
    Trace(Value),
    Progress(String),
    Complete {
        text: String,
        error: bool,
        cancelled: bool,
    },
    Plan(Value),
    Result(Value),
}
#[derive(Clone)]
pub struct Panel {
    project: String,
    archive: Threads,
    resolve_attachments_at_send: bool,
    sessions: HashMap<String, Session>,
    pending: HashMap<u64, Pending>,
    archives_after_stop: HashMap<String, String>,
    retired_runs: HashSet<String>,
    /// When the oldest change not yet saved was made: streamed reply text and
    /// draft typing wait for a checkpoint instead of a durable write each.
    unsaved_since: Option<u64>,
    pub save_error: Option<String>,
    pub follow: Follow,
}
/// How far streamed text and typing may run ahead of the durable archive.
pub const CHECKPOINT_MS: u64 = 1000;
impl Panel {
    /// Worker-only: storage IO is synchronous by trait contract. Never call from
    /// a main-thread input handler. Unknown archive fields remain in Threads.
    pub fn load(store: &mut impl Store, project: &str, blank: &str, now: u64) -> Result<Self> {
        let mut archive = Threads::load(store, project, blank, now).map_err(host)?;
        if archive.raw()["threads"]
            .as_array()
            .is_some_and(Vec::is_empty)
        {
            archive.create(blank, now).map_err(host)?;
        }
        if archive.raw()["threads"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|r| {
                matches!(
                    r["lastRunStatus"].as_str(),
                    Some("queued" | "running" | "waiting")
                )
            })
        {
            archive.update(store, |value| {
                for record in value["threads"].as_array_mut().expect("validated threads") {
                    if !matches!(record["lastRunStatus"].as_str(), Some("queued" | "running" | "waiting")) { continue; }
                    if record.get("nativeInterruptedRuns").is_none() { record["nativeInterruptedRuns"] = json!([]); }
                    let previous = json!({"run":record["lastRunId"],"status":record["lastRunStatus"],"observedAt":now});
                    record["nativeInterruptedRuns"].as_array_mut()
                        .ok_or_else(|| io::Error::other("Unknown interrupted-run archive shape"))?.push(previous);
                    record["lastRunStatus"] = json!("interrupted");
                    // A direction saved before it went in is one a recovery
                    // asks again (`steer_live`): its row reads as sent.
                    let carried = record["nativeRunRequest"]["directions"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|direction| direction["message"].as_str().map(str::to_owned))
                        .collect::<std::collections::HashSet<_>>();
                    for (index, row) in record["conversation"].as_array_mut().into_iter().flatten().enumerate() {
                        if row["delivery"] == "steering" {
                            if carried.contains(&format!("message-{index}"))
                                && let Some(row) = row.as_object_mut()
                            {
                                row.remove("delivery");
                            } else {
                                // The old provider may have accepted it before shutdown.
                                // Keep its text visible without sending it a second time.
                                row["delivery"] = json!("failed");
                            }
                        }
                    }
                }
                Ok(())
            }).map_err(host)?;
        }
        let hydrated = archive.hydrated(store).map_err(host)?;
        let mut sessions = HashMap::new();
        for thread in hydrated["threads"]
            .as_array()
            .ok_or(Error::Invalid("threads"))?
        {
            let id = thread["id"].as_str().ok_or(Error::Invalid("thread id"))?;
            sessions.insert(id.into(), Session::from_record(thread)?);
        }
        Ok(Self {
            project: project.into(),
            archive,
            resolve_attachments_at_send: store.lazy_history_attachments(),
            sessions,
            pending: HashMap::new(),
            archives_after_stop: HashMap::new(),
            retired_runs: hydrated["threads"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|v| v["lastRunId"].as_str().map(str::to_owned))
                .collect(),
            unsaved_since: None,
            save_error: None,
            follow: Follow::default(),
        })
    }
    pub fn project(&self) -> &str {
        &self.project
    }
    pub fn active_id(&self) -> &str {
        self.archive.active_id()
    }
    pub fn session(&self, id: &str) -> Result<&Session> {
        self.sessions
            .get(id)
            .ok_or_else(|| Error::UnknownId(id.into()))
    }
    pub fn draft_mut(&mut self, id: &str) -> Result<&mut Draft> {
        let s = self
            .sessions
            .get_mut(id)
            .ok_or_else(|| Error::UnknownId(id.into()))?;
        if s.applying {
            return Err(Error::Busy);
        }
        s.slash.changed();
        Ok(&mut s.draft)
    }
    /// Replaces a thread's composer draft from the host (without sending); the
    /// open composer view adopts the new text.
    pub fn set_draft_text(&mut self, id: &str, text: &str, now: u64) -> Result<()> {
        let s = self
            .sessions
            .get_mut(id)
            .ok_or_else(|| Error::UnknownId(id.into()))?;
        if s.applying {
            return Err(Error::Busy);
        }
        s.slash.changed();
        s.draft.set_text(text, now)?;
        s.composer_epoch += 1;
        s.draft_put += 1;
        Ok(())
    }
    pub(crate) fn session_mut(&mut self, id: &str) -> Result<&mut Session> {
        self.sessions
            .get_mut(id)
            .ok_or_else(|| Error::UnknownId(id.into()))
    }
    pub(crate) fn target(&self, id: &str) -> Result<Target> {
        Ok(Target {
            project: self.project.clone(),
            thread: id.into(),
            run: self.session(id)?.run.as_ref().map(|r| r.id.clone()),
        })
    }
    pub(crate) fn effect(&mut self, target: Target, kind: EffectKind) -> Effect {
        static NEXT_EFFECT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Effect {
            id: NEXT_EFFECT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            target,
            kind,
            message: None,
            composer: None,
            live_or_queue: false,
        }
    }
    fn no_apply(&self) -> Result<()> {
        if self.sessions.values().any(|s| s.applying) {
            Err(Error::Busy)
        } else {
            Ok(())
        }
    }
    fn capture(&mut self, id: &str, now: u64) -> Result<()> {
        let s = self.session(id)?;
        let (draft, attachments) = s.draft.legacy();
        let draft_file_ids = s
            .draft
            .stored_ids()
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let citations = s.draft.citations().to_vec();
        let conversation = s.conversation.values().cloned().collect::<Vec<_>>();
        let trace = s.trace.rows.values().cloned().collect::<Vec<_>>();
        let run = s.run.as_ref().map(|r| r.id.clone());
        let previous_run = s.previous_run.clone();
        let admitted_request = s.admitted_request.clone();
        let settings = s.settings.clone();
        let settings_dirty = s.settings_dirty;
        let s_access_dirty = s.access_dirty;
        let record = self
            .archive
            .thread_mut(id)
            .ok_or_else(|| Error::UnknownId(id.into()))?;
        let touched = record["composerCitations"]
            .as_array()
            .map_or(!citations.is_empty(), |saved| saved != &citations)
            || record["composerDraft"].as_str() != Some(&draft)
            || record["conversation"].as_array().map(Vec::len) != Some(conversation.len());
        record["composerCitations"] = json!(citations);
        record["composerDraft"] = json!(draft);
        record["attachments"] = json!(attachments);
        if draft_file_ids.is_empty() {
            record
                .as_object_mut()
                .expect("thread record")
                .remove("nativeDraftAttachmentIds");
        } else {
            record["nativeDraftAttachmentIds"] = json!(draft_file_ids);
        }
        record["conversation"] = json!(conversation);
        record["nativeLiveTrace"] = json!(trace);
        record["nativeRunRequest"] = admitted_request.unwrap_or(Value::Null);
        if settings_dirty {
            record["provider"] = json!(settings.provider.name());
            record["model"] = json!(settings.model);
            record["reasoningEffort"] = json!(settings.effort);
            record["scope"] = json!(settings.scope);
            if s_access_dirty || record.get("access").is_none() {
                record["access"] = json!(settings.access);
            }
            record["approvalMode"] = json!(settings.approval);
            record["autoApplyPanels"] = json!(settings.auto_apply_panels);
        }
        if touched {
            record["updatedAt"] = json!(now);
        }
        if let Some(run) = run {
            record["lastRunId"] = json!(run);
            record["lastRunStatus"] = json!("running");
        }
        if previous_run.is_some() {
            record["previousRunId"] = json!(previous_run);
        }
        // Provider title generation is shared with pm-agents, not invented copy.
        if !conversation.is_empty()
            && (record["title"] == "New thread"
                || record["title"].as_str().is_none_or(str::is_empty))
        {
            record["title"] = json!(pm_agents::conversation::title(&conversation));
        }
        Ok(())
    }
    pub fn save(&mut self, store: &mut impl Store, now: u64) -> Result<()> {
        let ids: Vec<_> = self.sessions.keys().cloned().collect();
        for id in ids {
            self.session_mut(&id)?.archive_result()?;
            self.capture(&id, now)?;
        }
        let lazy = store.lazy_history_attachments();
        // Drop heavy historical bytes only after every attachment and its
        // reference have been committed. Draft/queued files are still editable.
        let stored = if lazy {
            self.archive.save_without_payloads(store)
        } else {
            self.archive.save(store)
        };
        match stored {
            Ok(()) => {
                if lazy {
                    for (thread, session) in &mut self.sessions {
                        let saved = self.archive.thread(thread);
                        if let Some(files) =
                            saved.and_then(|record| record["attachments"].as_array())
                        {
                            session.draft.release_saved_payloads(files);
                        }
                        let records = saved
                            .and_then(|record| record["conversation"].as_array())
                            .into_iter()
                            .flatten();
                        for (index, record) in records.enumerate() {
                            if !matches!(record["delivery"].as_str(), Some("queued" | "steering"))
                                && record["attachments"]
                                    .as_array()
                                    .is_some_and(|files| !files.is_empty())
                            {
                                session
                                    .conversation
                                    .replace_stored_attachments(index, &record["attachments"]);
                            }
                        }
                    }
                }
                self.save_error = None;
                self.unsaved_since = None;
                Ok(())
            }
            Err(e) => {
                self.save_error = Some(e.to_string());
                Err(host(e))
            }
        }
    }
    /// Keep a change in memory until the next checkpoint or save.
    pub fn defer_save(&mut self, now: u64) {
        self.unsaved_since.get_or_insert(now);
    }
    pub fn unsaved(&self) -> bool {
        self.unsaved_since.is_some()
    }
    /// Save deferred changes once they are `CHECKPOINT_MS` old. True if it saved.
    pub fn checkpoint(&mut self, store: &mut impl Store, now: u64) -> Result<bool> {
        match self.unsaved_since {
            Some(since) if now.saturating_sub(since) >= CHECKPOINT_MS => {
                self.save(store, now).map(|()| true)
            }
            _ => Ok(false),
        }
    }
    /// Publish the provider observation and its panel projection together. This
    /// runs on the storage owner's serial worker, never on a UI callback.
    /// Failed publication leaves the original model intact for an exact retry.
    /// Streamed fragments are the exception: they change the projection in
    /// memory, keep no receipt, and reach the archive at the next checkpoint or
    /// with the next event that saves.
    pub fn provider_event(
        &mut self,
        store: &mut impl Store,
        thread: &str,
        receipt: &pm_agents::history::Receipt,
        now: u64,
    ) -> Result<bool> {
        let streamed = receipt.event.streamed();
        // A process may finish reaping after its conversation was archived.
        // Retain those observations on that exact archived run, never a new thread.
        if self.archive.thread(thread).is_none() {
            if streamed {
                return Ok(false);
            }
            let mut next = self.clone();
            next.archive
                .update(store, |archive| {
                    let record = archive["archivedThreads"]
                        .as_array_mut()
                        .and_then(|threads| {
                            threads
                                .iter_mut()
                                .find(|r| r["id"] == thread && r["lastRunId"] == receipt.source)
                        })
                        .ok_or_else(|| io::Error::other("Unknown archived provider run"))?;
                    pm_agents::history::append(record, std::slice::from_ref(receipt))
                })
                .map_err(host)?;
            *self = next;
            return Ok(true);
        }
        let record = self.archive.thread(thread).ok_or(Error::Stale)?;
        let old = record["nativeRunEvents"].as_array();
        if let Some(previous) = old
            .into_iter()
            .flatten()
            .find(|v| v["source"] == receipt.source && v["sequence"] == receipt.sequence)
        {
            if *previous != serde_json::to_value(receipt).map_err(|e| host(e.into()))? {
                return Err(Error::Invalid("provider receipt conflict"));
            }
            return Ok(false);
        }
        let mut next = self.clone();
        let run = next.session(thread)?.run.as_ref();
        let current = run.is_some_and(|r| r.id == receipt.source);
        let settled = record["nativeRunEvents"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|r| {
                r["source"] == receipt.source
                    && matches!(r["event"]["kind"].as_str(), Some("completed" | "stopped"))
            });
        if !current
            && !settled
            && next.session(thread)?.last_run.as_deref() != Some(&receipt.source)
        {
            return Err(Error::Stale);
        }
        // Cleanup from a retired worker can arrive after the next turn starts.
        // Preserve it as inspection; never apply it to the new run's projection.
        let update = if !current {
            None
        } else {
            match &receipt.event {
                pm_agents::Event::Trace { value, .. } => Some(Update::Trace(value.clone())),
                pm_agents::Event::Progress { text, .. } => Some(Update::Progress(text.clone())),
                pm_agents::Event::Completed { result, .. } => Some(match result {
                    pm_agents::RunResult::Success { text, .. } => Update::Complete {
                        text: text.clone(),
                        error: false,
                        cancelled: false,
                    },
                    pm_agents::RunResult::Failure {
                        error, cancelled, ..
                    } => Update::Complete {
                        text: pm_agents::runtime_exit_error(error).to_owned(),
                        error: true,
                        cancelled: *cancelled,
                    },
                }),
                pm_agents::Event::Stopped(reason) if run.is_some() => Some(Update::Complete {
                    text: pm_agents::runtime_exit_error(reason).to_owned(),
                    error: true,
                    cancelled: false,
                }),
                _ => None,
            }
        };
        if streamed && !current {
            return Ok(false);
        }
        let archive_after = next.archives_after_stop.remove(thread);
        if let Some(update) = update {
            let sequence = next
                .session(thread)?
                .run
                .as_ref()
                .ok_or(Error::Stale)?
                .sequence
                + 1;
            next.receive(thread, &receipt.source, sequence, update, now)?;
        }
        if streamed {
            if let Some(replacement) = archive_after {
                next.archives_after_stop.insert(thread.into(), replacement);
            }
            next.defer_save(now);
            *self = next;
            return Ok(true);
        }
        next.capture(thread, now)?;
        pm_agents::history::append(
            next.archive.thread_mut(thread).ok_or(Error::Stale)?,
            std::slice::from_ref(receipt),
        )
        .map_err(host)?;
        // Archive only after retaining the terminal receipt in the full record.
        if let Some(replacement) = archive_after {
            if next.session(thread)?.run.is_none() {
                next.archive_thread(thread, &replacement, true, now)?;
            } else {
                next.archives_after_stop.insert(thread.into(), replacement);
            }
        }
        if let Err(error) = next.save(store, now) {
            self.save_error = next.save_error;
            return Err(error);
        }
        *self = next;
        Ok(true)
    }
    pub fn raw_archive(&self) -> &Value {
        self.archive.raw()
    }
    pub fn switch(&mut self, id: &str) -> Result<()> {
        self.no_apply()?;
        if !self.archive.select(id) {
            return Err(Error::UnknownId(id.into()));
        }
        self.follow.switch_thread();
        Ok(())
    }
    /// Goes on here with a thread of another project: what was said and its
    /// settings, none of what belongs to that project (a run, a result to
    /// undo, a message still waiting to be sent).
    pub fn bring(&mut self, thread: &Value, now: u64) -> Result<()> {
        let id = thread["id"].as_str().ok_or(Error::Invalid("thread id"))?;
        if self.archive.thread(id).is_some() {
            return self.switch(id);
        }
        self.no_apply()?;
        let mut record = json!({"composerDraft":"","attachments":[],"scope":"workspace","updatedAt":now});
        for key in ["id", "title", "conversation", "provider", "model", "reasoningEffort", "approvalMode", "lastRunId"] {
            if !thread[key].is_null() {
                record[key] = thread[key].clone();
            }
        }
        for row in record["conversation"].as_array_mut().into_iter().flatten() {
            if matches!(row["delivery"].as_str(), Some("queued" | "steering")) {
                row["delivery"] = json!("failed");
            }
        }
        let mut session = Session::from_record(&record)?;
        session.catalog = self.session(self.active_id())?.catalog.clone();
        self.archive.adopt(record).map_err(host)?;
        self.retired_runs.extend(session.last_run.clone());
        self.sessions.insert(id.into(), session);
        self.follow.switch_thread();
        Ok(())
    }
    /// Project a task-owned run without transferring ownership to ProviderRuns.
    pub fn start_subthread(
        &mut self,
        id: &str,
        parent: &str,
        title: &str,
        prompt: &str,
        settings: Settings,
        run: &str,
        now: u64,
    ) -> Result<()> {
        if self.sessions.contains_key(id) {
            return Err(Error::Invalid("duplicate child thread"));
        }
        let catalog = self.session(parent)?.catalog.clone();
        let record = self
            .archive
            .create_child(id, parent, now)
            .map_err(host)?
            .clone();
        let mut session = Session::from_record(&record)?;
        session.settings = settings;
        session.settings_dirty = true;
        session.catalog = catalog;
        session.run = Some(Run {
            id: run.into(),
            request_id: run.into(),
            started_at: now,
            sequence: 0,
            stopping: false,
        });
        session.phase = Phase::Running;
        session.append(json!({"role":"user","text":prompt}))?;
        self.sessions.insert(id.into(), session);
        self.archive.thread_mut(id).unwrap()["title"] = json!(title);
        self.defer_save(now);
        Ok(())
    }
    pub fn observe_subthread(
        &mut self,
        id: &str,
        run: &str,
        update: Update,
        now: u64,
    ) -> Result<()> {
        let sequence = self
            .session(id)?
            .run
            .as_ref()
            .filter(|r| r.id == run)
            .ok_or(Error::Stale)?
            .sequence
            + 1;
        self.receive(id, run, sequence, update, now)?;
        self.defer_save(now);
        Ok(())
    }
    pub fn new_thread(&mut self, id: &str, now: u64) -> Result<String> {
        self.no_apply()?;
        let active = self.session(self.active_id())?;
        let mut settings = active.settings.clone();
        if settings.access == Access::Computer {
            settings.access = Access::Project;
        }
        let catalog = active.catalog.clone();
        let ids: Vec<_> = self.sessions.keys().cloned().collect();
        for id in ids {
            self.capture(&id, now)?;
        }
        let record = self.archive.create(id, now).map_err(host)?.clone();
        let actual = record["id"].as_str().expect("validated").to_owned();
        if let Some(s) = self.sessions.get(&actual) {
            // A blank chat reused as the new one starts on Auto as well,
            // whatever it was on: Full access goes with its consent.
            if s.run.is_none() {
                self.set_access(&actual, "auto")?;
            }
        } else {
            let mut session = Session::from_record(&record)?;
            // New chats start on Auto; a chat with words in it keeps its choice.
            settings.access = Access::Project;
            settings.approval = ApprovalMode::Auto;
            session.settings = settings;
            session.settings_dirty = true;
            session.catalog = catalog;
            self.sessions.insert(actual.clone(), session);
        }
        self.follow.switch_thread();
        Ok(actual)
    }
    pub fn summaries(&self) -> Vec<ThreadSummary> {
        self.archive.raw()["threads"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| {
                let id = v["id"].as_str()?;
                Some(ThreadSummary {
                    id: id.into(),
                    title: v["title"].as_str().unwrap_or_default().into(),
                    busy: self.sessions.get(id).is_some_and(|s| s.run.is_some()),
                    updated_at: v["updatedAt"].as_u64().unwrap_or_default(),
                })
            })
            .collect()
    }
    /// Approval and question facts for the toolbar, including a consent
    /// requested before a run has started.
    pub fn launcher_attention(&self, id: &str) -> bool {
        self.session(id).is_ok_and(Session::needs_answer)
            || self
                .pending
                .values()
                .any(|p| matches!(p, Pending::Consent(t) if t.thread == id))
    }

    /// Session-local notices: opening the panel acknowledges finished work.
    /// The thread's last run was stopped by the person (and none runs now).
    pub fn last_run_stopped(&self, id: &str) -> bool {
        self.session(id).is_ok_and(|s| s.run.is_none())
            && self
                .archive
                .thread(id)
                .is_some_and(|record| record["lastRunStatus"] == "cancelled")
    }
    pub fn toolbar_notice(&self) -> (bool, bool) {
        let failed = self
            .sessions
            .values()
            .any(|s| s.toolbar_notice == Some(true));
        let unread = !failed
            && self
                .sessions
                .values()
                .any(|s| s.toolbar_notice == Some(false));
        (unread, failed)
    }
    pub fn mark_toolbar_seen(&mut self) {
        for session in self.sessions.values_mut() {
            session.toolbar_notice = None;
        }
    }

    /// Root first, each descendant once, including malformed cyclic legacy records.
    pub fn thread_subtree(&self, root: &str) -> Result<Vec<String>> {
        self.session(root)?;
        let mut ids = vec![root.to_owned()];
        let mut seen = HashSet::from([root.to_owned()]);
        let mut cursor = 0;
        while cursor < ids.len() {
            for record in self.archive.raw()["threads"]
                .as_array()
                .into_iter()
                .flatten()
            {
                if record["parentId"].as_str() == Some(ids[cursor].as_str()) {
                    if let Some(id) = record["id"].as_str() {
                        if seen.insert(id.to_owned()) {
                            ids.push(id.to_owned());
                        }
                    }
                }
            }
            cursor += 1;
        }
        Ok(ids)
    }
    pub fn active_runs(&self) -> usize {
        self.sessions.values().filter(|s| s.run.is_some()).count()
    }
    pub fn background_runs(&self) -> usize {
        self.sessions
            .iter()
            .filter(|(id, s)| id.as_str() != self.active_id() && s.run.is_some())
            .count()
    }
    /// Confirmation is a semantic host effect. N4: confirmed removal archives;
    /// active runs must first settle so their final work still has an owner.
    pub fn archive_thread(
        &mut self,
        id: &str,
        replacement: &str,
        confirmed: bool,
        now: u64,
    ) -> Result<Option<Effect>> {
        self.no_apply()?;
        let target = self.target(id)?;
        if !confirmed {
            return Ok(Some(self.effect(target, EffectKind::ConfirmArchive)));
        }
        if replacement == id
            || self.archive.thread(replacement).is_some()
            || replacement.is_empty()
            || replacement.len() > 120
            || !replacement
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
        {
            return Err(Error::Invalid("replacement id"));
        }
        if let Some(run) = &self.session(id)?.run {
            let stopping = run.stopping;
            let effect = if stopping { None } else { Some(self.stop(id)?) };
            self.archives_after_stop
                .insert(id.into(), replacement.into());
            self.session_mut(id)?.archiving = true;
            return Ok(effect);
        }
        self.capture(id, now)?;
        if let Some(record) = self.archive.thread_mut(id).and_then(Value::as_object_mut) {
            record.remove("nativeDraftAttachmentIds");
        }
        self.archive
            .archive_thread(id, replacement, now)
            .map_err(host)?;
        self.sessions.remove(id);
        let active = self.active_id().to_owned();
        if !self.sessions.contains_key(&active) {
            let record = self.archive.thread(&active).expect("active");
            self.sessions.insert(active, Session::from_record(record)?);
        }
        Ok(None)
    }
    pub fn add_attachments(&mut self, id: &str, files: Vec<Attachment>, now: u64) -> Result<()> {
        let draft = self.draft_mut(id)?;
        Self::add_draft_files(draft, files, now)
    }
    fn add_draft_files(draft: &mut Draft, files: Vec<Attachment>, now: u64) -> Result<()> {
        let new_ids: HashSet<_> = files
            .iter()
            .map(Attachment::id)
            .chain(draft.attachments().map(Attachment::id))
            .collect();
        if new_ids.len() > 6 {
            return Err(Error::Invalid("six attachments per message"));
        }
        draft.add_files(files, now)
    }
    /// Persist only the new attachment bodies. Existing chips retain their
    /// ids and can be rendered and edited without opening the payload files.
    pub fn attach_records(
        &mut self,
        id: &str,
        records: Vec<Value>,
        store: &mut impl Store,
        now: u64,
    ) -> Result<()> {
        let mut draft = self.draft_mut(id)?.clone();
        let mut files = Vec::with_capacity(records.len());
        let mut payloads = Vec::with_capacity(records.len());
        for mut record in records {
            if let Some(payload) =
                pm_agents::persistence::separate_attachment(&mut record).map_err(host)?
            {
                payloads.push(payload);
            }
            files.push(Attachment::from_record(record)?);
        }
        Self::add_draft_files(&mut draft, files, now)?;
        let mut writes = Vec::new();
        for (key, payload) in payloads {
            match store.get(&key).map_err(host)? {
                Some(old) if old == payload => {}
                Some(_) => return Err(Error::Invalid("attachment identity conflict")),
                None => writes.push((key, payload)),
            }
        }
        for (key, payload) in writes {
            store.set(&key, &payload).map_err(host)?;
        }
        *self.draft_mut(id)? = draft;
        Ok(())
    }
    pub fn submit(&mut self, id: &str, run_id: &str, request_id: &str, now: u64) -> Result<Effect> {
        self.submit_inner(id, run_id, request_id, now, None)
    }
    /// Send the composer's words as `message` again (a send that failed):
    /// the same row, moved to the end, rather than a second bubble.
    pub(crate) fn resubmit(
        &mut self,
        id: &str,
        run_id: &str,
        request_id: &str,
        now: u64,
        message: &str,
    ) -> Result<Effect> {
        self.submit_inner(id, run_id, request_id, now, Some(message))
    }
    fn submit_inner(
        &mut self,
        id: &str,
        run_id: &str,
        request_id: &str,
        now: u64,
        queued: Option<&str>,
    ) -> Result<Effect> {
        let target = self.target(id)?;
        // Full access without the person's consent never starts a run that
        // would fail: the consent card asks again, the draft kept for Send.
        let s = self.session(id)?;
        if s.run.is_none() && s.settings.access == Access::Computer && !s.computer_consent {
            if let Some(effect) = self.set_access(id, "full")? {
                return Ok(effect);
            }
        }
        if target.run.is_none()
            && self
                .sessions
                .values()
                .any(|s| s.run.as_ref().is_some_and(|r| r.id == run_id))
        {
            return Err(Error::Invalid("run identity already active"));
        }
        let current = self.session(id)?;
        if !current.applying
            && current.run.is_some()
            && target.run.as_deref() == Some(run_id)
            && current.draft.attachments().next().is_none()
            && current.draft.citations().is_empty()
            && !current.draft.legacy().0.trim().is_empty()
        {
            let waiting = current
                .trace
                .rows
                .values()
                .chain(
                    current
                        .conversation
                        .values()
                        .flat_map(|m| m["steps"].as_array().into_iter().flatten()),
                )
                .find(|q| {
                    q["kind"] == "question"
                        && q["status"] == "open"
                        && q["transport"] == "reply"
                        && q["blocking"] == true
                })
                .cloned();
            if let Some(question) = waiting {
                let text = current.draft.legacy().0.trim().to_owned();
                let answers = question["questions"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|q| q["id"].as_str().map(|id| (id.into(), vec![text.clone()])))
                    .collect();
                let effect = self.deliver_answer(
                    id,
                    question["id"]
                        .as_str()
                        .ok_or(Error::Invalid("question id"))?,
                    answers,
                    now,
                )?;
                self.session_mut(id)?.draft.clear_after_send();
                return Ok(effect);
            }
        }
        let resolve_attachments = self.resolve_attachments_at_send;
        let session = self.sessions.get_mut(id).expect("target validated");
        if session.composer_disabled() || !session.draft.sendable() {
            return Err(Error::Busy);
        }
        if run_id.is_empty()
            || request_id.is_empty()
            || target.run.is_none() && self.retired_runs.contains(run_id)
        {
            return Err(Error::Invalid("run identity"));
        }
        let files: Vec<_> = session
            .draft
            .attachments()
            .map(|f| f.record().clone())
            .collect();
        if let Some(file) = session
            .draft
            .attachments()
            .find(|f| !(f.payload_available() || resolve_attachments && f.stored()))
        {
            return Err(Error::MissingPayload(file.id().into()));
        }
        // The agent reads where each attachment sits ("[Attachment: …]");
        // the thread keeps what the person typed, each attachment at its
        // place (`promptOffset`), so the bubble and the title show their words.
        let text = session.draft.request_text();
        let (typed, placed) = session.draft.legacy();
        let steer = session.run.is_some();
        if steer && target.run.as_deref() != Some(run_id) {
            return Err(Error::Stale);
        }
        // Archive steering checkpoints before the next user turn, retaining all
        // reasoning and work. Tool updates can still find archived step ids.
        let unsealed = steer.then(|| session.trace.clone());
        let checkpoint = if steer || session.recovery.is_some() {
            session.archive_trace(now, steer)?
        } else {
            None
        };
        let citations = session.draft.citations().to_vec();
        let provider_text = pm_agents::citations::context(&text, &citations);
        let row = json!({"role":"user","text":typed,"citations":citations,"attachments":placed,"steering":steer});
        let message = if let Some(message) = queued {
            session.conversation.upsert(message.into(), row)?;
            session.conversation.move_to_end(message)?;
            message.into()
        } else {
            session.append(row)?
        };
        // A live direction whose words quote the checkpoint stays after it.
        session.steered = unsealed.zip(checkpoint).and_then(|(trace, row)| {
            let quoted = session.conversation.get(&message).is_some_and(|m| {
                m.value["citations"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|q| {
                        q["messageId"]
                            .as_str()
                            .is_some_and(|id| id.starts_with(&format!("history:{row}/")))
                    })
            });
            (!quoted).then(|| Steered {
                message: message.clone(),
                row,
                trace,
            })
        });
        session.archive_result()?;
        session.draft.clear_after_send();
        session.plan = None;
        session.result = None;
        session.result_message = None;
        if !steer {
            session.recovery = None;
            session.admitted_request = None;
            session.resume_request = None;
            if session.last_run.as_deref() != Some(run_id) {
                session.previous_run = session.last_run.replace(run_id.into());
            }
            session.run = Some(Run {
                id: run_id.into(),
                request_id: request_id.into(),
                started_at: now,
                sequence: 0,
                stopping: false,
            });
            session.progress.clear();
            session.stalled = None;
        }
        session.phase = Phase::Running;
        let settings = session.settings.clone();
        let previous_run = session.previous_run.clone();
        let record = self.archive.thread_mut(id).ok_or(Error::Stale)?;
        record["updatedAt"] = json!(now);
        if !steer {
            record["previousRunId"] = json!(previous_run);
            record["lastRunId"] = json!(run_id);
            record["lastRunStatus"] = json!("running");
        }
        let target = self.target(id)?;
        let mut effect = self.effect(
            target,
            EffectKind::Send {
                text: provider_text,
                attachments: files,
                settings,
                steer,
            },
        );
        effect.message = Some(message);
        Ok(effect)
    }

    /// Use the original optimistic row and preserve its identity as a queued
    /// request moves to the next turn.
    pub fn submit_queued(
        &mut self,
        id: &str,
        run: &str,
        request: &str,
        now: u64,
    ) -> Result<Effect> {
        let session = self.session(id)?;
        if session.run.is_some() || session.composer_disabled() {
            return Err(Error::Busy);
        }
        let message = session
            .queued_messages
            .front()
            .cloned()
            .ok_or(Error::Stale)?;
        let draft = self.queued_draft(id, &message)?;
        let saved = std::mem::replace(&mut self.session_mut(id)?.draft, draft);
        let result = self.submit_inner(id, run, request, now, Some(&message));
        self.session_mut(id)?.draft = saved;
        let effect = result?;
        if matches!(effect.kind, EffectKind::Send { .. }) {
            self.session_mut(id)?.queued_messages.pop_front();
        }
        Ok(effect)
    }

    /// A queued message's words and attachments, as the composer holds them.
    fn queued_draft(&self, id: &str, message: &str) -> Result<Draft> {
        let row = self
            .session(id)?
            .conversation
            .get(message)
            .ok_or(Error::Stale)?;
        let mut draft = Draft::from_legacy(
            row.value["text"].as_str().unwrap_or_default(),
            row.value["attachments"]
                .as_array()
                .map_or(&[], Vec::as_slice),
        )?;
        if let Some(citations) = row.value["citations"].as_array() {
            draft.set_citations(citations.clone())?;
        }
        Ok(draft)
    }
    /// Send Again: a message the run refused goes again whole, its words,
    /// attachments and citations, through an empty composer.
    pub fn restore_refused(&mut self, id: &str, message: &str) -> Result<()> {
        let session = self.session(id)?;
        let row = session.conversation.get(message).ok_or(Error::Stale)?;
        if row.value["role"] != "user" || row.value["delivery"] != "failed" {
            return Err(Error::Stale);
        }
        if session.editing.is_some()
            || !session.draft.text().is_empty()
            || session.draft.sendable()
            || !session.draft.citations().is_empty()
        {
            return Err(Error::Busy);
        }
        let mut draft = self.queued_draft(id, message)?;
        let end = draft.text().encode_utf16().count();
        draft.select_text(end..end)?;
        self.session_mut(id)?.draft = draft;
        Ok(())
    }
    /// The refused message Send Again sent: it reads as sent again, offers
    /// it no more, and stays out of the thread's history (its copy is in).
    pub fn mark_resent(&mut self, id: &str, message: &str, now: u64) -> Result<()> {
        self.session_mut(id)?
            .conversation
            .update(message, |row| row["delivery"] = json!("resent"))?;
        self.defer_save(now);
        Ok(())
    }
    /// Take a queued message back before it is sent.
    pub fn remove_queued(&mut self, id: &str, message: &str, now: u64) -> Result<()> {
        let session = self.session_mut(id)?;
        let at = session.queued_position(message)?;
        session.queued_messages.remove(at);
        session.conversation.remove(message)?;
        if session.editing.as_deref() == Some(message) {
            session.editing = None;
            session.draft.clear_after_send();
            session.composer_epoch += 1;
        }
        self.defer_save(now);
        Ok(())
    }
    /// Put a queued message's words in the composer to change them. It keeps
    /// its place, and the queue waits for it, until the edit is saved or
    /// cancelled. A composer holding other words refuses (nothing is lost).
    pub fn edit_queued(&mut self, id: &str, message: &str) -> Result<()> {
        let session = self.session(id)?;
        session.queued_position(message)?;
        if session.editing.is_some()
            || !session.draft.text().is_empty()
            || session.draft.sendable()
            || !session.draft.citations().is_empty()
        {
            return Err(Error::Busy);
        }
        let mut draft = self.queued_draft(id, message)?;
        let end = draft.text().encode_utf16().count();
        draft.select_text(end..end)?;
        let session = self.session_mut(id)?;
        session.draft = draft;
        session.editing = Some(message.into());
        session.composer_epoch += 1;
        Ok(())
    }
    /// The composer's words replace the queued message being edited, in its place.
    pub fn save_queued_edit(&mut self, id: &str, now: u64) -> Result<()> {
        let resolve_attachments = self.resolve_attachments_at_send;
        let session = self.session(id)?;
        let message = session.editing.clone().ok_or(Error::Stale)?;
        if !session.draft.sendable() {
            return Err(Error::Busy);
        }
        if let Some(file) = session
            .draft
            .attachments()
            .find(|f| !(f.payload_available() || resolve_attachments && f.stored()))
        {
            return Err(Error::MissingPayload(file.id().into()));
        }
        let (text, attachments) = session.draft.legacy();
        let citations = session.draft.citations().to_vec();
        let session = self.session_mut(id)?;
        session.conversation.update(&message, |row| {
            row["text"] = json!(text);
            row["attachments"] = json!(attachments);
            row["citations"] = json!(citations);
        })?;
        session.editing = None;
        session.draft.clear_after_send();
        session.composer_epoch += 1;
        self.defer_save(now);
        Ok(())
    }
    /// Leave an edit: the queued message keeps its words, the composer empties.
    pub fn cancel_queued_edit(&mut self, id: &str) -> Result<()> {
        let session = self.session_mut(id)?;
        if session.editing.take().is_some() {
            session.draft.clear_after_send();
            session.composer_epoch += 1;
        }
        Ok(())
    }
    /// Send a queued message now. With a turn running it goes into that turn
    /// (`Send { steer: true }`: the host steers where the harness reads a word
    /// mid-turn, else restarts the turn with it); idle, it is the next turn.
    pub fn send_queued_now(
        &mut self,
        id: &str,
        message: &str,
        run: &str,
        request: &str,
        now: u64,
    ) -> Result<Effect> {
        let session = self.session(id)?;
        let at = session.queued_position(message)?;
        if session.editing.as_deref() == Some(message) || session.needs_answer() {
            return Err(Error::Busy);
        }
        if session.run.is_none() {
            let session = self.session_mut(id)?;
            let first = session.queued_messages.remove(at).ok_or(Error::Stale)?;
            session.queued_messages.push_front(first);
            return self.submit_queued(id, run, request, now);
        }
        let draft = self.queued_draft(id, message)?;
        let saved = std::mem::replace(&mut self.session_mut(id)?.draft, draft);
        let result = self.submit_inner(id, run, request, now, Some(message));
        self.session_mut(id)?.draft = saved;
        let effect = result?;
        self.session_mut(id)?
            .queued_messages
            .retain(|queued| queued != message);
        Ok(effect)
    }

    /// The next thread whose queued messages may go out, as `ready` judges
    /// its settings (its harness, and the model it would run on).
    pub fn queued_thread_with(&self, ready: impl Fn(&Settings) -> bool) -> Option<String> {
        self.sessions
            .iter()
            .filter(|(_, session)| {
                session.has_queued_messages()
                    && session.editing.is_none()
                    && session.run.is_none()
                    && !session.composer_disabled()
                    && (session.settings.access != Access::Computer || session.computer_consent)
                    && ready(&session.settings)
            })
            .map(|(id, _)| id)
            .min()
            .cloned()
    }

    fn queue_message(&mut self, id: &str, draft: &Draft, now: u64) -> Result<Effect> {
        let target = self.target(id)?;
        let resolve_attachments = self.resolve_attachments_at_send;
        let session = self.session_mut(id)?;
        if session.composer_disabled() || !draft.sendable() {
            return Err(Error::Busy);
        }
        if let Some(file) = draft
            .attachments()
            .find(|f| !(f.payload_available() || resolve_attachments && f.stored()))
        {
            return Err(Error::MissingPayload(file.id().into()));
        }
        let (text, attachments) = draft.legacy();
        let message = session.append(json!({
            "role":"user", "text":text, "attachments":attachments,
            "citations":draft.citations(), "delivery":"queued",
        }))?;
        session.queued_messages.push_back(message.clone());
        self.defer_save(now);
        let mut effect = self.effect(target, EffectKind::Queued);
        effect.message = Some(message);
        Ok(effect)
    }

    pub fn queue_text(&mut self, id: &str, text: &str, now: u64) -> Result<Effect> {
        self.queue_message(id, &Draft::from_legacy(text, &[])?, now)
    }

    pub(crate) fn queue_composer(&mut self, id: &str, now: u64) -> Result<Effect> {
        let draft = self.session(id)?.draft.clone();
        let effect = self.queue_message(id, &draft, now)?;
        self.session_mut(id)?.draft.clear_after_send();
        Ok(effect)
    }

    pub(crate) fn track_composer_send(&mut self, effect: &mut Effect, draft: Draft) -> Result<()> {
        if !matches!(
            effect.kind,
            EffectKind::Send { .. } | EffectKind::Answer { .. } | EffectKind::Queued
        ) {
            return Ok(());
        }
        let session = self.session_mut(&effect.target.thread)?;
        session.composer_epoch += 1;
        if matches!(effect.kind, EffectKind::Send { steer: false, .. }) {
            session.starting = true;
        }
        effect.composer = Some(ComposerSubmission {
            epoch: session.composer_epoch,
            draft,
        });
        self.track_live_direction(effect)
    }

    /// The provider took the run. Its clock keeps counting from the send: the
    /// pill, "Worked for" and "You stopped after" all read the one turn clock
    /// the person started when they pressed Send, slow start included.
    pub(crate) fn provider_started(&mut self, effect: &Effect, _now: u64) -> Result<()> {
        let session = self.session_mut(&effect.target.thread)?;
        if session.starting {
            session.run.as_ref().ok_or(Error::Stale)?;
            session.starting = false;
        }
        Ok(())
    }

    pub fn track_live_direction(&mut self, effect: &mut Effect) -> Result<()> {
        if let EffectKind::Send { steer: true, .. } = effect.kind
            && let Some(message) = &effect.message
        {
            effect.live_or_queue = true;
            self.session_mut(&effect.target.thread)?
                .conversation
                .update(message, |row| {
                    row["delivery"] = json!("steering");
                })?;
        }
        Ok(())
    }

    pub(crate) fn queue_direction(&mut self, effect: &Effect, now: u64) -> Result<()> {
        let message = effect.message.as_ref().ok_or(Error::Stale)?;
        let session = self.session_mut(&effect.target.thread)?;
        session.rejoin_steered(message, now)?;
        session.conversation.update(message, |row| {
            row["delivery"] = json!("queued");
            row["steering"] = json!(false);
        })?;
        if !session.queued_messages.contains(message) {
            session.queued_messages.push_back(message.clone());
            let conversation = &session.conversation;
            session
                .queued_messages
                .make_contiguous()
                .sort_by_key(|id| conversation.position(id));
        }
        Ok(())
    }

    pub fn settle_direction(&mut self, effect: &Effect, now: u64) -> Result<()> {
        let message = effect.message_id().ok_or(Error::Stale)?;
        let session = self.session_mut(&effect.target.thread)?;
        session.steered.take_if(|s| s.message == message);
        session.conversation.update(message, |row| {
            if let Some(row) = row.as_object_mut() {
                row.remove("delivery");
            }
        })?;
        self.defer_save(now);
        Ok(())
    }

    pub(crate) fn refuse_admitted_run(
        &mut self,
        effect: &Effect,
        reason: &str,
        now: u64,
    ) -> Result<()> {
        let thread = &effect.target.thread;
        let run = self.session(thread)?.run.as_ref().ok_or(Error::Stale)?;
        if effect.target.run.as_deref() != Some(&run.id) {
            return Err(Error::Stale);
        }
        let run_id = run.id.clone();
        self.receive(
            thread,
            &run_id,
            run.sequence + 1,
            Update::Complete {
                text: pm_agents::runtime_exit_error(reason).to_owned(),
                error: true,
                cancelled: false,
            },
            now,
        )?;
        self.defer_save(now);
        Ok(())
    }

    pub(crate) fn refused_composer_send(&mut self, effect: &Effect) -> Result<bool> {
        if !effect.live_or_queue && effect.composer.is_none() {
            return Ok(false);
        }
        self.restore_failed_send(
            &effect.target.thread,
            effect.message.as_deref(),
            effect.composer_submission(),
        )?;
        Ok(true)
    }

    pub(crate) fn restore_failed_send(
        &mut self,
        thread: &str,
        message: Option<&str>,
        submission: Option<&ComposerSubmission>,
    ) -> Result<()> {
        let session = self.session_mut(thread)?;
        if let Some(message) = message {
            session.conversation.update(message, |row| {
                row["delivery"] = json!("failed");
            })?;
        }
        if let Some(submission) = submission
            && session.composer_epoch == submission.epoch
            && session.draft.text().is_empty()
            && !session.draft.sendable()
            && session.draft.citations().is_empty()
        {
            session.draft = submission.draft.clone();
            session.composer_epoch += 1;
        }
        Ok(())
    }

    pub fn receive(
        &mut self,
        id: &str,
        run_id: &str,
        sequence: u64,
        update: Update,
        now: u64,
    ) -> Result<bool> {
        let s = self
            .sessions
            .get_mut(id)
            .ok_or_else(|| Error::UnknownId(id.into()))?;
        let run = s.run.as_ref().ok_or(Error::Stale)?;
        if run.id != run_id {
            return Err(Error::Stale);
        }
        if sequence <= run.sequence {
            return Ok(false);
        }
        if sequence != run.sequence + 1 {
            return Err(Error::Invalid("stream sequence gap"));
        }
        match update {
            Update::Trace(event) if event["kind"] == "stall" => {
                s.stalled = (event["stalled"] == true)
                    .then(|| now.saturating_sub(event["silentMs"].as_u64().unwrap_or(0)));
            }
            Update::Trace(mut event) => {
                if event["kind"] == "question"
                    && event["transport"] == "reply"
                    && event["requestId"].as_str().is_none_or(str::is_empty)
                {
                    event["requestId"] = json!(s.run.as_ref().expect("checked run").request_id);
                }
                // Task/tool/question completions may target a sealed steering
                // checkpoint. Update there in place rather than duplicating it.
                let step_id = event["itemId"]
                    .as_str()
                    .or_else(|| event["task"]["taskId"].as_str())
                    .map(str::to_owned);
                let mut archived = false;
                if let Some(step_id) = &step_id
                    && s.trace.rows.get(step_id).is_none()
                {
                    let row = s
                        .conversation
                        .page(0..s.conversation.len())
                        .iter()
                        .find(|r| {
                            r.value["steps"]
                                .as_array()
                                .is_some_and(|a| a.iter().any(|v| v["id"] == *step_id))
                        })
                        .map(|r| r.id.clone());
                    if let Some(row) = row {
                        let value = s.conversation.get(&row).expect("found").value.clone();
                        let mut trace = Trace::default();
                        for step in value["steps"].as_array().expect("found") {
                            trace.rows.upsert(
                                step["id"].as_str().ok_or(Error::Invalid("step id"))?.into(),
                                step.clone(),
                            )?;
                        }
                        trace.receive(&event, now)?;
                        s.conversation.update(&row, |v| {
                            v["steps"] = json!(trace.rows.values().collect::<Vec<_>>())
                        })?;
                        archived = true;
                    }
                }
                if !archived {
                    s.trace.receive(&event, now)?;
                }
            }
            Update::Progress(text) => {
                // Codex reports each reasoning delta as progress too; that is
                // the tail of the thought streaming in, never a whole step.
                let fragment = s
                    .trace
                    .rows
                    .values()
                    .filter(|r| r["kind"] == "thought")
                    .last()
                    .is_some_and(|r| {
                        let label = r["label"].as_str().unwrap_or_default();
                        let flat = label.split_whitespace().collect::<Vec<_>>().join(" ");
                        !text.is_empty() && flat.ends_with(text.as_str())
                    });
                if !fragment {
                    s.activity = text.clone();
                    if !text.is_empty() && s.progress.last() != Some(&text) {
                        s.progress.push(text);
                        if s.progress.len() > 20 {
                            s.progress.remove(0);
                        }
                    }
                }
            }
            Update::Complete {
                text,
                error,
                cancelled,
            } => {
                let failed = error && !cancelled;
                let recovery_record = if failed && s.resume_request.is_some() {
                    json!({"lastRunId":run_id,"nativeRunRequest":s.admitted_request,"nativeLiveTrace":s.trace.rows.values().cloned().collect::<Vec<_>>(),"conversation":s.conversation.values().cloned().collect::<Vec<_>>()})
                } else {
                    Value::Null
                };
                // Use the same settled prose here and in the archived trail
                // so escaping and hidden placement metadata cannot duplicate it.
                let text = if error { text } else { pm_agents::launch::reply_text(&text) };
                let reply = crate::placement::split(&text, false).text;
                let streamed = s.trace.settled_answers().any(|t| !t.trim().is_empty());
                // The run's own answer is the turn's reply, wherever it streamed:
                // a status after it, or a note before it, is part of the work.
                // An answer no row says whole is a message of its own.
                let replied = if error {
                    vec![]
                } else {
                    s.trace.reply_rows(&reply)
                };
                for row in &replied {
                    s.trace.rows.update(row, |v| v["reply"] = json!(true))?;
                }
                let spoke = !replied.is_empty() || text.trim().is_empty() && streamed;
                s.archive_trace(now, false)?;
                let held: Vec<_> = s
                    .conversation
                    .values()
                    .flat_map(|m| m["steps"].as_array().into_iter().flatten())
                    .filter(|q| {
                        q["kind"] == "question"
                            && q["status"] == "open"
                            && q["transport"] == "reply"
                    })
                    .filter_map(|q| q["id"].as_str().map(str::to_owned))
                    .collect();
                for id in held {
                    s.change_question(&id, |q| q["status"] = json!("closed"))?;
                }
                // Cancelled runs keep their archived trace, marked stopped
                // (the panel folds it behind "Stopped after …"). Only actual
                // reply text or an actionable failure gets its own row.
                if cancelled
                    && let Some(last) = s.conversation.last()
                    && last.value["role"] == "trace"
                    && last.value["runId"] == run_id
                {
                    let last = last.id.clone();
                    s.conversation.update(&last, |v| v["stopped"] = json!(true))?;
                }
                if !cancelled && (error || !spoke && !text.trim().is_empty()) {
                    s.append(json!({"role":"assistant","text":text,"error":error}))?;
                }
                self.retired_runs.insert(run_id.into());
                s.toolbar_notice = (!cancelled).then_some(error);
                s.run = None;
                s.starting = false;
                s.activity.clear();
                s.stalled = None;
                s.phase = if s.plan.is_some() {
                    Phase::Preview
                } else if s.result.is_some() {
                    Phase::Result
                } else {
                    Phase::Prompt
                };
                s.stop_error = None;
                if failed && s.resume_request.is_some() {
                    s.recovery = Some(recovery::notice(&recovery_record));
                }
                s.resume_request = None;
                let record = self.archive.thread_mut(id).expect("session record");
                record["lastRunStatus"] = json!(if s.recovery.is_some() {
                    "interrupted"
                } else if cancelled {
                    "cancelled"
                } else if error {
                    "failed"
                } else {
                    "completed"
                });
            }
            Update::Plan(plan) => {
                s.plan = Some(plan);
                s.phase = Phase::Preview;
            }
            Update::Result(result) => {
                s.archive_result()?;
                s.result_message = None;
                s.result = Some(result);
                s.phase = Phase::Result;
            }
        }
        if let Some(run) = &mut s.run {
            run.sequence = sequence;
        }
        if s.run.is_none()
            && let Some(replacement) = self.archives_after_stop.remove(id)
        {
            self.archive_thread(id, &replacement, true, now)?;
        }
        Ok(true)
    }
    pub fn stop(&mut self, id: &str) -> Result<Effect> {
        let target = self.target(id)?;
        let run = self
            .sessions
            .get_mut(id)
            .expect("validated")
            .run
            .as_mut()
            .ok_or(Error::Stale)?;
        if run.stopping {
            return Err(Error::Busy);
        }
        run.stopping = true;
        let effect = self.effect(target.clone(), EffectKind::Stop);
        self.pending.insert(effect.id, Pending::Stop(target));
        Ok(effect)
    }
    /// Keep Waiting or Restart Turn on a live turn whose provider went quiet.
    pub fn resolve_stall(&mut self, id: &str, restart: bool) -> Result<Effect> {
        let target = self.target(id)?;
        let s = self.sessions.get_mut(id).expect("validated");
        if s.run.as_ref().is_none_or(|r| r.stopping) || s.stalled.take().is_none() {
            return Err(Error::Stale);
        }
        Ok(self.effect(target, EffectKind::ResolveStall { restart }))
    }
    pub fn choose_answer(
        &mut self,
        thread: &str,
        step: &str,
        question: &str,
        option: &str,
    ) -> Result<()> {
        let s = self
            .sessions
            .get_mut(thread)
            .ok_or_else(|| Error::UnknownId(thread.into()))?;
        let value = s
            .question(step)
            .ok_or_else(|| Error::UnknownId(step.into()))?
            .clone();
        s.questions
            .entry(step.into())
            .or_default()
            .choose(&value, question, option)
    }
    pub fn type_answer(
        &mut self,
        thread: &str,
        step: &str,
        question: &str,
        text: String,
    ) -> Result<()> {
        let s = self
            .sessions
            .get_mut(thread)
            .ok_or_else(|| Error::UnknownId(thread.into()))?;
        let value = s
            .question(step)
            .ok_or_else(|| Error::UnknownId(step.into()))?
            .clone();
        s.questions
            .entry(step.into())
            .or_default()
            .type_answer(&value, question, text)
    }
    pub fn answer_at(&mut self, thread: &str, step: &str, skip: bool, now: u64) -> Result<Effect> {
        let s = self.session(thread)?;
        let value = s
            .question(step)
            .ok_or_else(|| Error::UnknownId(step.into()))?;
        let answers = s
            .questions
            .get(step)
            .cloned()
            .unwrap_or_default()
            .submit(value, skip)?;
        self.deliver_answer(thread, step, answers, now)
    }
    fn deliver_answer(
        &mut self,
        thread: &str,
        step: &str,
        answers: Answers,
        now: u64,
    ) -> Result<Effect> {
        let target = self.target(thread)?;
        let s = self.session_mut(thread)?;
        let value = s
            .question(step)
            .ok_or_else(|| Error::UnknownId(step.into()))?
            .clone();
        if value["status"] != "open" || value["transport"] == "reply" && target.run.is_none() {
            return Err(Error::Stale);
        }
        let shown = shown_answers(&value, &answers);
        s.change_question(step, |v| {
            v["status"] = json!("answered");
            v["answers"] = shown;
        })?;
        s.questions.remove(step);
        let effect = if value["transport"] == "message" {
            // Exact tagged follow-up grammar, including private-answer masking.
            let questions = value["questions"]
                .as_array()
                .ok_or(Error::Invalid("questions"))?;
            let reply = questions
                .iter()
                .map(|q| {
                    let id = q["id"].as_str().unwrap_or_default();
                    let response = if q["secret"] == true {
                        "(answered privately)".into()
                    } else {
                        let a = answers.get(id).map(|a| a.join(", ")).unwrap_or_default();
                        if a.is_empty() { "No answer".into() } else { a }
                    };
                    format!(
                        "{}\n→ {}",
                        q["question"].as_str().unwrap_or_default(),
                        response
                    )
                })
                .collect::<Vec<_>>()
                .join("\n\n");
            let text = format!(
                "Answering your question{}:\n\n{}",
                if questions.len() == 1 { "" } else { "s" },
                reply
            );
            let draft = std::mem::take(&mut self.session_mut(thread)?.draft);
            self.session_mut(thread)?.draft = Draft::from_legacy(&text, &[])?;
            let (run, request) = if let Some(r) = &self.session(thread)?.run {
                (r.id.clone(), r.request_id.clone())
            } else {
                static NEXT_RUN: std::sync::atomic::AtomicU64 =
                    std::sync::atomic::AtomicU64::new(1);
                let id = NEXT_RUN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                (
                    format!("agentpanel-reply-run-{id}"),
                    format!("agentpanel-reply-request-{id}"),
                )
            };
            let result = self.submit(thread, &run, &request, now);
            self.session_mut(thread)?.draft = draft;
            match result {
                Ok(effect) => effect,
                Err(e) => {
                    self.session_mut(thread)?
                        .change_question(step, |q| *q = value)?;
                    return Err(e);
                }
            }
        } else {
            self.effect(
                target,
                EffectKind::Answer {
                    question: step.into(),
                    request_id: value["requestId"].as_str().map(str::to_owned),
                    transport: "reply".into(),
                    answers: PrivateAnswers(answers),
                },
            )
        };
        self.pending.insert(
            effect.id,
            Pending::Answer {
                target: effect.target.clone(),
                question: step.into(),
            },
        );
        Ok(effect)
    }
    /// Effect completions carry the exact id issued by this model. Late replies
    /// cannot grant access to a newer run or acknowledge another thread's work.
    pub fn acknowledge(&mut self, id: u64, accepted: bool) -> Result<()> {
        let pending = self.pending.remove(&id).ok_or(Error::Stale)?;
        let target = match &pending {
            Pending::Answer { target, .. }
            | Pending::Consent(target)
            | Pending::Stop(target)
            | Pending::Task { target, .. }
            | Pending::Apply(target)
            | Pending::Undo(target)
            | Pending::Import { target, .. } => target,
        };
        let s = self.sessions.get_mut(&target.thread).ok_or(Error::Stale)?;
        let current_run = s.run.as_ref().map(|r| r.id.clone());
        let settled_host_action = matches!(
            &pending,
            Pending::Apply(_) | Pending::Undo(_) | Pending::Import { .. } | Pending::Answer { .. }
        ) && current_run.is_none()
            && target.run == s.last_run;
        if target.run != current_run && !settled_host_action {
            return Err(Error::Stale);
        }
        match pending {
            Pending::Answer { question, .. } if !accepted => s.change_question(&question, |v| {
                v["status"] = json!("closed");
                v.as_object_mut().expect("object").remove("answers");
            })?,
            Pending::Consent(_) if accepted => {
                s.settings.access = Access::Computer;
                s.computer_consent = true;
                s.settings_dirty = true;
                s.access_dirty = true;
            }
            Pending::Stop(_) if !accepted => {
                if let Some(run) = &mut s.run {
                    run.stopping = false;
                }
                s.stop_error = Some("stop_failed".into());
            }
            Pending::Task { task, .. } => {
                s.disclosures.remove(&format!("stopping:{task}"));
                if !accepted {
                    s.stop_error = Some(task);
                }
            }
            Pending::Apply(_) => {
                s.applying = false;
                s.phase = if accepted {
                    s.plan = None;
                    Phase::Result
                } else {
                    Phase::Preview
                };
            }
            Pending::Undo(_) => {
                s.applying = false;
                if accepted {
                    s.archive_result()?;
                    s.result_message = None;
                    s.result = None;
                    s.phase = Phase::Prompt;
                }
            }
            Pending::Import { path, .. } => {
                if let Some(result) = &mut s.result
                    && let Some(a) = result["artifacts"]
                        .as_array_mut()
                        .and_then(|a| a.iter_mut().find(|v| v["path"] == path))
                {
                    a["importing"] = json!(false);
                    a["imported"] = json!(accepted);
                }
            }
            _ => {}
        }
        Ok(())
    }
    pub fn set_provider(
        &mut self,
        id: &str,
        provider: Provider,
        model: String,
        catalog: Catalog,
    ) -> Result<()> {
        let s = self
            .sessions
            .get_mut(id)
            .ok_or_else(|| Error::UnknownId(id.into()))?;
        if s.run.is_some() || s.applying {
            return Err(Error::Busy);
        }
        if !catalog.providers.iter().any(|(p, _)| p == provider.name()) {
            return Err(Error::Invalid("provider"));
        }
        if !(catalog.accepts(&model)
            || provider == Provider::Claude && crate::input::valid_claude_id(&model))
        {
            return Err(Error::Invalid("provider model"));
        }
        s.settings_dirty = true;
        s.provider_unset = false;
        s.settings.provider = provider;
        s.settings.model = model;
        s.settings.effort.clear();
        s.catalog = catalog;
        Ok(())
    }
    /// A thread whose record names no provider takes the host's default
    /// (the onboarding choice, else the sign-ins: `pm_builtins`'s
    /// `default_provider`), its default model, unsaved: the person's own
    /// pick, a send or any settings change saves a provider. True when it
    /// changed the thread.
    pub fn adopt_default_provider(
        &mut self,
        id: &str,
        provider: Provider,
        catalog: Catalog,
    ) -> Result<bool> {
        let s = self
            .sessions
            .get_mut(id)
            .ok_or_else(|| Error::UnknownId(id.into()))?;
        if !s.provider_unset
            || s.settings_dirty
            || s.run.is_some()
            || s.applying
            || s.settings.provider == provider
            || !catalog.providers.iter().any(|(p, _)| p == provider.name())
        {
            return Ok(false);
        }
        s.settings.provider = provider;
        s.settings.model.clear();
        s.settings.effort.clear();
        s.catalog = catalog;
        Ok(true)
    }
    pub fn set_model(&mut self, id: &str, model: String, effort: String) -> Result<()> {
        let s = self
            .sessions
            .get_mut(id)
            .ok_or_else(|| Error::UnknownId(id.into()))?;
        if !(s.catalog.accepts(&model)
            || s.settings.provider == Provider::Claude && crate::input::valid_claude_id(&model))
        {
            return Err(Error::Invalid("model or effort"));
        }
        // Each model takes its own efforts. A model change keeps the effort
        // (the one saved or the one shown) when the new model takes it, else
        // falls back to that model's default; asking a model for an effort it
        // lacks fails.
        let changed = s.catalog.resolve(&model) != s.catalog.resolve(&s.settings.model);
        let shown = s
            .catalog
            .resolve_effort(&s.settings.model, &s.settings.effort);
        let mut effort = effort;
        if !s.catalog.efforts_for(&model).contains(&effort) {
            if !(changed || effort == s.settings.effort || effort == shown) {
                return Err(Error::Invalid("model or effort"));
            }
            effort = String::new();
        }
        s.settings_dirty = true;
        s.settings.model = model;
        s.settings.effort = effort;
        Ok(())
    }
    pub fn set_catalog(&mut self, id: &str, catalog: Catalog) -> Result<()> {
        self.sessions
            .get_mut(id)
            .ok_or_else(|| Error::UnknownId(id.into()))?
            .catalog = catalog;
        Ok(())
    }
    pub fn set_access(&mut self, id: &str, permission: &str) -> Result<Option<Effect>> {
        let target = self.target(id)?;
        if permission == "full" {
            // Full access with the person's consent stays; without it (a
            // thread that reached it otherwise) the card asks again.
            let s = self.session(id)?;
            if s.settings.access == Access::Computer && s.computer_consent {
                return Ok(None);
            }
            if self
                .pending
                .values()
                .any(|p| matches!(p, Pending::Consent(t) if t.thread == id))
            {
                return Err(Error::Busy);
            }
            let effect = self.effect(target.clone(), EffectKind::ComputerConsent);
            self.pending.insert(effect.id, Pending::Consent(target));
            return Ok(Some(effect));
        }
        let s = self.sessions.get_mut(id).expect("validated");
        let revoke = s.settings.access == Access::Computer;
        s.computer_consent = false;
        match permission {
            "editor" => s.settings.access = Access::Editor,
            "supervised" | "auto" | "project" => {
                s.settings.access = Access::Project;
                if permission != "project" {
                    s.settings.approval = if permission == "supervised" {
                        ApprovalMode::Supervised
                    } else {
                        ApprovalMode::Auto
                    };
                }
            }
            _ => return Err(Error::Invalid("access permission")),
        }
        s.settings_dirty = true;
        s.access_dirty = true;
        // Invalidate pending consent when the person's choice changes.
        self.pending
            .retain(|_, p| !matches!(p, Pending::Consent(t) if t.thread == id));
        Ok(revoke.then(|| self.effect(target, EffectKind::RevokeComputerConsent)))
    }
    pub fn disclose(&mut self, thread: &str, row: &str, open: bool) -> Result<()> {
        let s = self
            .sessions
            .get_mut(thread)
            .ok_or_else(|| Error::UnknownId(thread.into()))?;
        if s.trace.rows.get(row).is_none() && s.conversation.get(row).is_none() {
            return Err(Error::UnknownId(row.into()));
        }
        s.disclosures.insert(row.into(), open);
        Ok(())
    }
    pub fn apply_plan(&mut self, thread: &str) -> Result<Effect> {
        self.no_apply()?;
        let mut target = self.target(thread)?;
        target.run = self.session(thread)?.last_run().map(str::to_owned);
        let s = self.sessions.get_mut(thread).expect("validated");
        if s.run.is_some() || s.archiving {
            return Err(Error::Busy);
        }
        if s.phase != Phase::Preview {
            return Err(Error::Stale);
        }
        let plan = s.plan.clone().ok_or(Error::Stale)?;
        s.applying = true;
        let effect = self.effect(target.clone(), EffectKind::ApplyPlan(plan));
        self.pending.insert(effect.id, Pending::Apply(target));
        Ok(effect)
    }
    pub fn dismiss_plan(&mut self, thread: &str) -> Result<()> {
        let s = self
            .sessions
            .get_mut(thread)
            .ok_or_else(|| Error::UnknownId(thread.into()))?;
        if s.applying {
            return Err(Error::Busy);
        }
        s.plan = None;
        s.phase = if s.run.is_some() {
            Phase::Running
        } else {
            Phase::Prompt
        };
        Ok(())
    }
    /// Verification limits are readable even when no result receipt was available.
    pub fn host_notice(&mut self, thread: &str, run: &str, text: &str) -> Result<()> {
        let s = self.sessions.get_mut(thread).ok_or(Error::Stale)?;
        if s.last_run.as_deref() != Some(run) {
            return Err(Error::Stale);
        }
        s.append(json!({"role":"assistant","text":text}))?;
        Ok(())
    }
    /// A native preview is bound to the originating run and document publication.
    pub fn host_plan(&mut self, thread: &str, run: &str, plan: Value) -> Result<()> {
        let s = self.sessions.get_mut(thread).ok_or(Error::Stale)?;
        if s.run
            .as_ref()
            .map(|r| r.id.as_str())
            .or(s.last_run.as_deref())
            != Some(run)
        {
            return Err(Error::Stale);
        }
        s.plan = Some(plan);
        s.phase = Phase::Preview;
        Ok(())
    }
    /// A host receipt is bound to this thread's exact current or last run.
    pub fn host_result(&mut self, thread: &str, run: &str, result: Value) -> Result<()> {
        let s = self.sessions.get_mut(thread).ok_or(Error::Stale)?;
        if s.run
            .as_ref()
            .map(|r| r.id.as_str())
            .or(s.last_run.as_deref())
            != Some(run)
        {
            return Err(Error::Stale);
        }
        s.archive_result()?;
        s.result_message = None;
        s.result = Some(result);
        if s.run.is_none() {
            s.phase = Phase::Result;
        }
        Ok(())
    }
    pub fn keep_result(&mut self, thread: &str) -> Result<()> {
        self.no_apply()?;
        let s = self
            .sessions
            .get_mut(thread)
            .ok_or_else(|| Error::UnknownId(thread.into()))?;
        if s.run.is_some() || s.archiving {
            return Err(Error::Busy);
        }
        if s.phase != Phase::Result || s.result.is_none() {
            return Err(Error::Stale);
        }
        s.archive_result()?;
        s.result = None;
        s.result_message = None;
        s.phase = if s.run.is_some() {
            Phase::Running
        } else {
            Phase::Prompt
        };
        Ok(())
    }
    pub fn undo_result(&mut self, thread: &str) -> Result<Effect> {
        self.no_apply()?;
        let mut target = self.target(thread)?;
        target.run = self.session(thread)?.last_run().map(str::to_owned);
        let s = self.session(thread)?;
        if s.run.is_some() || s.archiving {
            return Err(Error::Busy);
        }
        if s.phase != Phase::Result {
            return Err(Error::Stale);
        }
        let result = s.result.clone().ok_or(Error::Stale)?;
        self.sessions.get_mut(thread).expect("validated").applying = true;
        let effect = self.effect(target.clone(), EffectKind::UndoResult(result));
        self.pending.insert(effect.id, Pending::Undo(target));
        Ok(effect)
    }
    pub fn stop_task(&mut self, thread: &str, row: &str) -> Result<Effect> {
        let target = self.target(thread)?;
        let s = self.sessions.get_mut(thread).expect("validated");
        let value = s
            .step(row)
            .ok_or_else(|| Error::UnknownId(row.into()))?
            .clone();
        if value["status"] != "running" || !value["task"].is_object() {
            return Err(Error::Stale);
        }
        if s.disclosures.contains_key(&format!("stopping:{row}")) {
            return Err(Error::Busy);
        }
        let request_id = value["task"]["requestId"]
            .as_str()
            .ok_or(Error::Invalid("task request"))?
            .into();
        let task = value["task"]["taskId"]
            .as_str()
            .ok_or(Error::Invalid("task id"))?
            .into();
        s.disclosures.insert(format!("stopping:{row}"), true);
        let effect = self.effect(target.clone(), EffectKind::StopTask { task, request_id });
        self.pending.insert(
            effect.id,
            Pending::Task {
                target,
                task: row.into(),
            },
        );
        Ok(effect)
    }
    /// publish_visual_reply: the reply joins this run's latest assistant
    /// message (main's one attachment group per response) or starts one, and
    /// is saved before success is reported. Four per run, as on main.
    pub fn add_visual_reply(
        &mut self,
        store: &mut impl Store,
        thread: &str,
        artifact: Value,
        now: u64,
    ) -> Result<()> {
        let run = artifact["runId"].clone();
        let mut next = self.clone();
        let s = next.session_mut(thread)?;
        let published = s
            .conversation
            .values()
            .flat_map(|m| m["visualReplies"].as_array().into_iter().flatten())
            .filter(|v| v["runId"] == run)
            .count();
        if published >= pm_agents::visual::MAX_PER_RUN {
            return Err(Error::Invalid("four visual replies"));
        }
        let group = s.conversation.last().filter(|m| {
            m.value["role"] == "assistant"
                && m.value["error"] != true
                && m.value["visualReplies"]
                    .as_array()
                    .is_none_or(|v| v.iter().all(|r| r["runId"] == run))
        });
        match group.map(|m| m.id.clone()) {
            Some(id) => {
                s.conversation.update(&id, |m| {
                    if !m["visualReplies"].is_array() {
                        m["visualReplies"] = json!([]);
                    }
                    m["visualReplies"].as_array_mut().unwrap().push(artifact);
                })?;
            }
            None => {
                s.append(json!({"role":"assistant","text":"","visualReplies":[artifact]}))?;
            }
        }
        next.save(store, now)?;
        *self = next;
        Ok(())
    }
    /// A saved visual reply, by id, for the viewer.
    pub fn visual_reply(&self, thread: &str, id: &str) -> Result<Value> {
        self.session(thread)?
            .conversation
            .values()
            .flat_map(|m| m["visualReplies"].as_array().into_iter().flatten())
            .find(|v| v["id"] == id)
            .cloned()
            .ok_or_else(|| Error::UnknownId(id.into()))
    }
    pub fn open_attachment(&mut self, thread: &str, id: &str) -> Result<Effect> {
        let target = self.target(thread)?;
        let session = self.session(thread)?;
        let archived = session
            .conversation
            .values()
            .flat_map(|r| r["attachments"].as_array().into_iter().flatten())
            .find(|a| a["id"].as_str() == Some(id))
            .cloned()
            .and_then(|a| crate::composer::Attachment::from_record(a).ok());
        let file = session
            .draft
            .attachment(id)
            .or(archived.as_ref())
            .ok_or_else(|| Error::UnknownId(id.into()))?;
        if !file.previewable()
            && !file.payload_available()
            && !file.record()["sourcePath"].is_string()
            && file.record()["payloadStored"] != true
        {
            return Err(Error::MissingPayload(id.into()));
        }
        let kind = EffectKind::OpenAttachment {
            attachment: file.record().clone(),
            preview: file.previewable(),
            restore_focus: id.into(),
        };
        Ok(self.effect(target, kind))
    }
    pub fn artifact(&mut self, thread: &str, path: &str, import: bool) -> Result<Effect> {
        let target = self.target(thread)?;
        let s = self.sessions.get_mut(thread).expect("validated");
        let artifact = s
            .result
            .as_mut()
            .and_then(|r| r["artifacts"].as_array_mut())
            .and_then(|a| a.iter_mut().find(|v| v["path"] == path))
            .ok_or_else(|| Error::UnknownId(path.into()))?;
        if import && (artifact["importing"] == true || artifact["imported"] == true) {
            return Err(Error::Busy);
        }
        if import {
            artifact["importing"] = json!(true);
        }
        let kind = if import {
            EffectKind::ImportArtifact(artifact.clone())
        } else {
            EffectKind::RevealArtifact(artifact.clone())
        };
        let effect = self.effect(target.clone(), kind);
        if import {
            self.pending.insert(
                effect.id,
                Pending::Import {
                    target,
                    path: path.into(),
                },
            );
        }
        Ok(effect)
    }
    pub fn host_settings(&mut self, thread: &str, page: SettingsPage) -> Result<Effect> {
        let target = self.target(thread)?;
        Ok(self.effect(target, EffectKind::OpenSettings(page)))
    }
    pub fn host_speech_settings(&mut self, thread: &str) -> Result<Effect> {
        let target = self.target(thread)?;
        Ok(self.effect(target, EffectKind::OpenSpeechSettings))
    }
    /// Aero on Free: Checkout for the plan the account can buy.
    pub fn host_subscribe(&mut self, thread: &str) -> Result<Effect> {
        let target = self.target(thread)?;
        Ok(self.effect(target, EffectKind::Subscribe))
    }
    pub fn host_action(&mut self, thread: &str, action: ShellAction) -> Result<Effect> {
        let target = self.target(thread)?;
        Ok(self.effect(target, EffectKind::Shell(action)))
    }
}
fn host(e: io::Error) -> Error {
    Error::Host(e.to_string())
}

impl Panel {
    /// Small machine-readable inspection surface. Payloads and private answer
    /// drafts are intentionally separate; row pages are requested by id/range.
    pub fn inspect(&self, thread: &str) -> Result<Value> {
        let s = self.session(thread)?;
        Ok(
            json!({"projectId":self.project,"threadId":thread,"phase":format!("{:?}",s.phase).to_lowercase(),"runId":s.run.as_ref().map(|r|&r.id),"messageCount":s.conversation.len(),"liveRowCount":s.trace.rows.len(),"backgroundRuns":self.background_runs(),"sendable":s.draft.sendable(),"composerDisabled":s.composer_disabled(),"applying":s.applying,"archiving":s.archiving,"stopError":s.stop_error,"saveError":self.save_error,"attachments":s.draft.attachments().map(|a|json!({"id":a.id(),"name":a.name(),"type":a.record()["type"],"payloadAvailable":a.payload_available(),"thumbnail":a.record()["thumbnail"],"duration":a.record()["duration"],"screenPick":a.record()["screenPick"],"caption":a.record()["caption"],"width":a.record()["width"],"height":a.record()["height"]})).collect::<Vec<_>>()}),
        )
    }
    /// Source: spatial.ts:710–727, threads.ts:100–108. An old asynchronous title
    /// response cannot rename a conversation with a different original request.
    pub fn generated_title(
        &mut self,
        thread: &str,
        first_request: &str,
        value: &str,
        now: u64,
    ) -> Result<bool> {
        let s = self.session(thread)?;
        let original = s
            .conversation
            .values()
            .find(|m| m["role"] == "user")
            .and_then(|m| m["text"].as_str());
        if original != Some(first_request) {
            return Ok(false);
        }
        let flat = value.split_whitespace().collect::<Vec<_>>().join(" ");
        let trimmed = flat.trim_matches(|c: char| c.is_whitespace() || "#>*`\"“”".contains(c));
        let title = pm_agents::trace::truncate(trimmed, 64).trim().to_owned();
        if title.is_empty() {
            return Ok(false);
        }
        // Snapshot admitted messages before recording the generated title's
        // timestamp, so the next checkpoint doesn't date them a second time.
        self.capture(thread, now)?;
        let record = self.archive.thread_mut(thread).ok_or(Error::Stale)?;
        record["title"] = json!(title);
        record["updatedAt"] = json!(now);
        Ok(true)
    }
}

impl Panel {
    /// Agent/MCP follow-up without replacing the person's visible draft, files,
    /// selection or local Undo. It uses the exact same send/steer admission.
    pub fn send_message(
        &mut self,
        thread: &str,
        text: &str,
        files: &[Value],
        run: &str,
        request: &str,
        now: u64,
    ) -> Result<Effect> {
        let message = Draft::from_legacy(text, files)?;
        let s = self.session_mut(thread)?;
        let draft = std::mem::replace(&mut s.draft, message);
        let result = self.submit(thread, run, request, now);
        self.session_mut(thread)?.draft = draft;
        result
    }
    /// Ordinary background conversation creation never selects/reuses the visible
    /// blank thread. Source: spatial.ts thread_launch path, orchestration-spec.ts:52.
    /// Computer consent is intentionally not inherited (one-run authority).
    pub fn launch_background(&mut self, id: &str, now: u64) -> Result<()> {
        self.no_apply()?;
        if id.is_empty()
            || id.len() > 120
            || !id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
        {
            return Err(Error::Invalid("thread id"));
        }
        if self.archive.raw()["threads"]
            .as_array()
            .into_iter()
            .flatten()
            .chain(
                self.archive.raw()["archivedThreads"]
                    .as_array()
                    .into_iter()
                    .flatten(),
            )
            .any(|t| t["id"] == id)
        {
            return Err(Error::Invalid("duplicate thread id"));
        }
        let active = self.session(self.active_id())?;
        let mut settings = active.settings.clone();
        if settings.access == Access::Computer {
            settings.access = Access::Project;
        }
        let catalog = active.catalog.clone();
        let record = pm_agents::persistence::new_thread(id, now);
        let mut session = Session::from_record(&record)?;
        session.settings = settings;
        session.settings_dirty = true;
        session.catalog = catalog;
        let mut archive = self.archive.raw().clone();
        archive["threads"]
            .as_array_mut()
            .ok_or(Error::Invalid("threads"))?
            .insert(0, record);
        struct Seed(Value);
        impl Store for Seed {
            fn get(&mut self, _: &str) -> io::Result<Option<Value>> {
                Ok(Some(self.0.clone()))
            }
            fn set(&mut self, _: &str, _: &Value) -> io::Result<()> {
                Err(io::Error::other("read_only_seed"))
            }
        }
        let archive = Threads::load(&mut Seed(archive), &self.project, id, now).map_err(host)?;
        self.archive = archive;
        self.sessions.insert(id.into(), session);
        Ok(())
    }
}

#[cfg(test)]
mod consent_tests {
    use super::*;
    use std::{collections::BTreeMap, io};
    #[derive(Default)]
    struct Memory(BTreeMap<String, Value>);
    impl Store for Memory {
        fn get(&mut self, key: &str) -> io::Result<Option<Value>> {
            Ok(self.0.get(key).cloned())
        }
        fn set(&mut self, key: &str, value: &Value) -> io::Result<()> {
            self.0.insert(key.into(), value.clone());
            Ok(())
        }
    }
    #[test]
    fn a_saved_aero_thread_loads_and_an_unknown_provider_is_refused() {
        let record = |provider: &str| {
            json!({"id":"t","provider":provider,"conversation":[],"trace":[],"composerDraft":""})
        };
        let aero = Session::from_record(&record("aero"));
        assert!(aero.is_ok(), "{:?}", aero.err());
        assert!(Session::from_record(&record("bogus")).is_err());
    }
    #[test]
    fn launcher_attention_tracks_pending_consent_without_a_run() {
        let mut panel = Panel::load(&mut Memory::default(), "p", "t", 0).unwrap();
        assert!(!panel.launcher_attention("t"));
        let ask = panel.set_access("t", "full").unwrap().unwrap();
        assert!(panel.session("t").unwrap().run.is_none());
        assert!(panel.launcher_attention("t"));
        panel.acknowledge(ask.id, true).unwrap();
        assert!(!panel.launcher_attention("t"));
    }
    #[test]
    fn full_access_without_the_persons_consent_asks_again_instead_of_failing() {
        let mut p = Panel::load(&mut Memory::default(), "p", "t", 0).unwrap();
        // Accepted on its card: the thread runs with consent.
        let ask = p.set_access("t", "full").unwrap().unwrap();
        p.acknowledge(ask.id, true).unwrap();
        assert!(p.session("t").unwrap().computer_consent);
        // Full access reached without it (any path but the card): Send
        // shows the card again and keeps the draft, no run, no error.
        p.sessions.get_mut("t").unwrap().computer_consent = false;
        p.draft_mut("t").unwrap().insert_text("go", 1, false);
        let effect = p.submit("t", "run1", "request1", 2).unwrap();
        assert!(matches!(effect.kind, EffectKind::ComputerConsent));
        let s = p.session("t").unwrap();
        assert!(s.run.is_none());
        assert_eq!(s.draft.legacy().0, "go");
        // Accepted again: Send starts the run.
        p.acknowledge(effect.id, true).unwrap();
        let send = p.submit("t", "run1", "request1", 3).unwrap();
        assert!(matches!(send.kind, EffectKind::Send { .. }));
    }
    #[test]
    fn a_restored_full_access_thread_asks_again() {
        let mut store = Memory::default();
        let mut p = Panel::load(&mut store, "p", "t", 0).unwrap();
        let ask = p.set_access("t", "full").unwrap().unwrap();
        p.acknowledge(ask.id, true).unwrap();
        p.save(&mut store, 1).unwrap();
        let mut restored = Panel::load(&mut store, "p", "blank", 2).unwrap();
        let s = restored.session("t").unwrap();
        assert!(!s.computer_consent, "consent is never saved");
        assert_ne!(s.settings.access, Access::Computer);
        assert!(matches!(
            restored.set_access("t", "full").unwrap().map(|e| e.kind),
            Some(EffectKind::ComputerConsent)
        ));
    }
}

#[path = "recovery.rs"]
mod recovery;
