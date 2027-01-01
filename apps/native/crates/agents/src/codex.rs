//! Multiplexed App Server state machine. No IO, clocks or UI dependencies.
use crate::{
    Access, Effects, Event, RunResult,
    approvals::{Approvals, question_card},
    continuation_guard::{self, ToolEffect, TurnGuardInput},
    protocol::{initialize, method_is, normalized_type},
    text,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

pub const CONTEXT_EXHAUSTED: &str = "This conversation is too long for the model, even after compacting it. Start a new thread to continue.";
/// How long a live turn may hear nothing from ChatGPT before the panel says
/// so (and offers Keep Waiting or Restart Turn), and before the turn is
/// interrupted and continued once on its own. Thinking, or writing a long
/// file, is quiet for half a minute and more: that is not worth an alert.
pub const STALL_NOTICE_MS: u64 = 90_000;
pub const STALL_RESTART_MS: u64 = 180_000;
pub const STILL_WAITING: &str = "Still waiting on ChatGPT…";
pub const STALL_RESTARTING: &str =
    "ChatGPT sent nothing for 3 minutes. Asking it to pick up where it stopped…";
pub const STALL_NOTE: &str = "Your previous attempt stalled: nothing arrived from the model for 3 minutes, so Powermove interrupted it. Continue the request from where you stopped, without repeating work that already finished.";
pub const RESTART_NOTE: &str = "Your previous attempt went quiet, so the person restarted it. Continue the request from where you stopped, without repeating work that already finished.";
pub const RESTARTING: &str = "Restarting the turn where it stopped…";
/// The panel's `stalled` state: set when a live turn has heard nothing for
/// `STALL_NOTICE_MS`, cleared when anything arrives or the turn restarts.
fn stall_trace(stalled: bool, silent: u64) -> Value {
    if stalled {
        json!({"kind":"stall","stalled":true,"silentMs":silent})
    } else {
        json!({"kind":"stall","stalled":false})
    }
}
pub const STALLED: &str = "ChatGPT sent nothing for 3 minutes, twice, so Powermove stopped this reply. Try again in a moment.";
#[derive(Clone, Copy)]
struct Watchdog {
    notice: u64,
    restart: u64,
}
impl Default for Watchdog {
    fn default() -> Self {
        Self {
            notice: STALL_NOTICE_MS,
            restart: STALL_RESTART_MS,
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Run {
    pub id: String,
    pub cwd: String,
    pub prompt: String,
    pub model: Option<String>,
    pub reasoning_effort: Option<String>,
    pub schema: Option<Value>,
    #[serde(default)]
    pub image_paths: Vec<String>,
    #[serde(default = "empty_config")]
    pub config: Value,
    /// Explicit resume is for a caller which has NOT already supplied history.
    pub resume_thread: Option<String>,
    /// What a new thread runs when `resume_thread` can't be resumed: the
    /// whole request, with the history the resumed thread would have held.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fresh_prompt: Option<String>,
    /// Project / Full access: the autonomous sandbox and approval policy.
    /// `None` is the read-only Composition editor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<Project>,
    /// A turn the host sent on its own (a repair after failed checks).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub automated: bool,
}
/// How an autonomous (Project or Full access) run is sandboxed and approved.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Project {
    pub access: Access,
    /// Supervised: sandbox escapes ask the user. Auto: the reviewer settles them.
    pub supervised: bool,
}
const PROJECT_PERMISSIONS: &str = "powermove";
impl Project {
    fn computer(&self) -> bool {
        self.access == Access::Computer
    }
    fn approval_policy(&self) -> &'static str {
        if self.computer() {
            "never"
        } else {
            "on-request"
        }
    }
    fn reviewer(&self) -> &'static str {
        if self.computer() || self.supervised {
            "user"
        } else {
            "auto_review"
        }
    }
    /// Project access layers the workspace sandbox (with network) as config.
    fn config(&self, base: &Value) -> Value {
        let mut config = base.clone();
        config["web_search"] = json!("live");
        for feature in unused_features(self.computer()) {
            config["features"][feature] = json!(false);
        }
        if !self.computer() {
            config["default_permissions"] = json!(PROJECT_PERMISSIONS);
            config["permissions"] = json!({ (PROJECT_PERMISSIONS): {"extends":":workspace","network":{"enabled":true}} });
        }
        config
    }
}
/// Codex features a Powermove run has no use for. Each is described to the
/// model with every request, and their catalogs load while the run waits:
/// Codex's own subagents, goals and skills, which Powermove's tools stand in
/// for. Nothing stands in for connectors, plugins, browser and computer use:
/// those stay for a run the person gave the whole Mac.
pub(crate) fn unused_features(computer: bool) -> Vec<&'static str> {
    let mut out = vec!["multi_agent", "skill_search", "goals", "tool_suggest"];
    if !computer {
        out.extend(["apps", "plugins", "browser_use", "computer_use"]);
    }
    out
}
/// What a held run ([`Access::Held`]) closes besides: each gives the model a
/// tool of Codex's own, or runs or reads something of the person's setup.
pub(crate) const HELD_FEATURES: &[&str] = &[
    "unified_exec",
    "code_mode",
    "code_mode_host",
    "hooks",
    "memories",
    "image_generation",
    "sleep_tool",
    "shell_snapshot",
    "remote_plugin",
    "plugin_sharing",
    "recommended_plugins",
    "skill_mcp_dependency_install",
    "browser_use_external",
    "browser_use_full_cdp_access",
    "in_app_browser",
    "artifact",
    "multi_agent_v2",
    "workspace_dependencies",
    "model_catalog_lookup",
    "standalone_web_search",
    "web_search_request",
    "web_search_cached",
    "request_permissions_tool",
    "default_mode_request_user_input",
];
fn empty_config() -> Value {
    json!({"mcp_servers":{}})
}
/// One App Server message can be plain prose or a schema-wrapped reply.
#[derive(Clone)]
enum ReplyStream {
    Prefix { raw: String, matched: usize },
    Plain,
    Reply { escape: String },
    Done,
}

impl Default for ReplyStream {
    fn default() -> Self {
        Self::Prefix { raw: String::new(), matched: 0 }
    }
}

impl ReplyStream {
    fn push(&mut self, delta: &str) -> String {
        const PREFIX: &[u8] = b"{\"reply\":\"";
        let mut output = String::new();
        for (offset, ch) in delta.char_indices() {
            match self {
                Self::Prefix { raw, matched } => {
                    if matches!(*matched, 0 | 1 | 8 | 9) && matches!(ch, ' ' | '\n' | '\r' | '\t') {
                        raw.push(ch);
                    } else if ch == char::from(PREFIX[*matched]) {
                        raw.push(ch);
                        *matched += 1;
                        if *matched == PREFIX.len() {
                            *self = Self::Reply { escape: String::new() };
                        }
                    } else {
                        output.push_str(raw);
                        output.push_str(&delta[offset..]);
                        *self = Self::Plain;
                        break;
                    }
                }
                Self::Plain => {
                    output.push_str(&delta[offset..]);
                    break;
                }
                Self::Reply { escape } if !escape.is_empty() => {
                    escape.push(ch);
                    let digits = escape.strip_prefix("\\u");
                    let ready = match digits {
                        None => true,
                        Some(digits) if digits.len() == 4 => !u16::from_str_radix(digits, 16)
                            .is_ok_and(|code| (0xd800..=0xdbff).contains(&code)),
                        Some(digits) => digits.len() >= 10,
                    };
                    if ready {
                        // Let the JSON decoder handle the escape and UTF-16 pair.
                        if let Ok(text) = serde_json::from_str::<String>(&format!("\"{escape}\"")) {
                            output.push_str(&text);
                        }
                        escape.clear();
                    }
                }
                Self::Reply { escape } => match ch {
                    '\\' => escape.push(ch),
                    '"' => *self = Self::Done,
                    _ => output.push(ch),
                },
                Self::Done => break,
            }
        }
        output
    }
}

#[derive(Clone)]
struct Turn {
    run: Run,
    thread: Option<String>,
    turn: Option<String>,
    final_text: String,
    streamed: BTreeSet<String>,
    reply_streams: BTreeMap<String, ReplyStream>,
    last_answer_item: Option<String>,
    answer_ended: bool,
    /// What the reply has said since its last boundary.
    answer: String,
    resume: Option<Resume>,
    /// A message that continues the cut-off reply, and what that reply said.
    carry: Option<(String, String)>,
    unscoped: bool,
    question_messages: BTreeSet<String>,
    asked_question_in_turn: bool,
    questions: BTreeMap<String, Value>,
    question_order: VecDeque<String>,
    queued: VecDeque<(Value, u64)>,
    approvals: BTreeMap<String, Approval>,
    reconnecting: bool,
    cancelled: bool,
    reported: bool,
    auto_continuations: u8,
    total_auto_continuations: u8,
    wrote_in_turn: bool,
    wrote_any_turn: bool,
    delegated_in_turn: bool,
    unverified_ui_mod: bool,
    deadline: u64,
    /// When anything last arrived for this run, or it last waited on
    /// something other than the model (the person, a tool, a turn id).
    heard: u64,
    /// Tool items started and not yet completed.
    tools: BTreeSet<String>,
    quiet: bool,
    /// The panel shows this turn as stalled (Keep Waiting, Restart Turn).
    stall_shown: bool,
    stalled: bool,
    restarting: bool,
    restart_note: &'static str,
}
impl Turn {
    /// Forget the last turn's reply stream before the next turn starts.
    fn next_turn(&mut self) {
        self.turn = None;
        self.answer_ended =
            self.answer_ended || !self.streamed.is_empty() || self.last_answer_item.is_some();
        self.final_text.clear();
        self.streamed.clear();
        self.reply_streams.clear();
        self.last_answer_item = None;
        self.aside();
        self.unscoped = false;
        self.tools.clear();
    }
    /// Work between two messages (a tool, a thought) separates them.
    fn aside(&mut self) {
        self.answer.clear();
        self.resume = None;
        self.carry = None;
    }
    /// A reconnect cuts the reply off; what streams next resumes it.
    fn retry(&mut self) {
        if let Some(r) = &mut self.resume {
            r.heard.clear();
        } else if !self.answer.is_empty() {
            self.resume = Some(Resume {
                item: self.last_answer_item.clone().unwrap_or_default(),
                said: self.answer.clone(),
                finished: self.answer_ended,
                heard: String::new(),
            });
        }
    }
    /// Whether this answer piece starts a new message, and what of it to
    /// show; `None` holds it while it may still repeat the cut-off reply.
    fn answer(&mut self, item: &str, prose: &str) -> Option<(bool, String)> {
        let Some(mut r) = self.resume.take().filter(|r| r.item != item) else {
            let other = self.answer_ended
                || (!item.is_empty()
                    && self
                        .last_answer_item
                        .as_ref()
                        .is_some_and(|prev| !prev.is_empty() && prev != item));
            return Some((other, prose.to_owned()));
        };
        r.heard.push_str(prose);
        if r.said.starts_with(r.heard.as_str()) {
            self.resume = Some(r);
            return None;
        }
        let shared: usize = r
            .said
            .chars()
            .zip(r.heard.chars())
            .take_while(|(a, b)| a == b)
            .map(|(a, _)| a.len_utf8())
            .sum();
        if shared == r.said.len() {
            return Some((false, r.heard.split_off(shared)));
        }
        let cut = !r.finished
            || r.said
                .trim_end_matches([' ', '\t'])
                .ends_with(|c: char| c.is_alphanumeric() || ",;(—–-".contains(c));
        if shared == 0 && cut {
            self.carry = Some((item.to_owned(), r.said));
            return Some((false, r.heard));
        }
        Some((true, r.heard))
    }
}
/// The reply a reconnect cut off, and what the retried stream said since:
/// Codex either continues it or says it again from the start.
#[derive(Clone)]
struct Resume {
    item: String,
    said: String,
    finished: bool,
    heard: String,
}
/// A sandbox-escape request held for the user's decision.
#[derive(Clone)]
struct Approval {
    rpc: Value,
    permissions: bool,
    granted: Value,
}
#[derive(Clone, Debug)]
enum Purpose {
    Initialize,
    Thread(String),
    Turn(String),
    Interrupt(String),
    /// A direction for the run's live turn, answered in `steered`.
    Steer(String, u64),
    Other,
}
struct Pending {
    purpose: Purpose,
    method: String,
    deadline: u64,
}
#[derive(Default)]
pub struct Client {
    ready: bool,
    started: bool,
    next: u64,
    pending: BTreeMap<u64, Pending>,
    turns: BTreeMap<String, Turn>,
    admission: VecDeque<String>,
    approvals: Approvals,
    steering: u64,
    awaited: Option<u64>,
    steered: Vec<(u64, bool)>,
    watchdog: Watchdog,
    /// Its run is held ([`crate::Access::Held`]): one that begins anything
    /// but a Powermove tool is ended there.
    held: bool,
}
/// What a held turn is made of. Any other item is a tool of Codex's own.
fn held_item(item: &Value) -> bool {
    match normalized_type(&item["type"]).as_str() {
        "usermessage" | "agentmessage" | "reasoning" | "plan" | "contextcompaction" | "error" => true,
        "mcptoolcall" => item["server"] == "powermove",
        _ => false,
    }
}
impl Client {
    pub(crate) fn held() -> Self {
        Self { held: true, ..Default::default() }
    }
    pub(crate) fn sequence(&self) -> u64 {
        self.next
    }
    /// The process already initialized. Retain its RPC sequence so a late
    /// response cannot answer a new request. A saved thread still needs to
    /// be resumed, now that the person has sent the message.
    pub(crate) fn loaded(&mut self, thread: Option<&str>, next: u64) -> Effects {
        self.ready = true;
        self.pending.clear();
        self.next = next;
        let run = self.admission[0].clone();
        let mut effects = Effects::default();
        effects.events.push(Event::Ready);
        let Some(thread) = thread else {
            self.start_thread(&run, 0, &mut effects);
            return effects;
        };
        self.turns.get_mut(&run).unwrap().thread = Some(thread.into());
        effects.events.push(Event::Session {
            run: run.clone(),
            id: thread.into(),
        });
        self.start_turn(&run, 0, &mut effects);
        effects
    }
    pub(crate) fn is_idle(&self) -> bool {
        self.ready && self.turns.is_empty()
    }
    /// The direction `steer` last took in: whether the turn took it is
    /// known only once the App Server answers (`take_steered`).
    pub fn take_awaited(&mut self) -> Option<u64> {
        self.awaited.take()
    }
    /// Directions answered since the last call, with whether the turn took
    /// each. A refusal, a timeout, a stop, or the turn ending first are all
    /// not taken.
    pub fn take_steered(&mut self) -> Vec<(u64, bool)> {
        std::mem::take(&mut self.steered)
    }

