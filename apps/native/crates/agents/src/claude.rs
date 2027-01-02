//! Claude's stream-json and stdio control protocol. One client per CLI run.
use crate::{
    Access, Effects, Event, RunResult,
    approvals::{Approvals, Authority, question_card},
    codex::clip,
    continuation_guard::{self, ToolEffect, TurnGuardInput},
    text,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub fn user_message(prompt: &str, images: &[String]) -> Value {
    let prompt = if images.is_empty() {
        prompt.into()
    } else {
        format!(
            "{prompt}\n\nREFERENCE IMAGES\nInspect these files with the Read tool:\n{}",
            images
                .iter()
                .map(|p| format!("- {p}"))
                .collect::<Vec<_>>()
                .join("\n")
        )
    };
    json!({"type":"user","session_id":"","parent_tool_use_id":null,"message":{"role":"user","content":[{"type":"text","text":prompt}]}})
}
/// [`user_message`] for a run that can't open a file: the pictures are in it.
pub fn message_with(prompt: &str, images: &[String]) -> std::io::Result<Value> {
    use base64::Engine as _;
    let mut message = user_message(prompt, &[]);
    let content = message["message"]["content"].as_array_mut().expect("a list");
    for path in images {
        let bytes = std::fs::read(path)?;
        let kind = if bytes.starts_with(&[0xff, 0xd8]) { "image/jpeg" } else { "image/png" };
        let data = base64::engine::general_purpose::STANDARD.encode(bytes);
        content.push(json!({"type":"image","source":{"type":"base64","media_type":kind,"data":data}}));
    }
    Ok(message)
}
struct Held {
    control: String,
    input: Value,
    texts: BTreeMap<String, String>,
    approval: bool,
}
struct Tool {
    id: String,
    name: String,
    input: String,
    /// Its script starts while it is written: nothing it waits for runs.
    live: bool,
    /// Its row carries its label already.
    named: bool,
}
/// The tool a run's scripts go through.
const SCRIPT: &str = "mcp__powermove__run_script";
pub struct Client {
    run: String,
    authority: Authority,
    held: BTreeMap<String, Held>,
    approvals: Approvals,
    session: Option<String>,
    streaming: bool,
    active_text_block: Option<u64>,
    text_emitted: bool,
    answer_ended: bool,
    tools: BTreeMap<u64, Tool>,
    /// The message being streamed has called a tool.
    called: bool,
    hidden: BTreeSet<String>,
    compact: Option<String>,
    compactions: usize,
    done: bool,
    steered: bool,
    last_result: Option<RunResult>,
    guard_prompt: Option<String>,
    automated: bool,
    auto_continuations: u8,
    total_auto_continuations: u8,
    wrote_in_turn: bool,
    wrote_any_turn: bool,
    delegated_in_turn: bool,
    unverified_ui_mod: bool,
    tool_uses: BTreeMap<String, (String, Value)>,
    deadline: u64,
}
/// Whether Claude Code says at its start that it has Powermove's tools and
/// nothing else: no tool, server, skill, command or added plugin of its own.
/// Without ours it could only talk.
/// The plugins built into it are its own code, and bring none of those here.
fn held(init: &Value) -> bool {
    let all = |key: &str, ours: fn(&Value) -> bool| init[key].as_array().is_none_or(|all| all.iter().all(ours));
    init["tools"].is_array()
        && all("tools", |tool| tool.as_str().is_some_and(|name| name.starts_with("mcp__powermove__")))
        && all("mcp_servers", |server| server["name"] == "powermove" && server["status"] != "failed")
        && all("plugins", |plugin| plugin["path"] == "builtin")
        && ["skills", "slash_commands"].iter().all(|key| all(key, |_| false))
}
impl Client {
    /// A queued user message may get its own CLI turn after the first result.
    /// Like Electron, close stdin on that result and retain the latest result
    /// until stdout ends, bounded by the run's existing deadline.
    pub fn steer(&mut self, prompt: &str, images: &[String]) -> Result<Effects, String> {
        if self.done || self.last_result.is_some() {
            return Err("Claude has finished reading input.".into());
        }
        self.steered = true;
        self.auto_continuations = 0;
        self.unverified_ui_mod = false;
        if self.text_emitted {
            self.answer_ended = true;
        }
        Ok(Effects {
            outgoing: vec![user_message(prompt, images)],
            ..Effects::default()
        })
    }
    pub fn awaiting_steered_exit(&self) -> bool {
        !self.done && self.last_result.is_some()
    }
    pub fn run_id(&self) -> &str {
        &self.run
    }

    pub fn new(run: String, authority: Authority, now: u64) -> Self {
        Self {
            run,
            authority,
            held: BTreeMap::new(),
            approvals: Approvals::default(),
            session: None,
            streaming: false,
            active_text_block: None,
            text_emitted: false,
            answer_ended: false,
            tools: BTreeMap::new(),
            called: false,
            hidden: BTreeSet::new(),
            compact: None,
            compactions: 0,
            done: false,
            steered: false,
            last_result: None,
            guard_prompt: None,
            automated: false,
            auto_continuations: 0,
            total_auto_continuations: 0,
            wrote_in_turn: false,
            wrote_any_turn: false,
            delegated_in_turn: false,
            unverified_ui_mod: false,
            tool_uses: BTreeMap::new(),
            deadline: now.saturating_add(3_600_000),
        }
    }
    pub fn with_guard_prompt(mut self, prompt: String) -> Self {
        self.guard_prompt = Some(prompt);
        self
    }
    /// A turn the host sent on its own (a repair after failed checks).
    pub fn automated(mut self, automated: bool) -> Self {
        self.automated = automated;
        self
    }
    pub fn receive(&mut self, v: Value) -> Effects {
        let mut e = Effects::default();
        if self.done {
            return e;
        }
        e.events.extend(crate::user_mcp::startup_warnings(&v));
        if let Some(s) = v["session_id"].as_str().filter(|s| crate::valid_id(s, 200))
            && self.session.as_deref() != Some(s)
        {
            self.session = Some(s.into());
            e.events.push(Event::Session {
                run: self.run.clone(),
                id: s.into(),
            });
        }
        match v["type"].as_str().unwrap_or("") {
            "control_request" | "control_cancel_request" => self.control(&v, &mut e),
            "system" => match v["subtype"].as_str().unwrap_or("") {
                "init" if self.authority.access == Access::Held && !held(&v) => {
                    self.finish(RunResult::failure(crate::launch::NOT_HELD, false), &mut e);
                }
                "status" if v["status"] == "compacting" => {
                    if self.compact.is_none() {
                        self.compact_start(&mut e);
                    }
                }
                "compact_boundary" => {
                    if self.compact.is_none() {
                        self.compact_start(&mut e);
                    }
                    let id = self.compact.take().unwrap();
                    e.trace(&self.run,json!({"kind":"tool-end","itemId":id,"isError":false,"output":"Earlier context summarized"}));
                }
                "api_retry" => {
                    let a = v["attempt"].as_u64().unwrap_or(0);
                    let m = v["max_retries"].as_u64().unwrap_or(0);
                    e.progress(
                        &self.run,
                        if a > 0 && m > 0 {
                            format!("Retrying the request ({a} of {m})…")
                        } else {
                            "Retrying the request…".into()
                        },
                    );
                }
                _ => {}
            },
            "stream_event" => {
                self.stream(&v["event"], v["parent_tool_use_id"].is_string(), &mut e)
            }
            "assistant" => {
                for b in v["message"]["content"].as_array().into_iter().flatten() {
                    if !self.streaming {
                        self.block(b, &mut e);
                    } else if b["type"] == "text" {
                        let progress = text(b, "text")
                            .split_whitespace()
                            .collect::<Vec<_>>()
                            .join(" ");
                        if !progress.is_empty() {
                            e.progress(&self.run, progress);
                        }
                    }
                }
            }
            "user" => {
                for b in v["message"]["content"].as_array().into_iter().flatten() {
                    if b["type"] == "tool_result" {
                        let tool_use_id = text(b, "tool_use_id");
                        let is_error = b["is_error"] == true;
                        let used = self.tool_uses.remove(&tool_use_id);
                        if used.as_ref().is_some_and(|(name, _)| name == SCRIPT) {
                            // Refused before it ran: what it began is taken back.
                            crate::live::written(&self.run, &tool_use_id, None);
                        }
                        if let Some((tool_name, tool_input)) = &used {
                            match continuation_guard::classify_tool_call(
                                tool_name,
                                tool_input,
                                b.get("content"),
                                is_error,
                            ) {
                                ToolEffect::ReadOnly => {}
                                ToolEffect::Write => {
                                    self.wrote_in_turn = true;
                                    self.wrote_any_turn = true;
                                }
                                ToolEffect::UiWrite => {
                                    self.wrote_in_turn = true;
                                    self.wrote_any_turn = true;
                                    self.unverified_ui_mod = true;
                                }
                                ToolEffect::CapturePanel => {
                                    self.unverified_ui_mod = false;
                                }
                                ToolEffect::Delegation => {
                                    self.delegated_in_turn = true;
                                }
                            }
                        }
                        if !self.hidden.contains(&tool_use_id) {
                            let mut trace = json!({"kind":"tool-end","itemId":b["tool_use_id"],"isError":is_error});
                            if let Some(output) = b.get("content") {
                                trace["output"] = json!(crate::trace::excerpt(output));
                                if let Some((tool_name, tool_input)) = &used
                                    && let Some(effects) =
                                        crate::trace::effects(tool_name, tool_input, output)
                                {
                                    trace["effects"] = effects;
                                }
                            }
                            e.trace(&self.run, trace);
                        }
                    }
                }
            }
            "result" => {
                // Telemetry counts: the turns and tokens this result reports.
                crate::stats::turns(&self.run, v["num_turns"].as_u64().unwrap_or(1) as u32);
                let usage = &v["usage"];
                let input = ["input_tokens", "cache_read_input_tokens", "cache_creation_input_tokens"]
                    .iter()
                    .filter_map(|k| usage[*k].as_u64())
                    .reduce(|a, b| a + b);
                crate::stats::tokens(&self.run, input, usage["output_tokens"].as_u64());
                let failed = v["is_error"] == true
                    || v["subtype"] == "error"
                    || v["subtype"]
                        .as_str()
                        .is_some_and(|s| s.starts_with("error_"));
                if !failed && !self.steered && self.held.is_empty() {
                    let output = v
                        .get("structured_output")
                        .filter(|v| !v.is_null())
                        .map(Value::to_string)
                        .unwrap_or_else(|| text(&v, "result"));
                    let brief = self
                        .guard_prompt
                        .as_deref()
                        .map(continuation_guard::user_brief)
                        .unwrap_or("");
                    if let Some(cont) = continuation_guard::evaluate(&TurnGuardInput {
                        enabled: self.guard_prompt.is_some(),
                        cancelled: self.done,
                        reported: self.done,
                        has_open_questions: !self.held.is_empty(),
                        auto_continuations: self.auto_continuations,
                        total_auto_continuations: self.total_auto_continuations,
                        brief,
                        automated: self.automated,
                        reply: &output,
                        wrote_in_turn: self.wrote_in_turn,
                        wrote_any_turn: self.wrote_any_turn,
                        delegated_in_turn: self.delegated_in_turn,
                        unverified_ui_mod: self.unverified_ui_mod,
                        use_aero_tools: false,
                    }) {
                        self.auto_continuations += 1;
                        self.total_auto_continuations += 1;
                        self.wrote_in_turn = false;
                        self.delegated_in_turn = false;
                        self.tool_uses.clear();
                        self.streaming = false;
                        if self.text_emitted {
                            e.trace(&self.run, json!({"kind":"answer-end"}));
                        }
                        self.text_emitted = false;
                        self.active_text_block = None;
                        self.answer_ended = false;
                        e.progress(&self.run, cont.progress());
                        e.outgoing.push(user_message(cont.prompt(false), &[]));
                        return e;
                    }
                }
                let result = if failed {
                    RunResult::failure(why_failed(&v), false)
                } else {
                    let output = v
                        .get("structured_output")
                        .filter(|v| !v.is_null())
                        .map(Value::to_string)
                        .unwrap_or_else(|| text(&v, "result"));
                    RunResult::success(output, self.authority.access)
                };
                if self.steered {
                    e.close_stdin = self.last_result.is_none();
                    self.last_result = Some(result);
                } else {
                    self.finish(result, &mut e);
                }
            }
            _ => e.events.push(Event::Notification(v)),
        }
        e
    }
    fn compact_start(&mut self, e: &mut Effects) {
        self.compactions += 1;
        let id = format!("claude-compact-{}", self.compactions);
        self.compact = Some(id.clone());
        e.trace(&self.run,json!({"kind":"tool-start","itemId":id,"toolName":"compact","label":"Compacting context"}));
    }
    fn control(&mut self, v: &Value, e: &mut Effects) {
        let Some(id) = v["request_id"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 200)
        else {
            return;
        };
        if v["type"] == "control_cancel_request" {
            let items = self
                .held
                .iter()
                .filter(|(_, h)| h.control == id)
                .map(|(k, _)| k.clone())
                .collect::<Vec<_>>();
            for item in items {
                self.held.remove(&item);
                e.trace(&self.run, json!({"kind":"question-closed","itemId":item}));
            }
            return;
        }
        let r = &v["request"];
        let input = r
            .get("input")
            .filter(|v| v.is_object())
            .cloned()
            .unwrap_or(json!({}));
        if r["subtype"] != "can_use_tool" {
            e.outgoing.push(json!({"type":"control_response","response":{"subtype":"error","request_id":id,"error":"Unsupported by Powermove."}}));
            return;
        }
        let item = text(r, "tool_use_id");
        if r["tool_name"] == "AskUserQuestion" && !item.is_empty() && !self.held.contains_key(&item)
        {
            let mut texts = BTreeMap::new();
            let questions=input["questions"].as_array().into_iter().flatten().take(6).enumerate().filter_map(|(i,q)|{
                let question=clip(&q["question"],1000);if question.is_empty(){return None;}
                let qid=format!("{item}-{i}");texts.insert(qid.clone(),text(q,"question"));
                let opts=q["options"].as_array().into_iter().flatten().take(8).filter_map(|o|{let label=clip(&o["label"],160);if label.is_empty(){None}else{Some(json!({"label":label,"description":clip(&o["description"],400)}))}}).collect::<Vec<_>>();
                let mut v=json!({"id":qid,"header":clip(&q["header"],80),"question":question,"options":opts,"allowOther":true,"secret":false});if q["multiSelect"]==true{v["multiSelect"]=json!(true);}Some(v)
            }).collect::<Vec<_>>();
            if !questions.is_empty() {
                self.hidden.insert(item.clone());
                self.held.insert(
                    item.clone(),
                    Held {
                        control: id.into(),
                        input,
                        texts,
                        approval: false,
                    },
                );
                e.trace(&self.run,json!({"kind":"question","itemId":item,"questions":questions,"transport":"reply","blocking":true}));
                return;
            }
        }
        if self.authority.claude_asks() {
            if self.approvals.allowed(&self.run) {
                respond(id, json!({"behavior":"allow","updatedInput":input}), e);
                return;
            }
            let item = format!("approval-{id}");
            if self.held.contains_key(&item) {
                return;
            }
            let tool = r["display_name"]
                .as_str()
                .or_else(|| r["tool_name"].as_str())
                .unwrap_or("a tool");
            let (title, detail, reason) =
                if r["tool_name"] == "Bash" && input["command"].is_string() {
                    (
                        if input["dangerouslyDisableSandbox"] == true {
                            "Run a command outside the project sandbox?".into()
                        } else {
                            "Run this command?".into()
                        },
                        text(&input, "command"),
                        clip(&input["description"], 600),
                    )
                } else if let Some(path) = input["file_path"]
                    .as_str()
                    .or_else(|| input["notebook_path"].as_str())
                {
                    (
                        format!("Allow {tool} to change a file outside the project?"),
                        path.into(),
                        String::new(),
                    )
                } else {
                    (
                        format!("Allow {tool}?"),
                        serde_json::to_string_pretty(&input).unwrap(),
                        String::new(),
                    )
                };
            e.trace(&self.run, question_card(&item, &title, &detail, &reason));
            self.held.insert(
                item,
                Held {
                    control: id.into(),
                    input,
                    texts: BTreeMap::new(),
                    approval: true,
                },
            );
            return;
        }
        respond(
            id,
            json!({"behavior":"deny","message":format!("Powermove does not allow {} in this run.",r["tool_name"].as_str().unwrap_or("this tool"))}),
            e,
        );
    }
    pub fn answer(
        &mut self,
        item: &str,
        answers: &BTreeMap<String, Vec<String>>,
    ) -> Option<Effects> {
        let h = self.held.remove(item)?;
        let mut e = Effects::default();
        if h.approval {
            let (allowed, message) = self.approvals.decide(
                &self.run,
                answers.get("decision").map(Vec::as_slice).unwrap_or(&[]),
            );
            respond(
                &h.control,
                if allowed {
                    json!({"behavior":"allow","updatedInput":h.input})
                } else {
                    json!({"behavior":"deny","message":message})
                },
                &mut e,
            );
        } else {
            let a = h
                .texts
                .iter()
                .filter_map(|(id, text)| {
                    let chosen = answers
                        .get(id)
                        .into_iter()
                        .flatten()
                        .map(|s| s.trim())
                        .filter(|s| !s.is_empty())
                        .collect::<Vec<_>>()
                        .join(", ");
                    if chosen.is_empty() {
                        None
                    } else {
                        Some((text.clone(), json!(chosen)))
                    }
                })
                .collect::<serde_json::Map<_, _>>();
            if a.is_empty() {
                respond(
                    &h.control,
                    json!({"behavior":"deny","message":"The user skipped the question. Continue with your best judgement."}),
                    &mut e,
                );
            } else {
                let mut input = h.input;
                input["answers"] = json!(a);
                respond(
                    &h.control,
                    json!({"behavior":"allow","updatedInput":input}),
                    &mut e,
                );
            }
        }
        Some(e)
    }
    fn emit_answer(&mut self, block_index: Option<u64>, text: Value, e: &mut Effects) {
        if text.as_str().is_none_or(str::is_empty) {
            return;
        }
        if self.answer_ended
            || (block_index.is_some()
                && self.active_text_block.is_some()
                && self.active_text_block != block_index)
        {
            e.trace(&self.run, json!({"kind":"answer-end"}));
            self.answer_ended = false;
        }
        if let Some(index) = block_index {
            self.active_text_block = Some(index);
        }
        self.text_emitted = true;
        e.trace(&self.run, json!({"kind":"answer","text":text}));
    }
    fn end_answer_for_hidden_tool(&mut self, e: &mut Effects) {
        if self.text_emitted && !self.answer_ended {
            e.trace(&self.run, json!({"kind":"answer-end"}));
        }
        self.text_emitted = false;
        self.active_text_block = None;
        self.answer_ended = false;
    }
    /// `nested`: a sub-agent's message, whose scripts run only once they arrive.
    fn stream(&mut self, v: &Value, nested: bool, e: &mut Effects) {
        match v["type"].as_str().unwrap_or("") {
            "message_start" => {
                self.streaming = true;
                // A message that starts again never finished its calls.
                for t in std::mem::take(&mut self.tools).values().filter(|t| t.live) {
                    crate::live::written(&self.run, &t.id, None);
                }
                self.called = false;
                if self.text_emitted {
                    self.answer_ended = true;
                    self.active_text_block = None;
                }
            }
            "content_block_start" => {
                let b = &v["content_block"];
                if b["type"] == "tool_use" {
                    let id = text(b, "id");
                    let name = text(b, "name");
                    let first = !std::mem::replace(&mut self.called, true)
                        && self.tool_uses.is_empty()
                        && !nested;
                    if name == "AskUserQuestion" {
                        self.hidden.insert(id.clone());
                        self.end_answer_for_hidden_tool(e);
                    }
                    if let Some(index) = v["index"].as_u64()
                        && self.tools.len() < 64
                    {
                        if name != "AskUserQuestion" {
                            e.trace(&self.run,json!({"kind":"tool-start","itemId":id,"toolName":name.to_lowercase(),"label":name}));
                        }
                        self.tools.insert(
                            index,
                            Tool {
                                id,
                                live: first && name == SCRIPT,
                                named: name != SCRIPT,
                                name,
                                input: String::new(),
                            },
                        );
                    }
                } else if b["type"] == "text" && !text(b, "text").is_empty() {
                    self.emit_answer(v["index"].as_u64(), b["text"].clone(), e);
                }
            }
            "content_block_delta" => {
                let d = &v["delta"];
                match d["type"].as_str().unwrap_or("") {
                    "text_delta" => self.emit_answer(
                        v["index"].as_u64(),
                        json!(crate::trace::fragment(&d["text"])),
                        e,
                    ),
                    "thinking_delta" => e.trace(
                        &self.run,
                        json!({"kind":"thought","text":crate::trace::fragment(&d["thinking"])}),
                    ),
                    "input_json_delta" => {
                        if let Some(t) = v["index"].as_u64().and_then(|i| self.tools.get_mut(&i))
                            && t.input.len() < 65536
                        {
                            let json = d["partial_json"].as_str().unwrap_or("");
                            if t.live {
                                crate::live::written(&self.run, &t.id, Some(json));
                            }
                            t.input.push_str(json);
                            t.input.truncate(t.input.floor_char_boundary(65536));
                            // Its row says what it does while it is written.
                            if !t.named && let Some(label) = crate::live::label(&t.input) {
                                t.named = true;
                                let detail = crate::trace::detail(&t.name, &json!({ "label": label }));
                                e.trace(&self.run, json!({"kind":"tool-start","itemId":t.id,
                                    "toolName":t.name.to_lowercase(),"label":crate::trace::label(&t.name),"detail":detail}));
                            }
                        }
                    }
                    _ => {}
                }
            }
            "content_block_stop" => {
                if v["index"].as_u64().is_some()
                    && v["index"].as_u64() == self.active_text_block
                {
                    self.answer_ended = true;
                }
                if let Some(t) = v["index"].as_u64().and_then(|i| self.tools.remove(&i))
                    && t.name != "AskUserQuestion"
                {
                    let input = serde_json::from_str(&t.input).unwrap_or(json!({}));
                    self.block(
                        &json!({"type":"tool_use","id":t.id,"name":t.name,"input":input}),
                        e,
                    );
                }
            }
            _ => {}
        }
    }
    fn block(&mut self, b: &Value, e: &mut Effects) {
        match b["type"].as_str().unwrap_or("") {
            "text" => {
                self.emit_answer(None, b["text"].clone(), e);
                self.answer_ended = true;
            }
            "thinking" => e.trace(&self.run, json!({"kind":"thought","text":b["thinking"]})),
            "tool_use" => {
                let name = text(b, "name");
                let id = text(b, "id");
                if name == "AskUserQuestion" {
                    self.hidden.insert(id);
                    self.end_answer_for_hidden_tool(e);
                    return;
                }
                if !id.is_empty() {
                    self.tool_uses.insert(id, (name.clone(), b["input"].clone()));
                }
                let tool = name.to_lowercase();
                let label = crate::trace::label(&name);
                let mut trace =
                    json!({"kind":"tool-start","itemId":b["id"],"toolName":tool,"label":label});
                let detail = crate::trace::detail(&name, &b["input"]);
                if !detail.is_empty() {
                    trace["detail"] = json!(detail);
                }
                if let Some(subject) = crate::trace::subject(&name, &b["input"]) {
                    trace["subject"] = subject;
                }
                if let Some(intent) = crate::trace::script_intent(&name, &b["input"]) {
                    trace["scriptIntent"] = json!(intent);
                }
                e.trace(&self.run, trace);
                e.progress(&self.run, format!("Using {label}…"));
            }
            _ => {}
        }
    }
    fn finish(&mut self, result: RunResult, e: &mut Effects) {
        if self.done {
            return;
        }
        self.done = true;
        for (item, h) in std::mem::take(&mut self.held) {
            respond(
                &h.control,
                json!({"behavior":"deny","message":"The run ended."}),
                e,
            );
            e.trace(&self.run, json!({"kind":"question-closed","itemId":item}));
        }
        self.approvals.close(&self.run);
        e.close_stdin = true;
        e.events.push(Event::Completed {
            run: self.run.clone(),
            result,
        });
    }
    pub fn cancel(&mut self) -> Effects {
        let mut e = Effects::default();
        self.finish(
            RunResult::failure("The Claude run was cancelled.", true),
            &mut e,
        );
        e
    }
    pub fn stopped(&mut self, reason: &str) -> Effects {
        let mut e = Effects::default();
        let result = if reason == crate::RUNTIME_STOPPED {
            self.last_result
                .take()
                .unwrap_or_else(|| RunResult::failure(reason, false))
        } else {
            RunResult::failure(reason, false)
        };
        self.finish(result, &mut e);
        e.events.push(Event::Stopped(reason.into()));
        e
    }
    pub fn tick(&mut self, now: u64) -> Effects {
        let mut e = Effects::default();
        if now >= self.deadline {
            self.finish(
                RunResult::failure("The coding agent took too long to respond.", false),
                &mut e,
            );
        }
        e
    }
}
fn respond(id: &str, response: Value, e: &mut Effects) {
    e.outgoing.push(json!({"type":"control_response","response":{"subtype":"success","request_id":id,"response":response}}));
}

/// Why no command of Claude Code's can run in Project access on a system that
/// stops its sandbox. No profile the system brings changes that.
pub(crate) const REFUSED: &str = "This system doesn’t let Claude Code keep its changes to your project, so use Codex here or give Claude Code Full access.";
/// What a failed result says went wrong: its text, or its list of errors
/// (a run that never started).
fn why_failed(result: &Value) -> String {
    let said = text(result, "result");
    let why = if said.is_empty() { result["errors"][0].as_str().unwrap_or_default().to_owned() } else { said };
    if why.is_empty() {
        return "Claude generation failed.".into();
    }
    if !why.contains("Sandbox required but unavailable") {
        return why;
    }
    if why.contains("AppArmor") {
        REFUSED
    } else {
        "Claude Code needs bubblewrap and socat to keep its commands to your project. Install both with your system’s package manager, then send your request again."
    }
    .into()
}
#[cfg(test)]
mod steering_tests {
    use super::*;
    use crate::Access;
    fn client() -> Client {
        Client::new(
            "run".into(),
            Authority::new(Access::Editor, crate::ApprovalMode::Auto, false).unwrap(),
            0,
        )
    }
    /// A script's row carries its label from the moment it is written.
    #[test]
    fn a_script_is_named_while_it_is_written() {
        let mut c = client();
        let mut rows = |event: Value| {
            let e = c.receive(json!({"type":"stream_event","event":event}));
            let traces = e.events.into_iter().filter_map(|e| match e {
                Event::Trace { value, .. } => value["detail"].as_str().map(str::to_owned),
                _ => None,
            });
            traces.collect::<Vec<_>>()
        };
        let piece = |text: &str| json!({"type":"content_block_delta","index":0,
            "delta":{"type":"input_json_delta","partial_json":text}});
        rows(json!({"type":"message_start"}));
        rows(json!({"type":"content_block_start","index":0,
            "content_block":{"type":"tool_use","id":"a","name":SCRIPT}}));
        assert!(rows(piece("{\"label\":\"Type ")).is_empty());
        assert_eq!(rows(piece("build\",\"script\":\"")), ["Type build"]);
        assert!(rows(piece("await pm")).is_empty());
    }
    /// Only a script nothing runs before is handed on as it is written.
    #[test]
    fn a_messages_first_script_is_heard_as_it_is_written() {
        let grant = crate::launch::grants::issue_for_workspace(
            "claude-live", Access::Project, None, None, None, None,
        )
        .unwrap();
        let heard = std::sync::Arc::new(std::sync::Mutex::new(vec![]));
        let into = heard.clone();
        let _listening = crate::live::listen(
            grant.token(),
            std::sync::Arc::new(move |call: &str, json: Option<&str>| {
                into.lock().unwrap().push((call.to_owned(), json.map(str::to_owned)));
            }),
        );
        let mut c = Client::new(
            "claude-live".into(),
            Authority::new(Access::Project, crate::ApprovalMode::Auto, false).unwrap(),
            0,
        );
        let mut event = |parent: Value, event: Value| {
            c.receive(json!({"type":"stream_event","parent_tool_use_id":parent,"event":event}));
            std::mem::take(&mut *heard.lock().unwrap())
        };
        let start = |index: u64, id: &str, name: &str| json!({"type":"content_block_start","index":index,
            "content_block":{"type":"tool_use","id":id,"name":name}});
        let piece = |index: u64, text: &str| json!({"type":"content_block_delta","index":index,
            "delta":{"type":"input_json_delta","partial_json":text}});
        let begin = json!({"type":"message_start"});
        let said = |id: &str, text: &str| vec![(id.to_owned(), Some(text.to_owned()))];
        event(Value::Null, begin.clone());
        event(Value::Null, start(0, "a", SCRIPT));
        assert_eq!(event(Value::Null, piece(0, "{\"scr")), said("a", "{\"scr"));
        // The message broke off and starts again.
        assert_eq!(event(Value::Null, begin.clone()), [("a".to_owned(), None)]);
        event(Value::Null, start(0, "b", "Read"));
        event(Value::Null, start(1, "c", SCRIPT));
        assert_eq!(event(Value::Null, piece(1, "{")), []);
        // A sub-agent's.
        event(json!("task"), begin);
        event(json!("task"), start(0, "d", SCRIPT));
        assert_eq!(event(json!("task"), piece(0, "{")), []);
    }
    #[test]
    fn steer_during_final_answer_waits_for_last_result() {
        let mut c = client();
        c.receive(json!({"type":"assistant","message":{"content":[{"type":"text","text":"First answer"}]}}));
        c.steer("Make it blue", &[]).unwrap();
        let first = c.receive(json!({"type":"result","result":"First answer"}));
        assert!(first.close_stdin);
        assert!(
            !first
                .events
                .iter()
                .any(|e| matches!(e, Event::Completed { .. }))
        );
        assert!(c.steer("Too late", &[]).is_err());
        let last = c.receive(json!({"type":"result","result":"Blue answer"}));
        assert!(!last.close_stdin);
        assert!(last.events.is_empty());
        let exit = c.stopped("Agent runtime stopped.");
        assert!(exit.events.iter().any(|e| matches!(e, Event::Completed { result, .. } if *result == RunResult::success("Blue answer".into(), Access::Editor))));
    }
    #[test]
    fn steer_before_output_and_consumed_by_tool_can_finish_with_one_result() {
        let mut c = client();
        c.steer("Make it blue", &[]).unwrap();
        c.receive(json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":"tool","name":"Read","input":{}}]}}));
        let result = c.receive(json!({"type":"result","result":"Done"}));
        assert!(result.close_stdin);
        assert!(c.awaiting_steered_exit());
        assert!(
            c.stopped("Agent runtime stopped.")
                .events
                .iter()
                .any(|e| matches!(e, Event::Completed { .. }))
        );
    }
    #[test]
    fn multiple_text_blocks_and_ask_user_question_emit_answer_end() {
        let mut c = client();
        let _ = c.receive(json!({"type":"stream_event","event":{"type":"message_start","message":{"id":"m1"}}}));
        let e1 = c.receive(json!({"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"First done."}}}));
        assert!(matches!(
            e1.events.as_slice(),
            [Event::Trace { value, .. }] if value == &json!({"kind":"answer","text":"First done."})
        ));
        let stop = c.receive(json!({"type":"stream_event","event":{"type":"content_block_stop","index":0}}));
        assert!(stop.events.is_empty());
        let e2 = c.receive(json!({"type":"stream_event","event":{"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"Second block."}}}));
        assert_eq!(
            e2.events
                .into_iter()
                .filter_map(|ev| match ev {
                    Event::Trace { value, .. } => Some(value),
                    _ => None,
                })
                .collect::<Vec<_>>(),
            vec![
                json!({"kind":"answer-end"}),
                json!({"kind":"answer","text":"Second block."}),
            ]
        );
        let q = c.receive(json!({"type":"stream_event","event":{"type":"content_block_start","index":2,"content_block":{"type":"tool_use","id":"ask-1","name":"AskUserQuestion"}}}));
        assert!(q.events.iter().any(|ev| matches!(ev, Event::Trace { value, .. } if value == &json!({"kind":"answer-end"}))));
    }
    #[test]
    fn continuation_guard_catches_unexecuted_plan_and_unverified_ui_mod() {
        let mut c = Client::new(
            "run".into(),
            Authority::new(Access::Project, crate::ApprovalMode::Auto, false).unwrap(),
            0,
        )
        .with_guard_prompt("Style the editor like After Effects".into());

        // Case A: announces plan with 0 writes -> keeps stdin open and sends continuation user_message.
        let _ = c.receive(json!({"type":"assistant","message":{"content":[{"type":"text","text":"I'll restyle the workspace now."}]}}));
        let r1 = c.receive(json!({"type":"result","result":"I'll restyle the workspace now."}));
        assert!(!r1.close_stdin);
        assert!(!r1.events.iter().any(|e| matches!(e, Event::Completed { .. })));
        assert_eq!(r1.outgoing.len(), 1);
        assert!(r1.events.iter().any(|e| matches!(e, Event::Trace { value, .. } if value == &json!({"kind":"answer-end"}))));

        // Case B: modifies UI via run_script without capture_panel -> continues with capture_panel prompt.
        let _ = c.receive(json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":"t1","name":"mcp__powermove__run_script","input":{"script":"await pm.theme.patch({ accent: '#3d7eff' });"}}]}}));
        let _ = c.receive(json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":[{"type":"text","text":"{\"ok\":true,\"changed\":true}"}],"is_error":false}]}}));
        let r2 = c.receive(json!({"type":"result","result":"Updated the theme."}));
        assert!(!r2.close_stdin);
        assert_eq!(r2.outgoing.len(), 1);
        assert!(r2.outgoing[0]["message"]["content"][0]["text"].as_str().unwrap().contains("capture_panel"));

        // After capture_panel, result finishes normally.
        let _ = c.receive(json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":"t2","name":"mcp__powermove__capture_panel","input":{"panelId":"window"}}]}}));
        let _ = c.receive(json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t2","content":[{"type":"text","text":"{\"ok\":true}"}],"is_error":false}]}}));
        let r3 = c.receive(json!({"type":"result","result":"Verified."}));
        assert!(r3.close_stdin);
        assert!(r3.events.iter().any(|e| matches!(e, Event::Completed { .. })));
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_run_that_never_started_says_why() {
        let why = |v| super::why_failed(&v);
        assert_eq!(why(serde_json::json!({"result": "Overloaded", "errors": ["no"]})), "Overloaded");
        assert_eq!(why(serde_json::json!({"errors": ["No conversation found"]})), "No conversation found");
        assert_eq!(why(serde_json::json!({})), "Claude generation failed.");
        let missing = "Sandbox required but unavailable: socat not installed";
        assert!(why(serde_json::json!({"errors": [missing]})).contains("Install both"));
        let refused = "Sandbox required but unavailable: Ubuntu's AppArmor restriction stops bubblewrap";
        assert!(why(serde_json::json!({"errors": [refused]})).contains("Full access"));
    }
}