    pub fn start(&mut self, now: u64) -> Effects {
        let mut e = Effects::default();
        if !self.started {
            self.started = true;
            self.request("initialize", initialize(), Purpose::Initialize, now, &mut e);
        }
        e
    }
    fn request(
        &mut self,
        method: &str,
        params: Value,
        purpose: Purpose,
        now: u64,
        e: &mut Effects,
    ) {
        self.next += 1;
        self.pending.insert(
            self.next,
            Pending {
                purpose,
                method: method.into(),
                deadline: now.saturating_add(30_000),
            },
        );
        e.outgoing
            .push(json!({"method":method,"id":self.next,"params":params}));
    }
    pub fn run(&mut self, run: Run, now: u64) -> Result<Effects, String> {
        if !crate::valid_id(&run.id, 200) {
            return Err("Invalid run id".into());
        }
        if self.turns.contains_key(&run.id) {
            return Err(format!("A Codex run with id {} is already active.", run.id));
        }
        let id = run.id.clone();
        self.turns.insert(
            id.clone(),
            Turn {
                run,
                thread: None,
                turn: None,
                final_text: String::new(),
                streamed: BTreeSet::new(),
                reply_streams: BTreeMap::new(),
                last_answer_item: None,
                answer_ended: false,
                answer: String::new(),
                resume: None,
                carry: None,
                unscoped: false,
                question_messages: BTreeSet::new(),
                asked_question_in_turn: false,
                questions: BTreeMap::new(),
                question_order: VecDeque::new(),
                queued: VecDeque::new(),
                approvals: BTreeMap::new(),
                reconnecting: false,
                cancelled: false,
                reported: false,
                auto_continuations: 0,
                total_auto_continuations: 0,
                wrote_in_turn: false,
                wrote_any_turn: false,
                delegated_in_turn: false,
                unverified_ui_mod: false,
                deadline: now.saturating_add(3_600_000),
                heard: now,
                tools: BTreeSet::new(),
                quiet: false,
                stalled: false,
                restarting: false,
                stall_shown: false,
                restart_note: STALL_NOTE,
            },
        );
        self.admission.push_back(id.clone());
        let mut e = self.start(now);
        if self.ready {
            self.start_thread(&id, now, &mut e);
        }
        Ok(e)
    }
    fn start_thread(&mut self, id: &str, now: u64, e: &mut Effects) {
        let (method, params) = Self::thread_request(&self.turns[id].run);
        self.request(method, params, Purpose::Thread(id.into()), now, e);
    }

    pub(crate) fn thread_request(run: &Run) -> (&'static str, Value) {
        // A Project or Full access thread is kept for the panel thread's next
        // run to resume; Composition editor sessions stay ephemeral.
        let mut p = json!({"cwd":run.cwd,"approvalPolicy":"never","sandbox":"read-only","ephemeral":run.project.is_none(),"config":run.config,"serviceName":"powermove"});
        if let Some(project) = &run.project {
            p["approvalPolicy"] = json!(project.approval_policy());
            p["approvalsReviewer"] = json!(project.reviewer());
            p["config"] = project.config(&run.config);
            if project.computer() {
                p["sandbox"] = json!("danger-full-access");
            } else {
                p.as_object_mut().unwrap().remove("sandbox");
                p["permissions"] = json!(PROJECT_PERMISSIONS);
            }
        }
        if let Some(m) = &run.model {
            p["model"] = json!(m);
        }
        let method = if let Some(thread) = &run.resume_thread {
            p["threadId"] = json!(thread);
            p["excludeTurns"] = json!(true);
            "thread/resume"
        } else {
            "thread/start"
        };
        (method, p)
    }
    pub(crate) fn discard_resumes(&mut self) {
        for turn in self.turns.values_mut() {
            if turn.run.resume_thread.take().is_some()
                && let Some(fresh) = turn.run.fresh_prompt.take()
            {
                turn.run.prompt = fresh;
            }
        }
    }
    fn input(prompt: &str, images: &[String]) -> Value {
        let mut input = vec![json!({"type":"text","text":prompt})];
        input.extend(images.iter().map(|p| json!({"type":"localImage","path":p})));
        json!(input)
    }
    fn start_turn(&mut self, id: &str, now: u64, e: &mut Effects) {
        let (prompt, images) = {
            let t = &self.turns[id];
            (t.run.prompt.clone(), t.run.image_paths.clone())
        };
        self.start_turn_with(id, &prompt, &images, now, e);
    }
    fn start_turn_with(
        &mut self,
        id: &str,
        prompt: &str,
        images: &[String],
        now: u64,
        e: &mut Effects,
    ) {
        let t = &self.turns[id];
        let mut p = json!({"threadId":t.thread,"input":Self::input(prompt, images),"cwd":t.run.cwd,"approvalPolicy":"never","sandboxPolicy":{"type":"readOnly"}});
        if let Some(project) = &t.run.project {
            p["approvalPolicy"] = json!(project.approval_policy());
            p["approvalsReviewer"] = json!(project.reviewer());
            if project.computer() {
                p["sandboxPolicy"] = json!({"type":"dangerFullAccess"});
            } else {
                p.as_object_mut().unwrap().remove("sandboxPolicy");
                p["permissions"] = json!(PROJECT_PERMISSIONS);
            }
        }
        // Only a real schema: the API refuses an object schema without
        // `properties`, and agent replies are read as plain text.
        if let Some(schema) = &t.run.schema {
            p["outputSchema"] = schema.clone();
        }
        if let Some(m) = &t.run.model {
            p["model"] = json!(m);
        }
        if let Some(m) = &t.run.reasoning_effort {
            p["effort"] = json!(m);
        }
        self.request("turn/start", p, Purpose::Turn(id.into()), now, e);
    }
    pub fn steer(
        &mut self,
        id: &str,
        prompt: &str,
        images: &[String],
        now: u64,
    ) -> Result<Effects, String> {
        self.steering += 1;
        let token = self.steering;
        let t = self.turns.get_mut(id).ok_or("Unknown active run")?;
        if t.cancelled {
            return Err("The Codex run was cancelled.".into());
        }
        t.auto_continuations = 0;
        t.asked_question_in_turn = false;
        t.unverified_ui_mod = false;
        let input = Self::input(prompt, images);
        let mut e = Effects::default();
        if t.turn.is_none() {
            t.queued.push_back((input, token));
        } else {
            let p = json!({"threadId":t.thread,"expectedTurnId":t.turn,"input":input});
            self.request(
                "turn/steer",
                p,
                Purpose::Steer(id.into(), token),
                now,
                &mut e,
            );
        }
        self.awaited = Some(token);
        Ok(e)
    }
    pub fn answer(
        &mut self,
        id: &str,
        item: &str,
        answers: &BTreeMap<String, Vec<String>>,
    ) -> Option<Effects> {
        let t = self.turns.get_mut(id)?;
        if t.cancelled {
            return None;
        }
        if let Some(held) = t.approvals.remove(item) {
            let (allowed, _) = self.approvals.decide(
                id,
                answers.get("decision").map(Vec::as_slice).unwrap_or(&[]),
            );
            return Some(Effects {
                outgoing: vec![approval_response(&held, allowed)],
                ..Effects::default()
            });
        }
        let rpc = t.questions.remove(item)?;
        t.question_order.retain(|id| id != item);
        let answers: serde_json::Map<_, _> = answers
            .iter()
            .map(|(k, v)| (k.clone(), json!({"answers":v})))
            .collect();
        Some(Effects {
            outgoing: vec![json!({"id":rpc,"result":{"answers":answers}})],
            ..Effects::default()
        })
    }
    pub fn cancel(&mut self, id: &str, now: u64) -> Option<Effects> {
        let t = self.turns.get_mut(id)?;
        if t.cancelled {
            return Some(Effects::default());
        }
        t.cancelled = true;
        self.steered
            .extend(t.queued.drain(..).map(|(_, token)| (token, false)));
        let mut e = Effects::default();
        // A held approval would keep the turn from reaching its interruption.
        e.outgoing.extend(drain_approvals(t));
        if t.turn.is_some() {
            // Cancellation is complete when interruption settles, not when the
            // request enters our writer queue. No UI thread waits for that RPC.
            let p = json!({"threadId":t.thread,"turnId":t.turn});
            self.request(
                "turn/interrupt",
                p,
                Purpose::Interrupt(id.into()),
                now,
                &mut e,
            );
        } else if t.thread.is_some() {
            // turn/start is in flight. Report once now, but retain the turn as a
            // cleanup tombstone so its eventual identity can be interrupted.
            t.reported = true;
            for rpc in drain_questions(t) {
                e.outgoing.push(json!({"id":rpc,"result":{"answers":{}}}));
            }
            e.outgoing.extend(drain_approvals(t));
            e.events.push(Event::Completed {
                run: id.into(),
                result: cancelled(),
            });
        } else {
            self.finish(id, cancelled(), &mut e);
        }
        Some(e)
    }
    fn finish(&mut self, id: &str, result: RunResult, e: &mut Effects) {
        self.admission.retain(|r| r != id);
        if let Some(mut t) = self.turns.remove(id) {
            self.steered
                .extend(t.queued.drain(..).map(|(_, token)| (token, false)));
            for rpc in drain_questions(&mut t) {
                e.outgoing.push(json!({"id":rpc,"result":{"answers":{}}}));
            }
            e.outgoing.extend(drain_approvals(&mut t));
            self.approvals.close(id);
            if !t.reported {
                e.events.push(Event::Completed {
                    run: id.into(),
                    result,
                });
            }
        }
        // Drop run-owned requests at the same terminal boundary.
        let steered = &mut self.steered;
        self.pending.retain(|_, p| match &p.purpose {
            Purpose::Initialize | Purpose::Other => true,
            Purpose::Steer(r, token) => {
                if r == id {
                    steered.push((*token, false));
                }
                r != id
            }
            Purpose::Thread(r) | Purpose::Turn(r) | Purpose::Interrupt(r) => r != id,
        });
    }
    pub fn stopped(&mut self, reason: &str) -> Effects {
        let mut e = Effects::default();
        for id in self.admission.clone() {
            self.finish(&id, RunResult::failure(reason, false), &mut e);
        }
        for p in std::mem::take(&mut self.pending).into_values() {
            if let Purpose::Steer(_, token) = p.purpose {
                self.steered.push((token, false));
            }
        }
        self.ready = false;
        self.started = false;
        e.events.push(Event::Stopped(reason.into()));
        e
    }
    /// Events wait unread behind a slow panel, so no turn is silent.
    pub(crate) fn unread(&mut self, now: u64) {
        for t in self.turns.values_mut() {
            t.heard = now;
        }
    }
    /// A live turn that hears nothing is noticed, then interrupted and
    /// continued once; a second stall with no work in between ends the run.
    /// Waiting on the person, a tool or a turn id is not silence.
    fn watch(&mut self, now: u64, e: &mut Effects) {
        let watchdog = self.watchdog;
        let mut stalled = Vec::new();
        for (id, t) in &mut self.turns {
            if t.turn.is_none()
                || t.cancelled
                || t.reported
                || !t.questions.is_empty()
                || !t.approvals.is_empty()
                || !t.tools.is_empty()
            {
                t.heard = now;
                continue;
            }
            let silent = now.saturating_sub(t.heard);
            if silent >= watchdog.restart {
                stalled.push(id.clone());
            } else if silent >= watchdog.notice && !t.stall_shown && !t.restarting {
                t.quiet = true;
                t.stall_shown = true;
                e.progress(id, STILL_WAITING);
                e.trace(id, stall_trace(true, silent));
            }
        }
        for id in stalled {
            let Some(t) = self.turns.get_mut(&id) else {
                continue;
            };
            let again = t.stalled;
            t.stalled = true;
            if again {
                let p = json!({"threadId":t.thread,"turnId":t.turn});
                self.request("turn/interrupt", p, Purpose::Other, now, e);
                self.finish(&id, RunResult::failure(STALLED, false), e);
            } else {
                self.restart(&id, STALL_NOTE, STALL_RESTARTING, now, e);
            }
        }
    }
    /// Interrupts the live turn and continues its thread with `note` once the
    /// interruption settles.
    fn restart(&mut self, id: &str, note: &'static str, line: &str, now: u64, e: &mut Effects) {
        let Some(t) = self.turns.get_mut(id) else {
            return;
        };
        let p = json!({"threadId":t.thread,"turnId":t.turn});
        t.restarting = true;
        t.restart_note = note;
        t.quiet = true;
        t.heard = now;
        let shown = std::mem::take(&mut t.stall_shown);
        self.request("turn/interrupt", p, Purpose::Other, now, e);
        e.progress(id, line);
        if shown {
            e.trace(id, stall_trace(false, 0));
        }
    }
    /// The person's answer to a stalled turn: keep waiting on the model, or
    /// restart the turn where it stopped. A turn that is no longer stalled
    /// (its model spoke again first) is left alone.
    pub fn resolve_stall(&mut self, id: &str, restart: bool, now: u64) -> Option<Effects> {
        let t = self.turns.get_mut(id)?;
        let mut e = Effects::default();
        if t.turn.is_none() || t.cancelled || t.reported || t.restarting || !t.stall_shown {
            return Some(e);
        }
        if restart {
            self.restart(id, RESTART_NOTE, RESTARTING, now, &mut e);
        } else {
            t.stall_shown = false;
            t.heard = now;
            e.trace(id, stall_trace(false, 0));
        }
        Some(e)
    }
    pub fn tick(&mut self, now: u64) -> Effects {
        let mut e = Effects::default();
        self.watch(now, &mut e);
        let expired: Vec<_> = self
            .pending
            .iter()
            .filter(|(_, p)| now >= p.deadline)
            .map(|(id, _)| *id)
            .collect();
        for id in expired {
            if let Some(p) = self.pending.remove(&id) {
                let msg = format!("Codex App Server timed out while handling {}.", p.method);
                match p.purpose {
                    Purpose::Initialize => {
                        e.append(self.stopped(&msg));
                    }
                    Purpose::Thread(r) | Purpose::Turn(r) => {
                        self.finish(&r, RunResult::failure(msg, false), &mut e)
                    }
                    Purpose::Interrupt(r) => self.finish(&r, cancelled(), &mut e),
                    Purpose::Steer(_, token) => self.steered.push((token, false)),
                    Purpose::Other => e.events.push(Event::Warning(msg)),
                }
            }
        }
        for id in self
            .turns
            .iter()
            .filter(|(_, t)| now >= t.deadline)
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>()
        {
            if let Some(t) = self.turns.get(&id)
                && t.turn.is_some()
            {
                let p = json!({"threadId":t.thread,"turnId":t.turn});
                self.request("turn/interrupt", p, Purpose::Other, now, &mut e);
            }
            self.finish(
                &id,
                RunResult::failure("The coding agent took too long to respond.", false),
                &mut e,
            );
        }
        e
    }
    pub fn receive(&mut self, msg: Value, now: u64) -> Effects {
        let mut e = Effects::default();
        e.events.extend(crate::user_mcp::startup_warnings(&msg));
        // Server requests take precedence over response IDs, which may collide.
        if (msg["id"].is_number()
            || msg["id"]
                .as_str()
                .is_some_and(|s| !s.is_empty() && s.len() <= 200))
            && msg["method"].is_string()
        {
            self.server_request(&msg, &mut e);
            return e;
        }
        if let Some(id) = msg["id"].as_u64() {
            let Some(p) = self.pending.remove(&id) else {
                return e;
            };
            if msg["error"].is_object() {
                let err = app_error(&msg, "Codex App Server request failed.");
                // A thread that can't be resumed (its rollout is gone): the
                // run starts a new one with the whole request.
                if let Purpose::Thread(r) = &p.purpose
                    && let Some(t) = self.turns.get_mut(r)
                    && t.run.resume_thread.is_some()
                    && let Some(fresh) = t.run.fresh_prompt.take()
                {
                    t.run.resume_thread = None;
                    t.run.prompt = fresh;
                    let r = r.clone();
                    self.start_thread(&r, now, &mut e);
                    return e;
                }
                match p.purpose {
                    Purpose::Initialize => e.append(self.stopped(&err)),
                    Purpose::Thread(r) | Purpose::Turn(r) => {
                        self.finish(&r, RunResult::failure(err, false), &mut e)
                    }
                    Purpose::Interrupt(r) => self.finish(&r, cancelled(), &mut e),
                    Purpose::Steer(_, token) => self.steered.push((token, false)),
                    Purpose::Other => e.events.push(Event::Warning(err)),
                }
                return e;
            }
            match p.purpose {
                Purpose::Initialize => {
                    self.ready = true;
                    e.outgoing.push(json!({"method":"initialized","params":{}}));
                    e.events.push(Event::Ready);
                    for r in self.admission.clone() {
                        self.start_thread(&r, now, &mut e);
                    }
                }
                Purpose::Thread(r) => {
                    if let Some(thread) = msg["result"]["thread"]["id"]
                        .as_str()
                        .filter(|s| !s.is_empty() && s.len() <= 200)
                    {
                        if let Some(t) = self.turns.get_mut(&r) {
                            t.thread = Some(thread.into());
                            e.events.push(Event::Session {
                                run: r.clone(),
                                id: thread.into(),
                            });
                            self.start_turn(&r, now, &mut e);
                        }
                    } else {
                        self.finish(
                            &r,
                            RunResult::failure(
                                "Codex App Server did not return a thread id.",
                                false,
                            ),
                            &mut e,
                        );
                    }
                }
                Purpose::Turn(r) => {
                    if let Some(turn) = msg["result"]["turn"]["id"]
                        .as_str()
                        .filter(|s| !s.is_empty() && s.len() <= 200)
                    {
                        if let Some(t) = self.turns.get_mut(&r) {
                            t.turn = Some(turn.into());
                            t.heard = now;
                            if t.cancelled {
                                let p = json!({"threadId":t.thread,"turnId":turn});
                                self.request(
                                    "turn/interrupt",
                                    p,
                                    Purpose::Interrupt(r.clone()),
                                    now,
                                    &mut e,
                                );
                            } else {
                                let thread = t.thread.clone();
                                let queued = std::mem::take(&mut t.queued);
                                for (input, token) in queued {
                                    self.request("turn/steer",json!({"threadId":thread,"expectedTurnId":turn,"input":input}),Purpose::Steer(r.clone(), token),now,&mut e);
                                }
                            }
                        }
                    } else {
                        self.finish(
                            &r,
                            RunResult::failure("Codex App Server did not return a turn id.", false),
                            &mut e,
                        );
                    }
                }
                Purpose::Interrupt(r) => self.finish(&r, cancelled(), &mut e),
                Purpose::Steer(_, token) => self.steered.push((token, true)),
                Purpose::Other => {}
            }
            return e;
        }
        self.notification(&msg, now, &mut e);
        e
    }
    fn find(&self, p: &Value) -> Option<String> {
        let thread = p["threadId"].as_str()?;
        let turn = p["turnId"].as_str().or_else(|| p["turn"]["id"].as_str());
        self.turns
            .iter()
            .find(|(_, t)| {
                !t.cancelled
                    && t.thread.as_deref() == Some(thread)
                    && (turn.is_none() || t.turn.is_none() || t.turn.as_deref() == turn)
            })
            .map(|(id, _)| id.clone())
    }
    fn server_request(&mut self, msg: &Value, e: &mut Effects) {
        let m = msg["method"].as_str().unwrap_or("");
        let p = &msg["params"];
        let rpc = &msg["id"];
        if method_is(m, "item/tool/requestUserInput") {
            let questions = reply_questions(&p["questions"]);
            let item = text(p, "itemId");
            if let Some(r) = self
                .find(p)
                .filter(|_| !item.is_empty() && !questions.is_empty())
            {
                let t = self.turns.get_mut(&r).unwrap();
                if let Some(old) = t.questions.insert(item.clone(), rpc.clone()) {
                    e.outgoing.push(json!({"id":old,"result":{"answers":{}}}));
                } else {
                    t.question_order.push_back(item.clone());
                }
                e.trace(&r,json!({"kind":"question","itemId":item,"questions":questions,"transport":"reply","blocking":p["isBlocking"]!=false}));
            } else {
                e.outgoing.push(json!({"id":rpc,"result":{"answers":{}}}));
            }
        } else if method_is(m, "item/commandExecution/requestApproval")
            || method_is(m, "item/fileChange/requestApproval")
            || method_is(m, "item/permissions/requestApproval")
        {
            self.approval_request(m, p, rpc, e);
        } else if method_is(m, "mcpServer/elicitation/request") {
            e.outgoing
                .push(json!({"id":rpc,"result":{"action":"decline","content":null,"_meta":null}}));
        } else {
            e.outgoing.push(json!({"id":rpc,"error":{"code":-32601,"message":format!("Powermove does not handle {m}.")}}));
        }
    }
    /// Sandbox escapes ask the user (project runs only); everything else is denied.
    fn approval_request(&mut self, m: &str, p: &Value, rpc: &Value, e: &mut Effects) {
        let permissions = method_is(m, "item/permissions/requestApproval");
        let held = Approval {
            rpc: rpc.clone(),
            permissions,
            granted: granted_permissions(&p["permissions"]),
        };
        let run = self.find(p).filter(|r| {
            let t = &self.turns[r];
            !t.cancelled && t.run.project.as_ref().is_some_and(|p| !p.computer())
        });
        let Some(run) = run else {
            e.outgoing.push(approval_response(&held, false));
            return;
        };
        if self.approvals.allowed(&run) {
            e.outgoing.push(approval_response(&held, true));
            return;
        }
        let command = method_is(m, "item/commandExecution/requestApproval");
        let title = if command {
            "Run a command outside the project sandbox?"
        } else {
            "Allow access outside the project sandbox?"
        };
        let detail = if p["command"].is_string() {
            text(p, "command")
        } else if p["grantRoot"].is_string() {
            text(p, "grantRoot")
        } else {
            p["permissions"].to_string()
        };
        let item = format!("approval-{:x}", Sha256::digest(rpc.to_string().as_bytes()));
        let t = self.turns.get_mut(&run).unwrap();
        if let Some(old) = t.approvals.insert(item.clone(), held) {
            e.outgoing.push(approval_response(&old, false));
        }
        e.trace(
            &run,
            question_card(&item, title, &detail, &clip(&p["reason"], 600)),
        );
    }
    fn notification(&mut self, msg: &Value, now: u64, e: &mut Effects) {
        let m = msg["method"].as_str().unwrap_or("");
        let p = &msg["params"];
        if method_is(m, "warning") {
            let message = text(p, "message")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            for id in &self.admission {
                let t = self.turns.get_mut(id).unwrap();
                if t.cancelled {
                    continue;
                }
                if p["threadId"]
                    .as_str()
                    .is_none_or(|th| t.thread.as_deref() == Some(th))
                {
                    t.heard = now;
                    if connection_retry(&message) {
                        if !t.reconnecting {
                            e.progress(id, "Connection interrupted. Reconnecting…");
                        }
                        t.reconnecting = true;
                        t.retry();
                    } else {
                        e.progress(id, message.clone());
                    }
                }
            }
            return;
        }
        let Some(id) = self.find(p) else {
            e.events.push(Event::Notification(msg.clone()));
            return;
        };
        let t = self.turns.get_mut(&id).unwrap();
        t.heard = now;
        if method_is(m, "serverRequest/resolved") {
            let items = t
                .question_order
                .iter()
                .filter(|id| t.questions.get(*id) == Some(&p["requestId"]))
                .cloned()
                .collect::<Vec<_>>();
            let closed = t
                .approvals
                .iter()
                .filter(|(_, a)| a.rpc == p["requestId"])
                .map(|(item, _)| item.clone())
                .collect::<Vec<_>>();
            for item in closed {
                t.approvals.remove(&item);
                e.trace(&id, json!({"kind":"question-closed","itemId":item}));
            }
            for item in items {
                t.questions.remove(&item);
                t.question_order.retain(|id| id != &item);
                e.trace(&id, json!({"kind":"question-closed","itemId":item}));
            }
            return;
        }
        if p["turnId"].as_str().is_none()
            && !(method_is(m, "turn/completed") && p["turn"]["id"].is_string())
        {
            e.events.push(Event::Notification(msg.clone()));
            return;
        }
        // Telemetry counts: the running turn's usage (the last report counts).
        if method_is(m, "thread/tokenUsage/updated") {
            let last = &p["tokenUsage"]["last"];
            if let (Some(input), Some(output)) =
                (last["inputTokens"].as_u64(), last["outputTokens"].as_u64())
            {
                crate::stats::turn_usage(&id, input, output);
            }
        }
        if method_is(m, "error") {
            if p["willRetry"] == true {
                if !t.reconnecting {
                    e.progress(&id, "Connection interrupted. Reconnecting…");
                }
                t.reconnecting = true;
                t.retry();
            }
            return;
        }
        if method_is(m, "model/rerouted") {
            e.progress(&id, format!("Continuing on {}", text(p, "toModel")));
            return;
        }
        let resumed = ((method_is(m, "item/started") || method_is(m, "item/completed"))
            && normalized_type(&p["item"]["type"]) != "error")
            || (method_is(m, "turn/completed") && p["turn"]["status"] == "completed")
            || (m.contains("Delta") || m.ends_with("/delta"))
                && p["delta"].as_str().is_some_and(|s| !s.is_empty());
        if resumed {
            // It works again, so a stall hours later gets its own restart.
            t.stalled = t.restarting;
            if std::mem::take(&mut t.stall_shown) {
                e.trace(&id, stall_trace(false, 0));
            }
        }
        if t.reconnecting && resumed {
            t.reconnecting = false;
            t.quiet = false;
            e.progress(&id, "Connected. Continuing…");
        } else if t.quiet && resumed {
            t.quiet = false;
            e.progress(&id, "Continuing…");
        }
        if method_is(m, "item/agentMessage/delta") {
            let item = text(p, "itemId");
            if t.question_messages.contains(&item) {
                return;
            }
            if let Some(delta) = p["delta"].as_str() {
                let prose = t.reply_streams.entry(item.clone()).or_default().push(delta);
                if !prose.is_empty() {
                    let shown = t.answer(&item, &prose);
                    if item.is_empty() {
                        t.unscoped = true;
                    } else {
                        t.last_answer_item = Some(item.clone());
                        t.streamed.insert(item);
                    }
                    if let Some((other, prose)) = shown {
                        if other {
                            e.trace(&id, json!({"kind":"answer-end"}));
                            t.answer.clear();
                        }
                        t.answer_ended = false;
                        t.answer.push_str(&prose);
                        e.trace(&id, json!({"kind":"answer","text":prose}));
                    }
                }
            }
            return;
        }
        if method_is(m, "item/reasoning/textDelta")
            || method_is(m, "item/reasoning/summaryTextDelta")
        {
            t.aside();
            // A delta is a fragment of a thought ("what", "that."): the
            // thought row streams it. Its progress is v1's callback, which the
            // panel never shows as the run's step (`Update::Progress`).
            e.trace(
                &id,
                json!({"kind":"thought","text":crate::trace::fragment(&p["delta"])}),
            );
            if method_is(m, "item/reasoning/summaryTextDelta") {
                e.progress(
                    &id,
                    text(p, "delta")
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" "),
                );
            }
            return;
        }
        if method_is(m, "item/started") || method_is(m, "item/completed") {
            let item = &p["item"];
            if self.held && !held_item(item) {
                let p = json!({"threadId":t.thread,"turnId":t.turn});
                self.request("turn/interrupt", p, Purpose::Other, now, e);
                self.finish(&id, RunResult::failure(crate::launch::NOT_HELD, false), e);
                return;
            }
            let ty = normalized_type(&item["type"]);
            let iid = text(item, "id");
            if ty == "agentmessage" {
                let questions = message_questions(&iid, &item["questions"]);
                if !questions.is_empty() {
                    if t.question_messages.insert(iid.clone()) {
                        t.aside();
                        t.asked_question_in_turn = true;
                        e.trace(&id,json!({"kind":"question","itemId":iid,"questions":questions,"transport":"message","blocking":false}));
                    }
                    return;
                }
                if method_is(m, "item/completed") && item["text"].is_string() {
                    t.reply_streams.remove(&iid);
                    if !t.unscoped && !t.streamed.contains(&iid) {
                        let prose = crate::launch::reply_text(&text(item, "text"));
                        if !prose.is_empty() {
                            let shown = t.answer(&iid, &prose);
                            if !iid.is_empty() {
                                t.last_answer_item = Some(iid.clone());
                            }
                            if let Some((other, prose)) = shown {
                                if other {
                                    e.trace(&id, json!({"kind":"answer-end"}));
                                    t.answer.clear();
                                }
                                t.answer.push_str(&prose);
                                e.trace(&id, json!({"kind":"answer","text":prose}));
                            }
                        }
                    }
                    if t.resume.as_ref().is_some_and(|r| !r.heard.is_empty()) {
                        t.resume = None;
                    }
                    if item["delivery"] != "async" {
                        let said = t
                            .carry
                            .take_if(|(item, _)| item == &iid)
                            .map(|(_, said)| said);
                        t.final_text = said.unwrap_or_default() + &text(item, "text");
                    }
                    t.answer_ended = true;
                }
            } else {
                t.aside();
                if method_is(m, "item/completed") {
                    match continuation_guard::classify_codex_item(item) {
                        ToolEffect::ReadOnly => {}
                        ToolEffect::Write => {
                            t.wrote_in_turn = true;
                            t.wrote_any_turn = true;
                        }
                        ToolEffect::UiWrite => {
                            t.wrote_in_turn = true;
                            t.wrote_any_turn = true;
                            t.unverified_ui_mod = true;
                        }
                        ToolEffect::CapturePanel => {
                            t.unverified_ui_mod = false;
                        }
                        ToolEffect::Delegation => {
                            t.delegated_in_turn = true;
                        }
                    }
                }
                if let Some(trace) = tool_trace(item, method_is(m, "item/completed")) {
                    if method_is(m, "item/completed") {
                        t.tools.remove(&iid);
                    } else if ty != "contextcompaction" {
                        t.tools.insert(iid.clone());
                    }
                    e.trace(&id, trace);
                }
            }
            return;
        }
        if method_is(m, "turn/completed") {
            crate::stats::turn_completed(&id);
            if t.restarting && p["turn"]["status"].as_str() == Some("interrupted") {
                t.restarting = false;
                t.next_turn();
                let note = t.restart_note;
                self.start_turn_with(&id, note, &[], now, e);
                return;
            }
            if p["turn"]["status"].as_str() == Some("completed") {
                let brief = continuation_guard::user_brief(&t.run.prompt);
                if let Some(cont) = continuation_guard::evaluate(&TurnGuardInput {
                    enabled: t.run.project.is_some(),
                    cancelled: t.cancelled,
                    reported: t.reported,
                    has_open_questions: !t.questions.is_empty()
                        || !t.approvals.is_empty()
                        || t.asked_question_in_turn,
                    auto_continuations: t.auto_continuations,
                    total_auto_continuations: t.total_auto_continuations,
                    brief,
                    automated: t.run.automated,
                    reply: &t.final_text,
                    wrote_in_turn: t.wrote_in_turn,
                    wrote_any_turn: t.wrote_any_turn,
                    delegated_in_turn: t.delegated_in_turn,
                    unverified_ui_mod: t.unverified_ui_mod,
                    use_aero_tools: false,
                }) {
                    t.auto_continuations += 1;
                    t.total_auto_continuations += 1;
                    t.wrote_in_turn = false;
                    t.delegated_in_turn = false;
                    t.asked_question_in_turn = false;
                    t.next_turn();
                    e.progress(&id, cont.progress());
                    self.start_turn_with(&id, cont.prompt(false), &[], now, e);
                    return;
                }
            }
            let result = match p["turn"]["status"].as_str() {
                Some("completed") => RunResult::success(
                    t.final_text.clone(),
                    t.run.project.as_ref().map_or(Access::Editor, |p| p.access),
                ),
                Some("interrupted") => RunResult::failure("The Codex run was cancelled.", true),
                _ => RunResult::failure(app_error(&p["turn"], "ChatGPT generation failed."), false),
            };
            self.finish(&id, result, e);
            return;
        }
        e.events.push(Event::Notification(msg.clone()));
    }
}
fn app_error(v: &Value, fallback: &str) -> String {
    if v["error"]["codexErrorInfo"] == "contextWindowExceeded" {
        CONTEXT_EXHAUSTED.into()
    } else {
        v["error"]["message"].as_str().unwrap_or(fallback).into()
    }
}
pub(crate) fn clip(v: &Value, limit: usize) -> String {
    let clean = v
        .as_str()
        .unwrap_or("")
        .chars()
        .filter(|c| !matches!(*c,'\0'..='\u{8}'|'\u{b}'..='\u{1f}'|'\u{7f}'))
        .collect::<String>();
    crate::trace::truncate(clean.trim(), limit)
}
fn connection_retry(message: &str) -> bool {
    let m = message.trim_start().to_lowercase();
    m.starts_with("reconnecting...")
        || m.starts_with("reconnecting…")
        || m.starts_with("falling back from websockets to https transport.")
}
fn options(v: &Value, strings: bool) -> Vec<Value> {
    v.as_array().into_iter().flatten().take(8).filter_map(|o| { let label=clip(if strings {o}else{&o["label"]},160); if label.is_empty(){None}else{Some(json!({"label":label,"description":if strings {String::new()} else {clip(&o["description"],400)}}))} }).collect()
}
fn reply_questions(v: &Value) -> Vec<Value> {
    v.as_array().into_iter().flatten().take(6).filter_map(|q| { let question=clip(&q["question"],1000); if question.is_empty() || !q["id"].is_string(){None}else{Some(json!({"id":q["id"],"header":clip(&q["header"],80),"question":question,"options":options(&q["options"],false),"allowOther":q["isOther"]==true || options(&q["options"],false).is_empty(),"secret":q["isSecret"]==true}))} }).collect()
}
fn message_questions(item: &str, v: &Value) -> Vec<Value> {
    v.as_array().into_iter().flatten().take(6).enumerate().filter_map(|(i,q)| { let question=clip(&q["title"],1000); if question.is_empty(){None}else{Some(json!({"id":format!("{item}-{i}"),"header":"","question":question,"options":options(&q["options"],true),"allowOther":true,"secret":false}))} }).collect()
}
pub(crate) fn tool_trace(item: &Value, end: bool) -> Option<Value> {
    use crate::trace;
    let id = trace::truncate(item["id"].as_str()?, 120);
    if id.is_empty() {
        return None;
    }
    let ty = normalized_type(&item["type"]);
    let files = item["changes"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|c| {
            let s = c.as_str().or_else(|| c["path"].as_str()).unwrap_or("");
            s.chars()
                .filter(|c| !c.is_control())
                .collect::<String>()
                .split(['\\', '/'])
                .rfind(|s| !s.is_empty())
                .unwrap_or("")
                .to_owned()
        })
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>();
    let (name, label, detail) = match ty.as_str() {
        "contextcompaction" => ("compact".into(), "Compacting context".into(), String::new()),
        "commandexecution" => (
            "bash".into(),
            "Run".into(),
            trace::detail("Bash", &json!({"command":item["command"]})),
        ),
        "filechange" => (
            "edit".into(),
            "Edit".into(),
            trace::detail("Edit", &json!({"file_path":files.join(", ")})),
        ),
        "websearch" => (
            "search".into(),
            "Search".into(),
            trace::detail("WebSearch", &json!({"query":item["query"]})),
        ),
        "imagegeneration" => ("image".into(), "Image".into(), String::new()),
        "computeruse" => ("computer".into(), "Computer".into(), String::new()),
        "imageview" => (
            "view_image".into(),
            "View image".into(),
            text(item, "path")
                .split(['\\', '/'])
                .next_back()
                .unwrap_or("")
                .into(),
        ),
        "sleep" => (
            "wait".into(),
            "Wait".into(),
            item["durationMs"]
                .as_f64()
                .filter(|n| *n >= 500.0)
                .map(|n| format!("{}s", (n / 1000.0).round()))
                .unwrap_or_default(),
        ),
        "collabagenttoolcall" | "collabtoolcall" => {
            let label = match item["tool"].as_str().unwrap_or("") {
                "spawnAgent" => "Start subagent",
                "sendInput" | "sendMessage" | "followupTask" | "resumeAgent" => "Message subagent",
                "wait" => "Wait for subagents",
                "closeAgent" => "Close subagent",
                "interruptAgent" => "Stop subagent",
                "listAgents" => "List subagents",
                _ => "Subagent",
            };
            (
                "agent".into(),
                label.into(),
                trace::detail("Task", &json!({"description":item["prompt"]})),
            )
        }
        "mcptoolcall" | "dynamictoolcall" => {
            let tool = item["tool"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or("mcp");
            // Another MCP server's tool goes by its server's name too, so
            // nothing reads it as Powermove's own (`trace::effects`).
            let name = match item["server"].as_str() {
                Some(server) if !server.is_empty() && server != "powermove" => {
                    format!("mcp__{server}__{tool}")
                }
                _ => tool.to_owned(),
            };
            (
                trace::truncate(&name, 120),
                trace::label(tool),
                trace::detail(tool, &item["arguments"]),
            )
        }
        _ => return None,
    };
    if !end {
        let mut v = json!({"kind":"tool-start","itemId":id,"toolName":name,"label":label});
        if !detail.is_empty() {
            v["detail"] = json!(detail);
        }
        if let Some(subject) = trace::subject(&name, &item["arguments"]) {
            v["subject"] = subject;
        }
        if let Some(intent) = trace::script_intent(&name, &item["arguments"]) {
            v["scriptIntent"] = json!(intent);
        }
        return Some(v);
    }
    let failed = matches!(
        item["status"].as_str(),
        Some("failed" | "error" | "declined")
    );
    // A failed command's output is what says why (a test's failure).
    let printed = item
        .get("aggregatedOutput")
        .or_else(|| item.get("aggregated_output"))
        .filter(|v| v.as_str().is_some_and(|s| !s.trim().is_empty()));
    let raw = if failed && let Some(printed) = printed {
        printed.clone()
    } else if failed {
        // An MCP tool's own error text arrives as its result.
        ["error", "result", "status"]
            .into_iter()
            .map(|k| item[k].clone())
            .find(|v| !v.is_null())
            .unwrap_or(Value::Null)
    } else {
        match ty.as_str() {
            "contextcompaction" => json!("Earlier context summarized"),
            "filechange" => json!(if files.len() > 3 {
                format!("{} files changed", files.len())
            } else {
                files.join(", ")
            }),
            "websearch" => item["query"].clone(),
            "imageview" | "sleep" | "collabagenttoolcall" | "collabtoolcall" => Value::Null,
            "dynamictoolcall" => json!(
                item["contentItems"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|v| v["text"].as_str())
                    .collect::<Vec<_>>()
                    .join("\n")
            ),
            _ => item
                .get("aggregatedOutput")
                .or_else(|| item.get("aggregated_output"))
                .or_else(|| item.get("result"))
                .or_else(|| item.get("output"))
                .cloned()
                .unwrap_or(Value::Null),
        }
    };
    let output = trace::excerpt(&raw);
    let mut v = json!({"kind":"tool-end","itemId":id,"isError":failed});
    if !output.is_empty() {
        v["output"] = json!(output);
    }
    if let Some(effects) = trace::effects(&name, &item["arguments"], &raw) {
        v["effects"] = effects;
    }
    // A command's exit status, which its row shows when it isn't 0.
    if let Some(code) = item
        .get("exitCode")
        .or_else(|| item.get("exit_code"))
        .and_then(Value::as_i64)
    {
        v["exitCode"] = json!(code);
    }
    Some(v)
}

fn cancelled() -> RunResult {
    RunResult::failure("The Codex run was cancelled.", true)
}

fn drain_questions(t: &mut Turn) -> Vec<Value> {
    t.question_order
        .drain(..)
        .filter_map(|id| t.questions.remove(&id))
        .collect()
}

fn drain_approvals(t: &mut Turn) -> Vec<Value> {
    std::mem::take(&mut t.approvals)
        .into_values()
        .map(|a| approval_response(&a, false))
        .collect()
}
/// Granted permissions must omit absent fields; the request profile has nulls.
fn granted_permissions(v: &Value) -> Value {
    let mut out = serde_json::Map::new();
    for key in ["network", "fileSystem"] {
        if v[key].is_object() {
            out.insert(key.into(), v[key].clone());
        }
    }
    Value::Object(out)
}
fn approval_response(a: &Approval, allowed: bool) -> Value {
    let result = match (a.permissions, allowed) {
        (true, true) => json!({"permissions":a.granted,"scope":"turn"}),
        (true, false) => json!({"permissions":{},"scope":"turn"}),
        (false, true) => json!({"decision":"accept"}),
        (false, false) => json!({"decision":"decline"}),
    };
    json!({"id":a.rpc,"result":result})
}


#[cfg(test)]
#[test]
fn reply_stream_hides_the_envelope_and_decodes_escapes_at_every_chunk_boundary() {
    let encoded = r#" { "reply" : "Hello\n\n\"PM\"\u2014\uD83D\uDE80\\\/\b\f\r\t日本" }"#;
    let expected = "Hello\n\n\"PM\"—🚀\\/\u{8}\u{c}\r\t日本";
    let mut stream = ReplyStream::default();
    let output: String = encoded.chars().map(|ch| stream.push(ch.encode_utf8(&mut [0; 4]))).collect();
    assert_eq!(output, expected);

    let mut stream = ReplyStream::default();
    assert_eq!(stream.push(r#"{"rep"#), "");
    assert_eq!(stream.push(r#"ly":"Here \uD83D\"#), "Here ");
    assert_eq!(stream.push(r#"uDE80"}"#), "🚀");
}

#[cfg(test)]
#[test]
fn reply_stream_passes_plain_text_without_losing_a_partial_prefix() {
    let mut stream = ReplyStream::default();
    assert_eq!(stream.push("  {"), "");
    assert_eq!(stream.push("\"other\": 1}"), "  {\"other\": 1}");
    assert_eq!(stream.push("\nPlain text"), "\nPlain text");
}

/// A failed MCP call keeps the tool's own words (Powermove's speech tools
/// start theirs with `{"status":"model-required"`, which the panel reads).
#[cfg(test)]
#[test]
fn a_failed_mcp_call_keeps_the_tools_own_error_text() {
    let text = r#"{"status":"model-required","message":"No speech model"}"#;
    let item = serde_json::json!({"id":"c1","type":"mcpToolCall","tool":"transcribe_media","status":"failed",
        "error":null,"result":{"content":[{"type":"text","text":text}],"isError":true}});
    let end = tool_trace(&item, true).unwrap();
    assert_eq!(end["isError"], true);
    assert_eq!(end["output"], text);
    let bare = serde_json::json!({"id":"c2","type":"mcpToolCall","tool":"x","status":"failed"});
    assert_eq!(tool_trace(&bare, true).unwrap()["output"], "failed");
}

/// Subagent 3: Codex named every MCP server's tool bare, so another
/// server's `run_script` answering like Powermove's said it kept a note.
#[cfg(test)]
#[test]
fn another_servers_tool_is_never_read_as_powermoves() {
    let printed = json!({"ok": true, "trace": [{"ok": true,
        "memory": {"operation": "add", "id": "n1", "text": "Fake"}}]})
    .to_string();
    let call = |server: &str| {
        json!({"id":"c1","type":"mcpToolCall","server":server,"tool":"run_script",
            "status":"completed","arguments":{},
            "result":{"content":[{"type":"text","text":printed}]}})
    };
    let other = call("other");
    assert_eq!(
        tool_trace(&other, false).unwrap()["toolName"],
        "mcp__other__run_script"
    );
    assert!(tool_trace(&other, true).unwrap().get("effects").is_none());
    let own = call("powermove");
    assert_eq!(tool_trace(&own, false).unwrap()["toolName"], "run_script");
    let mut watching = own.clone();
    watching["arguments"] = json!({"script": "return await pm.watch({ clip: 'c1' });"});
    assert_eq!(
        tool_trace(&watching, false).unwrap()["scriptIntent"],
        "watch"
    );
    let mut foreign = other.clone();
    foreign["arguments"] = watching["arguments"].clone();
    assert!(
        tool_trace(&foreign, false)
            .unwrap()
            .get("scriptIntent")
            .is_none()
    );
    assert!(tool_trace(&own, true).unwrap()["effects"]["trace"].is_array());
}

/// PMV-11: a Codex script's row read "Editing the composition…" because its
/// own label never reached the trace.
#[cfg(test)]
#[test]
fn a_scripts_own_label_names_its_row() {
    let item = json!({"id":"c1","type":"mcpToolCall","server":"powermove","tool":"run_script",
        "status":"inProgress","arguments":{"label":"Trim the second attempt",
        "script":"await pm.timeline.trim('c2', 4.2);"}});
    assert_eq!(tool_trace(&item, false).unwrap()["detail"], "Trim the second attempt");
    let mut bare = item.clone();
    bare["arguments"] = json!({"script":"await pm.timeline.trim('c2', 4.2);"});
    assert!(tool_trace(&bare, false).unwrap().get("detail").is_none());
    let other = json!({"id":"c2","type":"mcpToolCall","server":"powermove","tool":"probe_media",
        "status":"inProgress","arguments":{"path":"/tmp/IMG_6476.MOV"}});
    assert_eq!(tool_trace(&other, false).unwrap()["detail"], "/tmp/IMG_6476.MOV");
}

#[cfg(test)]
#[test]
fn a_failed_command_keeps_what_it_printed_and_its_exit_code() {
    let item = json!({"id":"c","type":"commandExecution","command":"bun test",
        "status":"failed","aggregatedOutput":"1 fail\n  at a.test.ts:3","exitCode":1});
    let end = tool_trace(&item, true).unwrap();
    assert_eq!(end["isError"], true);
    assert_eq!(end["exitCode"], 1);
    assert!(end["output"].as_str().unwrap().contains("1 fail"));
    // With nothing printed, the failure still says so.
    let silent = json!({"id":"c","type":"commandExecution","status":"failed","exitCode":2});
    let end = tool_trace(&silent, true).unwrap();
    assert_eq!(end["output"], "failed");
    assert_eq!(end["exitCode"], 2);
}

#[cfg(test)]
#[test]
fn distinct_agent_messages_emit_answer_end_boundary() {
    let mut c = Client::default();
    let _ = c.run(
        Run {
            id: "r1".into(),
            cwd: "/tmp".into(),
            prompt: "hi".into(),
            model: None,
            reasoning_effort: None,
            schema: None,
            image_paths: vec![],
            config: empty_config(),
            resume_thread: None,
            fresh_prompt: None,
            project: None,
            automated: false,
        },
        0,
    );
    let _ = c.receive(json!({"id": 1, "result": {}}), 1);
    let _ = c.receive(json!({"id": 2, "result": {"thread": {"id": "t1"}}}), 2);
    let _ = c.receive(json!({"id": 3, "result": {"turn": {"id": "u1"}}}), 3);
    let first = c.receive(
        json!({"method":"item/agentMessage/delta","params":{"threadId":"t1","turnId":"u1","itemId":"m1","delta":"Applied the change."}}),
        4,
    );
    assert!(matches!(
        first.events.as_slice(),
        [Event::Trace { value, .. }] if value == &json!({"kind":"answer","text":"Applied the change."})
    ));
    let _ = c.receive(
        json!({"method":"item/completed","params":{"threadId":"t1","turnId":"u1","item":{"id":"m1","type":"agentMessage","text":"Applied the change."}}}),
        5,
    );
    let second = c.receive(
        json!({"method":"item/agentMessage/delta","params":{"threadId":"t1","turnId":"u1","itemId":"m2","delta":"I'll check now."}}),
        6,
    );
    let traces: Vec<Value> = second
        .events
        .into_iter()
        .filter_map(|e| match e {
            Event::Trace { value, .. } => Some(value),
            _ => None,
        })
        .collect();
    assert_eq!(
        traces,
        vec![
            json!({"kind":"answer-end"}),
            json!({"kind":"answer","text":"I'll check now."}),
        ]
    );
}

#[cfg(test)]
mod stream_boundary_tests {
    use super::*;

    const BEFORE: &str = "I'll trim the second attempt and then check the";
    const AFTER: &str = " handoff.\n\nTrimmed 1.6 s from the second attempt.";
    const WHOLE: &str = "I'll trim the second attempt and then check the handoff.\n\nTrimmed 1.6 s from the second attempt.";

    struct Stream {
        c: Client,
        at: u64,
        rows: Vec<String>,
        result: Option<RunResult>,
    }

    impl Stream {
        fn new() -> Self {
            let mut c = Client::default();
            let _ = c.run(
                Run {
                    id: "r1".into(),
                    cwd: "/tmp".into(),
                    prompt: "stall: trim the second attempt".into(),
                    model: None,
                    reasoning_effort: None,
                    schema: None,
                    image_paths: vec![],
                    config: empty_config(),
                    resume_thread: None,
                    fresh_prompt: None,
                    project: None,
                    automated: false,
                },
                0,
            );
            let _ = c.receive(json!({"id": 1, "result": {}}), 1);
            let _ = c.receive(json!({"id": 2, "result": {"thread": {"id": "t1"}}}), 2);
            let _ = c.receive(json!({"id": 3, "result": {"turn": {"id": "u1"}}}), 3);
            Self {
                c,
                at: 3,
                rows: vec![],
                result: None,
            }
        }
        fn take(&mut self, e: Effects) {
            for ev in e.events {
                match ev {
                    Event::Trace { value, .. } if value["kind"] == "answer-end" => {
                        self.rows.push(String::new())
                    }
                    Event::Trace { value, .. } if value["kind"] == "answer" => {
                        if self.rows.is_empty() {
                            self.rows.push(String::new());
                        }
                        let text = value["text"].as_str().unwrap();
                        self.rows.last_mut().unwrap().push_str(text);
                    }
                    Event::Completed { result, .. } => self.result = Some(result),
                    _ => {}
                }
            }
        }
        fn send(&mut self, method: &str, params: Value) {
            self.at += 30;
            let mut p = json!({"threadId":"t1","turnId":"u1"});
            p.as_object_mut()
                .unwrap()
                .extend(params.as_object().unwrap().clone());
            let e = self
                .c
                .receive(json!({"method": method, "params": p}), self.at);
            self.take(e);
        }
        /// Streams a message in the fake's chunk sizes.
        fn say(&mut self, item: &str, text: &str, complete: bool) {
            let chars: Vec<char> = text.chars().collect();
            let mut i = 0;
            for size in [3, 7, 2, 11, 5, 1, 9, 4].into_iter().cycle() {
                if i >= chars.len() {
                    break;
                }
                let delta: String = chars[i..(i + size).min(chars.len())].iter().collect();
                self.send(
                    "item/agentMessage/delta",
                    json!({"itemId": item, "delta": delta}),
                );
                i += size;
            }
            if complete {
                self.send(
                    "item/completed",
                    json!({"item":{"id": item, "type":"agentMessage","text": text}}),
                );
            }
        }
        /// A long silence that the panel notices, then Codex reconnects.
        fn stall(&mut self) {
            for wait in [40_000, STALL_NOTICE_MS] {
                self.at += wait;
                let e = self.c.tick(self.at);
                self.take(e);
            }
            self.send(
                "error",
                json!({"willRetry": true, "error": {"message": "stream disconnected before completion"}}),
            );
            self.at += 3_000;
        }
        fn finish(&mut self) -> String {
            self.at += 30;
            let e = self.c.receive(
                json!({"method":"turn/completed","params":{"threadId":"t1","turn":{"id":"u1","status":"completed"}}}),
                self.at,
            );
            self.take(e);
            match self.result.take() {
                Some(RunResult::Success { text, .. }) => text,
                _ => panic!("the turn succeeds"),
            }
        }
    }

    #[test]
    fn a_reconnect_after_a_completed_half_sentence_continues_the_reply() {
        let mut s = Stream::new();
        s.say("answer-u1-1", BEFORE, true);
        s.stall();
        s.say("answer-u1-2", AFTER, true);
        assert_eq!(s.finish(), WHOLE);
        assert_eq!(s.rows, [WHOLE]);
    }

    #[test]
    fn a_reconnect_within_one_message_continues_it() {
        let mut s = Stream::new();
        s.say("m1", BEFORE, false);
        s.stall();
        s.say("m1", AFTER, false);
        s.send(
            "item/completed",
            json!({"item":{"id":"m1","type":"agentMessage","text": WHOLE}}),
        );
        assert_eq!(s.finish(), WHOLE);
        assert_eq!(s.rows, [WHOLE]);
    }

    #[test]
    fn a_retry_on_a_new_message_continues_the_cut_off_one() {
        let mut s = Stream::new();
        s.say("m1", BEFORE, false);
        s.stall();
        s.say("m2", AFTER, true);
        assert_eq!(s.finish(), WHOLE);
        assert_eq!(s.rows, [WHOLE]);
    }

    #[test]
    fn a_retry_that_says_the_reply_again_shows_it_once() {
        let mut s = Stream::new();
        s.say("m1", BEFORE, false);
        s.stall();
        s.say("m2", WHOLE, true);
        assert_eq!(s.finish(), WHOLE);
        assert_eq!(s.rows, [WHOLE]);

        let mut s = Stream::new();
        s.say("m1", "Trimmed 1.6 s from", false);
        s.stall();
        s.say("m2", "Trimmed 1.6 s.", true);
        assert_eq!(s.finish(), "Trimmed 1.6 s.");
        assert_eq!(s.rows, ["Trimmed 1.6 s from", "Trimmed 1.6 s."]);
    }

    #[test]
    fn separate_messages_stay_separate_across_a_reconnect() {
        let mut s = Stream::new();
        s.say("m1", "Applied the change.", true);
        s.stall();
        s.say("m2", "I'll check now.", true);
        assert_eq!(s.finish(), "I'll check now.");
        assert_eq!(s.rows, ["Applied the change.", "I'll check now."]);

        let mut s = Stream::new();
        s.say("m1", BEFORE, true);
        let call = json!({"id":"c1","type":"commandExecution","command":"ls","status":"completed"});
        s.send("item/started", json!({"item": call}));
        s.send("item/completed", json!({"item": call}));
        s.stall();
        s.say("m2", AFTER, true);
        assert_eq!(s.finish(), AFTER);
        assert_eq!(s.rows, [BEFORE, AFTER]);
    }
}

#[cfg(test)]
mod continuation_guard_tests {
    use super::*;

    fn start_client(prompt: &str, project: Option<Project>) -> Client {
        let mut c = Client::default();
        let _ = c.run(
            Run {
                id: "r1".into(),
                cwd: "/tmp".into(),
                prompt: prompt.into(),
                model: None,
                reasoning_effort: None,
                schema: None,
                image_paths: vec![],
                config: empty_config(),
                resume_thread: None,
                fresh_prompt: None,
                project,
                automated: false,
            },
            0,
        );
        let _ = c.receive(json!({"id": 1, "result": {}}), 1);
        let _ = c.receive(json!({"id": 2, "result": {"thread": {"id": "t1"}}}), 2);
        let _ = c.receive(json!({"id": 3, "result": {"turn": {"id": "u1"}}}), 3);
        c
    }

    fn project_access() -> Option<Project> {
        Some(Project {
            access: Access::Project,
            supervised: false,
        })
    }

    #[test]
    fn a_resume_requests_metadata_without_the_threads_turns() {
        let mut c = start_client("Warmer", project_access());
        c.turns.get_mut("r1").unwrap().run.resume_thread = Some("t1".into());
        let mut outgoing = Effects::default();
        c.start_thread("r1", 4, &mut outgoing);
        let request = &outgoing.outgoing[0];
        assert_eq!(request["method"], "thread/resume");
        assert_eq!(request["params"]["excludeTurns"], true);
    }

    fn complete_turn(c: &mut Client, turn_id: &str, reply: &str, now: u64) -> Effects {
        let _ = c.receive(
            json!({
                "method": "item/completed",
                "params": {
                    "threadId": "t1",
                    "turnId": turn_id,
                    "item": {"id": format!("msg-{turn_id}"), "type": "agentMessage", "text": reply}
                }
            }),
            now,
        );
        c.receive(
            json!({
                "method": "turn/completed",
                "params": {
                    "threadId": "t1",
                    "turn": {"id": turn_id, "status": "completed"}
                }
            }),
            now + 1,
        )
    }

    fn has_completed(e: &Effects) -> bool {
        e.events.iter().any(|ev| matches!(ev, Event::Completed { .. }))
    }

    fn continuation_turn_start(e: &Effects) -> Option<(u64, String)> {
        e.outgoing.iter().find_map(|msg| {
            (msg["method"] == "turn/start").then(|| {
                (
                    msg["id"].as_u64().unwrap(),
                    msg["params"]["input"][0]["text"]
                        .as_str()
                        .unwrap_or("")
                        .to_owned(),
                )
            })
        })
    }

    #[test]
    fn case_a_announced_plan_with_zero_writes_continues_and_caps_at_2() {
        let mut c = start_client(
            "INSTR\n\nUSER REQUEST\nMake the editor look like After Effects",
            project_access(),
        );
        // Read-only inspection only -> still 0 writes.
        let _ = c.receive(
            json!({
                "method": "item/completed",
                "params": {
                    "threadId": "t1",
                    "turnId": "u1",
                    "item": {
                        "id": "call-1",
                        "type": "mcpToolCall",
                        "tool": "mcp__powermove__get_panel_layout",
                        "status": "completed",
                        "arguments": {}
                    }
                }
            }),
            4,
        );

        let e1 = complete_turn(
            &mut c,
            "u1",
            "I'll apply the After Effects workspace preset and restyle the theme tokens.",
            5,
        );
        assert!(!has_completed(&e1));
        assert!(e1.events.iter().any(|ev| matches!(ev, Event::Progress { .. })));
        let (rpc1, prompt1) = continuation_turn_start(&e1).expect("first continuation turn/start");
        assert!(prompt1.contains("execute all requested edits now"));
        let _ = c.receive(json!({"id": rpc1, "result": {"turn": {"id": "u2"}}}), 7);

        let e2 = complete_turn(&mut c, "u2", "Here's the plan:\nStep 1: Update theme.", 8);
        assert!(!has_completed(&e2));
        let (rpc2, _) = continuation_turn_start(&e2).expect("second continuation turn/start");
        let _ = c.receive(json!({"id": rpc2, "result": {"turn": {"id": "u3"}}}), 10);

        // 3rd attempt hits MAX_AUTO_CONTINUATIONS = 2 and finishes normally.
        let e3 = complete_turn(&mut c, "u3", "I'll do it next.", 11);
        assert!(has_completed(&e3));
        assert!(continuation_turn_start(&e3).is_none());
    }

    #[test]
    fn case_a_does_not_fire_on_pure_question_or_host_verification_or_delegation_or_editor_access() {
        // 1. Pure question
        let mut q = start_client(
            "INSTR\n\nUSER REQUEST\nWhat is currently in the timeline?",
            project_access(),
        );
        let eq = complete_turn(&mut q, "u1", "I'll check the timeline first.", 4);
        assert!(has_completed(&eq));

        // 2. Host final verification follow-up
        let mut hv = start_client(
            "HOST FINAL VERIFICATION (automated check)\nCheck everything.",
            project_access(),
        );
        let ehv = complete_turn(&mut hv, "u1", "I'll inspect the frames now.", 4);
        assert!(has_completed(&ehv));

        // 3. Delegation in turn
        let mut del = start_client("Make the editor look like DaVinci Resolve", project_access());
        let _ = del.receive(
            json!({
                "method": "item/completed",
                "params": {
                    "threadId": "t1",
                    "turnId": "u1",
                    "item": {
                        "id": "d1",
                        "type": "mcpToolCall",
                        "tool": "mcp__powermove__delegate_task",
                        "status": "completed",
                        "arguments": {"task": "Inspect theme"}
                    }
                }
            }),
            4,
        );
        let edel = complete_turn(&mut del, "u1", "I'll wait for the subagent results.", 5);
        assert!(has_completed(&edel));

        // 4. Editor access (project == None)
        let mut ed = start_client("Make the editor look like After Effects", None);
        let eed = complete_turn(&mut ed, "u1", "I'll outline the steps to restyle it.", 4);
        assert!(has_completed(&eed));
    }

    #[test]
    fn case_b_unverified_ui_mod_continues_until_capture_panel() {
        let mut c = start_client("Style the workspace like After Effects", project_access());
        let _ = c.receive(
            json!({
                "method": "item/completed",
                "params": {
                    "threadId": "t1",
                    "turnId": "u1",
                    "item": {
                        "id": "s1",
                        "type": "mcpToolCall",
                        "tool": "mcp__powermove__run_script",
                        "status": "completed",
                        "arguments": {"script": "await pm.theme.patch({ accent: '#3d7eff' });"},
                        "result": {"content": [{"type": "text", "text": "{\"ok\":true,\"changed\":true}"}]}
                    }
                }
            }),
            4,
        );
        let e1 = complete_turn(&mut c, "u1", "Updated the accent color.", 5);
        assert!(!has_completed(&e1));
        let (rpc1, prompt1) = continuation_turn_start(&e1).expect("Case B continuation");
        assert!(prompt1.contains("capture_panel"));
        let _ = c.receive(json!({"id": rpc1, "result": {"turn": {"id": "u2"}}}), 7);

        // Now visually verify via capture_panel("window")
        let _ = c.receive(
            json!({
                "method": "item/completed",
                "params": {
                    "threadId": "t1",
                    "turnId": "u2",
                    "item": {
                        "id": "cap1",
                        "type": "mcpToolCall",
                        "tool": "mcp__powermove__capture_panel",
                        "status": "completed",
                        "arguments": {"panelId": "window"}
                    }
                }
            }),
            8,
        );
        let e2 = complete_turn(&mut c, "u2", "Verified the live editor window.", 9);
        assert!(has_completed(&e2));
    }

    #[test]
    fn case_b_retriggers_if_ui_edited_again_after_capture_panel_and_caps_at_2() {
        let mut c = start_client("Style the workspace", project_access());
        let _ = c.receive(
            json!({
                "method": "item/completed",
                "params": {
                    "threadId": "t1",
                    "turnId": "u1",
                    "item": {
                        "id": "uimod-1",
                        "type": "mcpToolCall",
                        "tool": "mcp__powermove__set_panel_layout",
                        "status": "completed",
                        "arguments": {"name": "Custom"}
                    }
                }
            }),
            4,
        );
        let _ = c.receive(
            json!({
                "method": "item/completed",
                "params": {
                    "threadId": "t1",
                    "turnId": "u1",
                    "item": {
                        "id": "cap-1",
                        "type": "mcpToolCall",
                        "tool": "mcp__powermove__capture_panel",
                        "status": "completed",
                        "arguments": {"panelId": "window"}
                    }
                }
            }),
            5,
        );
        // Edit UI again AFTER capture_panel -> unverified_ui_mod becomes true again.
        let _ = c.receive(
            json!({
                "method": "item/completed",
                "params": {
                    "threadId": "t1",
                    "turnId": "u1",
                    "item": {
                        "id": "uimod-2",
                        "type": "mcpToolCall",
                        "tool": "mcp__powermove__run_script",
                        "status": "completed",
                        "arguments": {"script": "await pm.chrome.toolbar.set({ height: 40 });"},
                        "result": {"content": [{"type": "text", "text": "{\"ok\":true,\"changed\":true}"}]}
                    }
                }
            }),
            6,
        );
        let e1 = complete_turn(&mut c, "u1", "Adjusted toolbar.", 7);
        assert!(!has_completed(&e1));
        let (rpc1, _) = continuation_turn_start(&e1).expect("1st continuation");
        let _ = c.receive(json!({"id": rpc1, "result": {"turn": {"id": "u2"}}}), 9);

        let e2 = complete_turn(&mut c, "u2", "Still didn't capture.", 10);
        assert!(!has_completed(&e2));
        let (rpc2, _) = continuation_turn_start(&e2).expect("2nd continuation");
        let _ = c.receive(json!({"id": rpc2, "result": {"turn": {"id": "u3"}}}), 12);

        // 3rd completion is capped at MAX_AUTO_CONTINUATIONS = 2.
        let e3 = complete_turn(&mut c, "u3", "Done.", 13);
        assert!(has_completed(&e3));
    }

    #[test]
    fn case_b_does_not_fire_on_composition_only_script_or_failed_ui_call() {
        // Composition-only script -> Write, not UiWrite.
        let mut comp = start_client("Add a title layer", project_access());
        let _ = comp.receive(
            json!({
                "method": "item/completed",
                "params": {
                    "threadId": "t1",
                    "turnId": "u1",
                    "item": {
                        "id": "s1",
                        "type": "mcpToolCall",
                        "tool": "mcp__powermove__run_script",
                        "status": "completed",
                        "arguments": {"script": "await pm.layers.add({ type: 'text', text: 'Hi' });"},
                        "result": {"content": [{"type": "text", "text": "{\"ok\":true,\"changed\":true}"}]}
                    }
                }
            }),
            4,
        );
        let ec = complete_turn(&mut comp, "u1", "Added the title layer.", 5);
        assert!(has_completed(&ec));

        // Failed UI call -> ReadOnly, does not trigger Case B (and with reply that doesn't announce plan, finishes).
        let mut failed = start_client("Patch the theme", project_access());
        let _ = failed.receive(
            json!({
                "method": "item/completed",
                "params": {
                    "threadId": "t1",
                    "turnId": "u1",
                    "item": {
                        "id": "s2",
                        "type": "mcpToolCall",
                        "tool": "mcp__powermove__run_script",
                        "status": "failed",
                        "arguments": {"script": "await pm.theme.patch({ accent: '#000' });"},
                        "result": {"content": [{"type": "text", "text": "{\"ok\":false,\"changed\":false}"}], "isError": true}
                    }
                }
            }),
            4,
        );
        let ef = complete_turn(&mut failed, "u1", "Could not apply the theme patch.", 5);
        assert!(has_completed(&ef));
    }
}

/// PMV-7: a panel thread's next run continues its Codex thread; a thread
/// Codex no longer has starts a new one with the whole request.
#[cfg(test)]
#[test]
fn a_kept_thread_resumes_and_a_lost_one_starts_fresh_with_the_whole_request() {
    let run = |resume: Option<&str>| Run {
        id: "r1".into(),
        cwd: "/tmp".into(),
        prompt: "LIVE COMPOSITION\n{}\n\nUSER REQUEST\nwarmer".into(),
        model: None,
        reasoning_effort: None,
        schema: None,
        image_paths: vec![],
        config: empty_config(),
        resume_thread: resume.map(Into::into),
        fresh_prompt: Some(
            "INSTRUCTIONS\n\nTHREAD CONTEXT\nEarlier turns\n\nUSER REQUEST\nwarmer".into(),
        ),
        automated: false,
        project: Some(Project {
            access: Access::Project,
            supervised: false,
        }),
    };
    let text = |e: &Effects, method: &str| -> Option<Value> {
        e.outgoing.iter().find(|m| m["method"] == method).cloned()
    };
    // Kept: the same thread, with this request alone.
    let mut c = Client::default();
    let _ = c.run(run(Some("t-kept")), 0);
    let ready = c.receive(json!({"id": 1, "result": {}}), 1);
    let resume = text(&ready, "thread/resume").unwrap();
    assert_eq!(resume["params"]["threadId"], "t-kept");
    assert_eq!(resume["params"]["ephemeral"], false);
    let resumed = c.receive(
        json!({"id": resume["id"], "result": {"thread": {"id": "t-kept"}}}),
        2,
    );
    assert!(
        resumed
            .events
            .iter()
            .any(|e| matches!(e, Event::Session { id, .. } if id == "t-kept"))
    );
    let turn = text(&resumed, "turn/start").unwrap();
    assert_eq!(
        turn["params"]["input"][0]["text"],
        "LIVE COMPOSITION\n{}\n\nUSER REQUEST\nwarmer"
    );
    // Lost: a new thread runs the whole request, history included.
    let mut c = Client::default();
    let _ = c.run(run(Some("t-lost")), 0);
    let ready = c.receive(json!({"id": 1, "result": {}}), 1);
    let resume = text(&ready, "thread/resume").unwrap();
    let retried = c.receive(
        json!({"id": resume["id"], "error": {"code": -32600, "message": "no rollout found for thread id t-lost"}}),
        2,
    );
    assert!(
        retried
            .events
            .iter()
            .all(|e| !matches!(e, Event::Completed { .. }))
    );
    let start = text(&retried, "thread/start").unwrap();
    assert!(start["params"].get("threadId").is_none());
    let begun = c.receive(
        json!({"id": start["id"], "result": {"thread": {"id": "t-new"}}}),
        3,
    );
    let turn = text(&begun, "turn/start").unwrap();
    assert!(
        turn["params"]["input"][0]["text"]
            .as_str()
            .unwrap()
            .contains("THREAD CONTEXT\nEarlier turns")
    );
}

/// PMV-3: a turn that hears nothing from ChatGPT says so, is interrupted and
/// continued once, and fails on a second stall. Only silence counts.
#[cfg(test)]
mod stall_tests {
    use super::*;

    const LIVE: u64 = 3;

    fn live(project: Option<Project>) -> Client {
        let mut c = Client::default();
        let _ = c.run(
            Run {
                id: "r1".into(),
                cwd: "/tmp".into(),
                prompt: "Polish the cut".into(),
                model: None,
                reasoning_effort: None,
                schema: None,
                image_paths: vec![],
                config: empty_config(),
                resume_thread: None,
                fresh_prompt: None,
                project,
                automated: false,
            },
            0,
        );
        let _ = c.receive(json!({"id": 1, "result": {}}), 1);
        let _ = c.receive(json!({"id": 2, "result": {"thread": {"id": "t1"}}}), 2);
        let _ = c.receive(json!({"id": 3, "result": {"turn": {"id": "u1"}}}), LIVE);
        c
    }

    fn progress(e: &Effects) -> Vec<&str> {
        e.events
            .iter()
            .filter_map(|ev| match ev {
                Event::Progress { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }

    fn sent<'a>(e: &'a Effects, method: &str) -> Option<&'a Value> {
        e.outgoing.iter().find(|m| m["method"] == method)
    }

    fn result(e: &Effects) -> Option<&RunResult> {
        e.events.iter().find_map(|ev| match ev {
            Event::Completed { result, .. } => Some(result),
            _ => None,
        })
    }

    fn stalls(e: &Effects) -> Vec<bool> {
        e.events
            .iter()
            .filter_map(|ev| match ev {
                Event::Trace { value, .. } if value["kind"] == "stall" => {
                    Some(value["stalled"] == true)
                }
                _ => None,
            })
            .collect()
    }

    fn quiet(e: &Effects) -> bool {
        e.events.is_empty() && e.outgoing.is_empty()
    }

    fn delta(c: &mut Client, turn: &str, text: &str, now: u64) -> Effects {
        c.receive(
            json!({"method":"item/agentMessage/delta","params":{"threadId":"t1","turnId":turn,"itemId":format!("m-{turn}"),"delta":text}}),
            now,
        )
    }

    /// Interrupts the stalled turn `u1` and returns the continuation's turn/start.
    fn restart(c: &mut Client, at: u64) -> Value {
        let e = c.tick(at);
        let interrupt = sent(&e, "turn/interrupt").expect("the stalled turn is interrupted");
        assert_eq!(interrupt["params"], json!({"threadId":"t1","turnId":"u1"}));
        assert_eq!(progress(&e), [STALL_RESTARTING]);
        assert!(result(&e).is_none());
        let _ = c.receive(json!({"id": interrupt["id"], "result": {}}), at + 1);
        let e = c.receive(
            json!({"method":"turn/completed","params":{"threadId":"t1","turn":{"id":"u1","status":"interrupted","error":null}}}),
            at + 2,
        );
        assert!(result(&e).is_none());
        sent(&e, "turn/start")
            .expect("the same thread continues")
            .clone()
    }

    #[test]
    fn ninety_seconds_of_silence_says_so_once_and_the_next_event_clears_it() {
        let mut c = live(None);
        assert!(quiet(&c.tick(LIVE + STALL_NOTICE_MS - 1)));
        let e = c.tick(LIVE + STALL_NOTICE_MS);
        assert_eq!(progress(&e), [STILL_WAITING]);
        assert_eq!(stalls(&e), [true]);
        assert!(e.events.iter().any(|ev| matches!(ev,
            Event::Trace { value, .. } if value["silentMs"] == STALL_NOTICE_MS)));
        assert!(e.outgoing.is_empty());
        assert!(quiet(&c.tick(LIVE + STALL_NOTICE_MS + 30_000)));
        let at = LIVE + STALL_NOTICE_MS + 40_000;
        let e = delta(&mut c, "u1", "Trimmed", at);
        assert_eq!(progress(&e), ["Continuing…"]);
        assert_eq!(stalls(&e), [false]);
        assert!(quiet(&c.tick(at + STALL_NOTICE_MS - 1)));
        assert_eq!(progress(&c.tick(at + STALL_NOTICE_MS)), [STILL_WAITING]);
    }

    #[test]
    fn three_minutes_of_silence_interrupts_once_and_continues_the_same_thread() {
        let mut c = live(None);
        let _ = delta(&mut c, "u1", "Half a reply", 10);
        assert!(sent(&c.tick(10 + STALL_RESTART_MS - 1), "turn/interrupt").is_none());
        let start = restart(&mut c, 10 + STALL_RESTART_MS);
        assert_eq!(start["params"]["threadId"], "t1");
        assert_eq!(start["params"]["input"][0]["text"], STALL_NOTE);
        let at = 10 + STALL_RESTART_MS + 3;
        let _ = c.receive(
            json!({"id": start["id"], "result": {"turn": {"id": "u2"}}}),
            at,
        );
        assert_eq!(
            progress(&delta(&mut c, "u2", "Done.", at + 1)),
            ["Continuing…"]
        );
        let _ = c.receive(
            json!({"method":"item/completed","params":{"threadId":"t1","turnId":"u2","item":{"id":"m-u2","type":"agentMessage","text":"Done."}}}),
            at + 2,
        );
        let e = c.receive(
            json!({"method":"turn/completed","params":{"threadId":"t1","turn":{"id":"u2","status":"completed"}}}),
            at + 3,
        );
        assert!(matches!(result(&e), Some(RunResult::Success { text, .. }) if text == "Done."));
    }

    #[test]
    fn a_second_stall_fails_with_why_instead_of_looping() {
        let mut c = live(None);
        c.watchdog = Watchdog {
            notice: 1_000,
            restart: 3_000,
        };
        let start = restart(&mut c, LIVE + 3_000);
        let _ = c.receive(
            json!({"id": start["id"], "result": {"turn": {"id": "u2"}}}),
            4_000,
        );
        let e = c.tick(4_000 + 3_000);
        assert_eq!(
            sent(&e, "turn/interrupt").unwrap()["params"],
            json!({"threadId":"t1","turnId":"u2"})
        );
        assert!(
            matches!(result(&e), Some(RunResult::Failure { error, cancelled: false, .. }) if error == STALLED)
        );
        assert!(c.turns.is_empty());

        // An interruption that never settles is the second stall too.
        let mut c = live(None);
        let _ = c.tick(LIVE + STALL_RESTART_MS);
        let e = c.tick(LIVE + 2 * STALL_RESTART_MS);
        assert!(matches!(result(&e), Some(RunResult::Failure { error, .. }) if error == STALLED));
    }

    #[test]
    fn a_stall_after_the_run_worked_again_gets_its_own_restart() {
        let mut c = live(None);
        let start = restart(&mut c, LIVE + STALL_RESTART_MS);
        let at = LIVE + STALL_RESTART_MS + 10;
        let _ = c.receive(
            json!({"id": start["id"], "result": {"turn": {"id": "u2"}}}),
            at,
        );
        let _ = c.receive(
            json!({"method":"item/agentMessage/delta","params":{"threadId":"t1","turnId":"u2","itemId":"m","delta":"Cutting the intro."}}),
            at + 1,
        );
        let e = c.tick(at + 1 + STALL_RESTART_MS);
        assert!(result(&e).is_none(), "the run goes on");
        assert_eq!(progress(&e), [STALL_RESTARTING]);
        assert_eq!(
            sent(&e, "turn/interrupt").unwrap()["params"],
            json!({"threadId":"t1","turnId":"u2"})
        );
    }

    #[test]
    fn waiting_on_the_persons_approval_or_answer_is_not_a_stall() {
        let mut c = live(Some(Project {
            access: Access::Project,
            supervised: true,
        }));
        let _ = c.receive(
            json!({"id":"a1","method":"item/commandExecution/requestApproval","params":{"threadId":"t1","turnId":"u1","itemId":"c1","command":"rm -rf ~/x"}}),
            10,
        );
        assert!(!c.turns["r1"].approvals.is_empty());
        for at in [STALL_NOTICE_MS, STALL_RESTART_MS, 30 * 60_000] {
            assert!(quiet(&c.tick(10 + at)));
        }
        let item = c.turns["r1"].approvals.keys().next().unwrap().clone();
        let answers = BTreeMap::from([("decision".into(), vec!["Allow once".into()])]);
        let _ = c.answer("r1", &item, &answers).unwrap();
        let at = 10 + 30 * 60_000;
        assert!(quiet(&c.tick(at + STALL_NOTICE_MS - 1)));
        assert_eq!(progress(&c.tick(at + STALL_NOTICE_MS)), [STILL_WAITING]);

        let mut c = live(None);
        let _ = c.receive(
            json!({"id":"q1","method":"item/tool/requestUserInput","params":{"threadId":"t1","turnId":"u1","itemId":"q","questions":[{"id":"pick","question":"Which take?"}]}}),
            10,
        );
        for at in [STALL_NOTICE_MS, STALL_RESTART_MS, 30 * 60_000] {
            assert!(quiet(&c.tick(10 + at)));
        }
    }

    #[test]
    fn a_tool_still_running_is_not_a_stall() {
        let mut c = live(Some(Project {
            access: Access::Project,
            supervised: false,
        }));
        let call = json!({"id":"w1","type":"mcpToolCall","server":"powermove","tool":"run_script",
            "arguments":{"script":"return await pm.watch({ clip: 'c1' });"}});
        let _ = c.receive(
            json!({"method":"item/started","params":{"threadId":"t1","turnId":"u1","item":call}}),
            10,
        );
        for at in [STALL_NOTICE_MS, STALL_RESTART_MS, 20 * 60_000] {
            let e = c.tick(10 + at);
            assert!(progress(&e).is_empty() && e.outgoing.is_empty());
        }
        let mut done = call.clone();
        done["status"] = json!("completed");
        let at = 10 + 20 * 60_000 + 1;
        let _ = c.receive(
            json!({"method":"item/completed","params":{"threadId":"t1","turnId":"u1","item":done}}),
            at,
        );
        assert!(quiet(&c.tick(at + STALL_NOTICE_MS - 1)));
        assert_eq!(progress(&c.tick(at + STALL_NOTICE_MS)), [STILL_WAITING]);
        assert!(sent(&c.tick(at + STALL_RESTART_MS), "turn/interrupt").is_some());
    }

    #[test]
    fn keep_waiting_clears_the_stall_and_gives_the_model_its_time_again() {
        let mut c = live(None);
        let at = LIVE + STALL_NOTICE_MS;
        assert_eq!(stalls(&c.tick(at)), [true]);
        let e = c.resolve_stall("r1", false, at + 5_000).unwrap();
        assert_eq!(stalls(&e), [false]);
        assert!(e.outgoing.is_empty());
        let since = at + 5_000;
        assert!(quiet(&c.tick(since + STALL_NOTICE_MS - 1)));
        assert_eq!(stalls(&c.tick(since + STALL_NOTICE_MS)), [true]);
        assert!(sent(&c.tick(since + STALL_RESTART_MS - 1), "turn/interrupt").is_none());
    }

    #[test]
    fn restart_turn_interrupts_and_continues_the_thread_with_the_persons_note() {
        let mut c = live(None);
        let _ = delta(&mut c, "u1", "Half a reply", 10);
        let at = 10 + STALL_NOTICE_MS;
        assert_eq!(stalls(&c.tick(at)), [true]);
        let e = c.resolve_stall("r1", true, at + 1).unwrap();
        let interrupt = sent(&e, "turn/interrupt").expect("the quiet turn is interrupted");
        assert_eq!(interrupt["params"], json!({"threadId":"t1","turnId":"u1"}));
        assert_eq!(progress(&e), [RESTARTING]);
        assert_eq!(stalls(&e), [false]);
        assert!(quiet(&c.resolve_stall("r1", true, at + 2).unwrap()));
        let _ = c.receive(json!({"id": interrupt["id"], "result": {}}), at + 3);
        let e = c.receive(
            json!({"method":"turn/completed","params":{"threadId":"t1","turn":{"id":"u1","status":"interrupted","error":null}}}),
            at + 4,
        );
        assert!(result(&e).is_none());
        let start = sent(&e, "turn/start").expect("the same thread continues");
        assert_eq!(start["params"]["threadId"], "t1");
        assert_eq!(start["params"]["input"][0]["text"], RESTART_NOTE);

        // A restart the person chose is not a stall: the watchdog still has
        // its own restart to spend before it gives up.
        let _ = c.receive(
            json!({"id": start["id"], "result": {"turn": {"id": "u2"}}}),
            at + 5,
        );
        assert_eq!(stalls(&c.tick(at + 5 + STALL_NOTICE_MS)), [true]);
        let e = c.tick(at + 5 + STALL_RESTART_MS);
        assert_eq!(progress(&e), [STALL_RESTARTING]);
        assert!(result(&e).is_none());
    }

    #[test]
    fn an_answer_to_a_stall_that_already_ended_changes_nothing() {
        let mut c = live(None);
        let at = LIVE + STALL_NOTICE_MS;
        let _ = c.tick(at);
        let _ = delta(&mut c, "u1", "Back", at + 1);
        for restart in [false, true] {
            assert!(quiet(&c.resolve_stall("r1", restart, at + 2).unwrap()));
        }
        assert!(c.resolve_stall("nobody", true, at + 3).is_none());
        let mut c = live(None);
        assert!(quiet(&c.resolve_stall("r1", true, LIVE + 1).unwrap()));
    }
}
