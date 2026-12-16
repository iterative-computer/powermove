//! Antigravity's Agent Client Protocol (ACP) client over JSON-RPC 2.0 stdio.
//! One client per CLI run; the process worker owns IO and reaping.
use crate::{
    Effects, Event, RunResult,
    approvals::{Approvals, Authority, question_card},
    text,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

/// The launch parameters an Antigravity run needs before its ACP session starts.
pub struct Options {
    pub run: String,
    pub cwd: String,
    pub prompt: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    /// ACP session mode: `default`, `accept-edits`, `auto` or `plan`.
    pub mode: Option<String>,
    pub images: Vec<String>,
    /// ACP `session/new` MCP servers (the Powermove tool server and any user servers).
    pub mcp_servers: Vec<Value>,
}

/// A held permission or question request waiting for the person's answer.
enum Held {
    Permission {
        rpc: Value,
        allow_once: Option<String>,
        allow_always: Option<String>,
        reject: Option<String>,
    },
    Elicitation {
        rpc: Value,
        fields: Vec<ElicitationField>,
    },
}

struct ElicitationField {
    key: String,
    title: String,
    options: Vec<(Value, String)>,
    multi: bool,
    other: Option<String>,
}

pub struct Client {
    run: String,
    authority: Authority,
    cwd: String,
    prompt: String,
    model: Option<String>,
    effort: Option<String>,
    mode: Option<String>,
    images: Vec<String>,
    mcp_servers: Vec<Value>,
    next_id: u64,
    initialize_id: Option<u64>,
    session: Option<String>,
    pending_session_new: Option<u64>,
    config_ids: BTreeSet<u64>,
    prompt_id: Option<u64>,
    prompt_sent: bool,
    answer_text: String,
    answer_emitted: bool,
    tools: BTreeSet<String>,
    tool_details: BTreeMap<String, String>,
    held: BTreeMap<String, Held>,
    approvals: Approvals,
    done: bool,
    deadline: u64,
}

fn rpc(id: u64, method: &str, params: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
}
fn notification(method: &str, params: Value) -> Value {
    json!({"jsonrpc":"2.0","method":method,"params":params})
}
fn id_string(id: &Value) -> Option<String> {
    match id {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}
fn image_mime(path: &str) -> Option<&'static str> {
    let lower = path.to_ascii_lowercase();
    if lower.ends_with(".png") {
        Some("image/png")
    } else if lower.ends_with(".jpg") || lower.ends_with(".jpeg") {
        Some("image/jpeg")
    } else if lower.ends_with(".webp") {
        Some("image/webp")
    } else if lower.ends_with(".gif") {
        Some("image/gif")
    } else {
        None
    }
}
fn content_text(content: &Value) -> String {
    content["text"].as_str().unwrap_or_default().to_owned()
}
fn is_model_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id.starts_with(|c: char| c.is_ascii_alphanumeric())
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._:/[]-#@".contains(c))
}
fn tool_output(update: &Value) -> String {
    let mut parts = Vec::new();
    if let Some(items) = update["content"].as_array() {
        for item in items {
            match item["type"].as_str() {
                Some("content") | None => {
                    let inner = if item.get("content").is_some() {
                        &item["content"]
                    } else {
                        item
                    };
                    if inner["type"] == "text" || inner["text"].is_string() {
                        let value = content_text(inner);
                        if !value.is_empty() {
                            parts.push(value);
                        }
                    }
                }
                Some("diff") => {
                    if let Some(path) = item["path"].as_str().filter(|s| !s.is_empty()) {
                        parts.push(path.to_owned());
                    }
                }
                _ => {}
            }
        }
    }
    if parts.is_empty() {
        for key in ["rawOutput", "error"] {
            if let Some(value) = update.get(key).filter(|v| !v.is_null()) {
                let rendered = match value {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                };
                if !rendered.is_empty() {
                    parts.push(rendered);
                    break;
                }
            }
        }
    }
    parts.join("\n")
}
/// Antigravity calls every MCP tool through `call_mcp_tool` with the server and
/// tool names in `rawInput`.
fn mcp_target(update: &Value) -> Option<(String, String)> {
    let raw = &update["rawInput"];
    let args = &update["args"];
    let server = raw["ServerName"]
        .as_str()
        .or_else(|| args["ServerName"].as_str())
        .or_else(|| raw["server"].as_str())?;
    let tool = raw["ToolName"]
        .as_str()
        .or_else(|| args["ToolName"].as_str())
        .or_else(|| raw["tool"].as_str())?;
    (!server.is_empty() && !tool.is_empty()).then(|| (server.to_owned(), tool.to_owned()))
}
fn is_mcp_call(update: &Value) -> bool {
    mcp_target(update).is_some() || update["name"].as_str() == Some("call_mcp_tool")
}
fn is_powermove_mcp(update: &Value) -> bool {
    if let Some((server, _)) = mcp_target(update) {
        return server.eq_ignore_ascii_case("powermove");
    }
    let name = update["name"]
        .as_str()
        .unwrap_or_default()
        .to_ascii_lowercase();
    name.starts_with("powermove_")
        || name.starts_with("powermove__")
        || name.starts_with("mcp__powermove__")
}
fn tool_name(update: &Value) -> String {
    if let Some((server, tool)) = mcp_target(update) {
        if server.eq_ignore_ascii_case("powermove") {
            return format!("mcp__powermove__{tool}");
        }
        let server = server
            .to_ascii_lowercase()
            .replace(|c: char| !c.is_ascii_alphanumeric(), "-");
        return format!("mcp__{server}__{tool}");
    }
    let name = update["name"].as_str().unwrap_or_default();
    if !name.is_empty() {
        let lower = name.to_ascii_lowercase();
        if let Some(tool) = lower.strip_prefix("powermove_") {
            return format!("mcp__powermove__{tool}");
        }
        return lower;
    }
    update["kind"]
        .as_str()
        .unwrap_or("tool")
        .to_ascii_lowercase()
}
fn tool_label(update: &Value) -> String {
    if let Some((server, tool)) = mcp_target(update) {
        let target = if server.eq_ignore_ascii_case("powermove") {
            format!("mcp__powermove__{tool}")
        } else {
            tool
        };
        return crate::trace::label(&target);
    }
    let kind = update["kind"].as_str().unwrap_or_default();
    match kind {
        "read" => "Read".into(),
        "edit" | "delete" | "move" => "Edit".into(),
        "execute" => "Run".into(),
        "search" => "Search".into(),
        "fetch" => "Fetch".into(),
        "think" => "Agent".into(),
        _ => {
            let name = tool_name(update);
            if name.is_empty() || name == "tool" {
                "Tool".into()
            } else {
                crate::trace::label(&name)
            }
        }
    }
}
fn one_line(value: &str) -> String {
    crate::trace::truncate(
        &value
            .replace("\r\n", "\n")
            .replace('\r', "\n")
            .replace('\n', " ⏎ "),
        200,
    )
}
fn tool_detail(update: &Value) -> String {
    let raw = &update["rawInput"];
    let name = update["name"].as_str().unwrap_or_default();
    let (tool, input) = if let Some((server, tool)) = mcp_target(update) {
        let target = if server.eq_ignore_ascii_case("powermove") {
            format!("mcp__powermove__{tool}")
        } else {
            tool
        };
        (
            target,
            raw.get("Arguments")
                .cloned()
                .or_else(|| update["args"].get("Arguments").cloned())
                .unwrap_or(Value::Null),
        )
    } else {
        (name.to_owned(), raw.clone())
    };
    if input.is_object() {
        let from_trace = crate::trace::detail(&tool, &input);
        if !from_trace.is_empty() {
            return from_trace;
        }
        for key in [
            "CommandLine",
            "command",
            "AbsolutePath",
            "FilePath",
            "TargetFile",
            "DirectoryPath",
            "Path",
            "file_path",
            "path",
            "Query",
            "query",
            "URL",
            "url",
            "Description",
            "description",
            "toolSummary",
        ] {
            if let Some(value) = input[key].as_str().filter(|s| !s.trim().is_empty()) {
                return one_line(value);
            }
        }
        if input.as_object().is_some_and(|o| !o.is_empty()) {
            let rendered = serde_json::to_string(&input).unwrap_or_default();
            if !rendered.is_empty() && rendered != "{}" {
                return crate::trace::truncate(&rendered, 200);
            }
        }
    }
    let title = update["title"].as_str().unwrap_or_default().trim();
    if title.is_empty() {
        String::new()
    } else {
        one_line(title)
    }
}
fn path_outside_workspace(raw: &Value, cwd: &str) -> bool {
    fn walk(value: &Value, cwd: &Path, outside: &mut bool) {
        if *outside {
            return;
        }
        match value {
            Value::Object(map) => {
                for (key, value) in map {
                    let lower = key.to_ascii_lowercase();
                    let pathish = lower.contains("path")
                        || lower.contains("file")
                        || lower.contains("dir")
                        || lower.contains("workspace");
                    if pathish && let Some(path) = value.as_str().filter(|s| !s.trim().is_empty()) {
                        let path = Path::new(path);
                        if path.is_absolute() && !path.starts_with(cwd) {
                            *outside = true;
                            return;
                        }
                    }
                    walk(value, cwd, outside);
                }
            }
            Value::Array(items) => {
                for item in items {
                    walk(item, cwd, outside);
                }
            }
            _ => {}
        }
    }
    let mut outside = false;
    walk(raw, Path::new(cwd), &mut outside);
    outside
}

fn elicitation_choices(value: &Value) -> Vec<(Value, String)> {
    let mut out = Vec::new();
    let entries = value["oneOf"]
        .as_array()
        .or_else(|| value["anyOf"].as_array());
    if let Some(entries) = entries {
        for entry in entries {
            let label = entry["title"]
                .as_str()
                .or_else(|| entry["const"].as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let Some(label) = label else {
                continue;
            };
            let choice = entry.get("const").cloned().unwrap_or_else(|| json!(label));
            if !out.iter().any(|(_, existing)| existing == label) {
                out.push((choice, label.to_owned()));
            }
        }
    } else if let Some(entries) = value["enum"].as_array() {
        for entry in entries {
            let Some(label) = entry.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
                continue;
            };
            if !out.iter().any(|(_, existing)| existing == label) {
                out.push((json!(label), label.to_owned()));
            }
        }
    }
    out
}
fn elicitation_fields(schema: &Value) -> Vec<ElicitationField> {
    let Some(properties) = schema["properties"].as_object() else {
        return vec![];
    };
    let mut fields = Vec::new();
    for (key, property) in properties {
        if key.ends_with("_other") && properties.contains_key(&key[..key.len() - 6]) {
            continue;
        }
        let other_key = format!("{key}_other");
        let other = properties.contains_key(&other_key).then_some(other_key);
        let multi = property["type"] == "array";
        let source = if multi { &property["items"] } else { property };
        let title = property["title"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(key)
            .to_owned();
        fields.push(ElicitationField {
            key: key.clone(),
            title,
            options: elicitation_choices(source),
            multi,
            other,
        });
    }
    fields
}

impl Client {
    pub fn new(options: Options, authority: Authority) -> Result<Self, String> {
        if let Some(model) = options.model.as_deref().filter(|m| !m.is_empty())
            && !is_model_id(model)
        {
            return Err("Invalid Antigravity model id.".into());
        }
        if let Some(effort) = options.effort.as_deref().filter(|e| !e.is_empty())
            && effort != "default"
            && !crate::valid_id(effort, 40)
        {
            return Err("Invalid Antigravity effort.".into());
        }
        if let Some(mode) = options.mode.as_deref().filter(|m| !m.is_empty())
            && !matches!(mode, "default" | "accept-edits" | "auto" | "plan")
        {
            return Err("Invalid Antigravity mode.".into());
        }
        Ok(Self {
            run: options.run,
            authority,
            cwd: options.cwd,
            prompt: options.prompt,
            model: options.model.filter(|m| !m.is_empty()),
            effort: options.effort.filter(|e| !e.is_empty() && e != "default"),
            mode: options.mode.filter(|m| !m.is_empty()),
            images: options.images,
            mcp_servers: options.mcp_servers,
            next_id: 1,
            initialize_id: None,
            session: None,
            pending_session_new: None,
            config_ids: BTreeSet::new(),
            prompt_id: None,
            prompt_sent: false,
            answer_text: String::new(),
            answer_emitted: false,
            tools: BTreeSet::new(),
            tool_details: BTreeMap::new(),
            held: BTreeMap::new(),
            approvals: Approvals::default(),
            done: false,
            deadline: 3_600_000,
        })
    }
    pub fn with_deadline(mut self, deadline: u64) -> Self {
        self.deadline = deadline;
        self
    }
    pub fn run_id(&self) -> &str {
        &self.run
    }
    fn request(&mut self, method: &str, params: Value) -> (u64, Value) {
        let id = self.next_id;
        self.next_id += 1;
        (id, rpc(id, method, params))
    }
    /// Build the initial wire frames: ACP initialize first.
    pub fn start(&mut self) -> Vec<Value> {
        let (id, initialize) = self.request(
            "initialize",
            json!({
                "protocolVersion": 1,
                "clientCapabilities": {
                    "fs": {"readTextFile": false, "writeTextFile": false},
                    "terminal": false,
                    "elicitation": {"form": true}
                },
                "clientInfo": {"name": "powermove", "title": "Powermove", "version": env!("CARGO_PKG_VERSION")}
            }),
        );
        self.initialize_id = Some(id);
        vec![initialize]
    }
    fn new_session(&mut self) -> Effects {
        let (id, message) = self.request(
            "session/new",
            json!({"cwd": self.cwd, "mcpServers": self.mcp_servers}),
        );
        self.pending_session_new = Some(id);
        Effects {
            outgoing: vec![message],
            ..Effects::default()
        }
    }
    fn configure(&mut self) -> Effects {
        let Some(session) = self.session.clone() else {
            return Effects::default();
        };
        let mut effects = Effects::default();
        if let Some(model) = self.model.clone() {
            let (id, message) = self.request(
                "session/set_config_option",
                json!({"sessionId": session, "configId": "model", "value": model}),
            );
            self.config_ids.insert(id);
            effects.outgoing.push(message);
        }
        if let Some(effort) = self.effort.clone() {
            let (id, message) = self.request(
                "session/set_config_option",
                json!({"sessionId": session, "configId": "thought_level", "value": effort}),
            );
            self.config_ids.insert(id);
            effects.outgoing.push(message);
        }
        if let Some(mode) = self.mode.clone() {
            let (id, message) = self.request(
                "session/set_config_option",
                json!({"sessionId": session, "configId": "mode", "value": mode}),
            );
            self.config_ids.insert(id);
            effects.outgoing.push(message);
        }
        if self.config_ids.is_empty() {
            effects.append(self.send_prompt());
        }
        effects
    }
    fn send_prompt(&mut self) -> Effects {
        let Some(session) = self.session.clone() else {
            return Effects::default();
        };
        if self.prompt_sent {
            return Effects::default();
        }
        self.prompt_sent = true;
        let mut content = Vec::new();
        let mut text = self.prompt.clone();
        for image in &self.images {
            let Some(mime) = image_mime(image) else {
                continue;
            };
            let Ok(bytes) = fs::read(Path::new(image)) else {
                continue;
            };
            if bytes.len() > 16 * 1024 * 1024 {
                text.push_str(&format!(
                    "\n\nREFERENCE IMAGE (too large to attach inline): {image}"
                ));
                continue;
            }
            content.push(json!({
                "type": "image",
                "mimeType": mime,
                "data": STANDARD.encode(bytes),
            }));
        }
        let mut prompt = vec![json!({"type": "text", "text": text})];
        prompt.extend(content);
        let (id, message) = self.request(
            "session/prompt",
            json!({"sessionId": session, "prompt": prompt}),
        );
        self.prompt_id = Some(id);
        Effects {
            outgoing: vec![message],
            ..Effects::default()
        }
    }
    fn finish(&mut self, result: RunResult) -> Effects {
        if self.done {
            return Effects::default();
        }
        self.done = true;
        let mut e = Effects::default();
        for (_, held) in std::mem::take(&mut self.held) {
            let (rpc, result) = match held {
                Held::Permission { rpc, .. } => (rpc, json!({"outcome": {"outcome": "cancelled"}})),
                Held::Elicitation { rpc, .. } => (rpc, json!({"action": "cancel"})),
            };
            e.outgoing.push(json!({
                "jsonrpc": "2.0",
                "id": rpc,
                "result": result
            }));
        }
        self.approvals.close(&self.run);
        if self.answer_emitted {
            e.trace(&self.run, json!({"kind": "answer-end"}));
        }
        e.close_stdin = true;
        e.events.push(Event::Completed {
            run: self.run.clone(),
            result,
        });
        e
    }
    pub fn cancel(&mut self, run: &str) -> Option<Effects> {
        if run != self.run || self.done {
            return None;
        }
        let mut e = Effects::default();
        if let Some(session) = self.session.clone() {
            e.outgoing.push(notification(
                "session/cancel",
                json!({"sessionId": session}),
            ));
        }
        e.append(self.finish(RunResult::failure(
            "The Antigravity run was cancelled.",
            true,
        )));
        Some(e)
    }
    pub fn stopped(&mut self, reason: &str) -> Effects {
        let mut e = Effects::default();
        if !self.done {
            let result = if reason == crate::RUNTIME_STOPPED {
                RunResult::failure("Antigravity stopped without a result.", false)
            } else {
                RunResult::failure(reason, false)
            };
            e.append(self.finish(result));
        }
        e.events.push(Event::Stopped(reason.into()));
        e
    }
    pub fn tick(&mut self, now: u64) -> Effects {
        if !self.done && now >= self.deadline {
            return self.finish(RunResult::failure(
                "The Antigravity run took too long to respond.",
                false,
            ));
        }
        Effects::default()
    }
    pub fn answer(
        &mut self,
        item: &str,
        answers: &BTreeMap<String, Vec<String>>,
    ) -> Option<Effects> {
        let held = self.held.remove(item)?;
        let (rpc, result) = match held {
            Held::Permission {
                rpc,
                allow_once,
                allow_always,
                reject,
            } => {
                let (allowed, _) = self.approvals.decide(
                    &self.run,
                    answers.get("decision").map(Vec::as_slice).unwrap_or(&[]),
                );
                // "Allow for this run" stays in Powermove's in-memory Approvals:
                // Antigravity's allow_always would save a durable project rule.
                let option = if allowed {
                    allow_once.or(allow_always)
                } else {
                    reject
                };
                let result = match option {
                    Some(option_id) => {
                        json!({"outcome": {"outcome": "selected", "optionId": option_id}})
                    }
                    None => json!({"outcome": {"outcome": "cancelled"}}),
                };
                (rpc, result)
            }
            Held::Elicitation { rpc, fields } => {
                let mut content = serde_json::Map::new();
                for field in &fields {
                    let given = answers.get(&field.key).map(Vec::as_slice).unwrap_or(&[]);
                    let mut selected: Vec<Value> = Vec::new();
                    let mut other: Vec<String> = Vec::new();
                    for answer in given.iter().map(|s| s.trim()).filter(|s| !s.is_empty()) {
                        if let Some((value, _)) =
                            field.options.iter().find(|(_, label)| label == answer)
                        {
                            if field.multi {
                                if !selected.contains(value) {
                                    selected.push(value.clone());
                                }
                            } else if selected.is_empty() {
                                selected.push(value.clone());
                            }
                        } else {
                            other.push(answer.to_owned());
                        }
                    }
                    if field.multi {
                        if let Some(key) = &field.other {
                            content.insert(field.key.clone(), Value::Array(selected.clone()));
                            if !other.is_empty() {
                                content.insert(key.clone(), json!(other.join(", ")));
                            }
                        } else if !other.is_empty() {
                            let mut values = selected;
                            values.push(json!(other.join(", ")));
                            content.insert(field.key.clone(), Value::Array(values));
                        } else {
                            content.insert(field.key.clone(), Value::Array(selected));
                        }
                    } else {
                        if let Some(value) = selected.first() {
                            content.insert(field.key.clone(), value.clone());
                        }
                        if let Some(key) = &field.other {
                            if !other.is_empty() {
                                content.insert(key.clone(), json!(other.join(", ")));
                            }
                        } else if let Some(text) = other.first() {
                            content.insert(field.key.clone(), json!(text));
                        }
                    }
                }
                let result = if content.is_empty() {
                    json!({"action": "decline"})
                } else {
                    json!({"action": "accept", "content": Value::Object(content)})
                };
                (rpc, result)
            }
        };
        Some(Effects {
            outgoing: vec![json!({"jsonrpc": "2.0", "id": rpc, "result": result})],
            ..Effects::default()
        })
    }
    fn respond(&mut self, e: &mut Effects, id: &Value, outcome: Value) {
        e.outgoing.push(json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {"outcome": outcome}
        }));
    }
    fn respond_action(&mut self, e: &mut Effects, id: &Value, action: &str) {
        e.outgoing.push(json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {"action": action}
        }));
    }
    fn elicitation(&mut self, id: &Value, params: &Value, e: &mut Effects) {
        if self.done {
            self.respond_action(e, id, "cancel");
            return;
        }
        let fields = elicitation_fields(&params["requestedSchema"]);
        if fields.is_empty() {
            self.respond_action(e, id, "decline");
            return;
        }
        let item =
            id_string(id).map_or_else(|| "elicitation".into(), |s| format!("elicitation-{s}"));
        if self.held.contains_key(&item) {
            return;
        }
        let questions = fields
            .iter()
            .enumerate()
            .map(|(index, field)| {
                let mut question = json!({
                    "id": field.key,
                    "header": if fields.len() == 1 {
                        "Question".to_owned()
                    } else {
                        format!("Question {}", index + 1)
                    },
                    "question": field.title,
                    "options": field
                        .options
                        .iter()
                        .map(|(_, label)| json!({"label": label, "description": ""}))
                        .collect::<Vec<_>>(),
                    "allowOther": true,
                    "secret": false,
                });
                if field.multi {
                    question["multiSelect"] = json!(true);
                }
                question
            })
            .collect::<Vec<_>>();
        e.trace(
            &self.run,
            json!({
                "kind": "question",
                "itemId": item,
                "transport": "reply",
                "blocking": true,
                "questions": questions
            }),
        );
        self.held.insert(
            item,
            Held::Elicitation {
                rpc: id.clone(),
                fields,
            },
        );
    }
    fn select(&mut self, e: &mut Effects, id: &Value, option: Option<String>) {
        let outcome = match option {
            Some(option_id) => json!({"outcome": "selected", "optionId": option_id}),
            None => json!({"outcome": "cancelled"}),
        };
        self.respond(e, id, outcome);
    }
    fn permission(&mut self, id: &Value, params: &Value, e: &mut Effects) {
        if self.done {
            self.respond(e, id, json!({"outcome": "cancelled"}));
            return;
        }
        let options = params["options"].as_array().cloned().unwrap_or_default();
        let option_of = |kind: &str| {
            options.iter().find_map(|o| {
                (o["kind"] == kind)
                    .then(|| o["optionId"].as_str().map(str::to_owned))
                    .flatten()
            })
        };
        let allow_once = option_of("allow_once").or_else(|| option_of("allow_always"));
        let allow_always = option_of("allow_always");
        let reject = option_of("reject_once").or_else(|| option_of("reject_always"));
        let tool = &params["toolCall"];
        let mcp = is_mcp_call(tool);
        let powermove = is_powermove_mcp(tool);
        match self.authority.access {
            // Editor runs edit through Powermove's own tools only. Antigravity
            // gates its own shell/edit tools with permission requests; allow
            // Powermove's MCP tool and refuse everything else.
            crate::Access::Editor => {
                let option = if powermove {
                    allow_once.or(allow_always)
                } else {
                    reject
                };
                self.select(e, id, option);
                return;
            }
            // Computer runs have no extra restrictions.
            crate::Access::Computer => {
                self.select(e, id, allow_once.or(allow_always));
                return;
            }
            crate::Access::Project => {
                if powermove || mcp {
                    self.select(e, id, allow_once.or(allow_always));
                    return;
                }
                if path_outside_workspace(&tool["rawInput"], &self.cwd) {
                    self.select(e, id, reject);
                    return;
                }
                if self.approvals.allowed(&self.run) {
                    if let Some(option) = allow_once.clone().or_else(|| allow_always.clone()) {
                        self.select(e, id, Some(option));
                        return;
                    }
                }
                let item =
                    id_string(id).map_or_else(|| "approval".into(), |s| format!("approval-{s}"));
                if self.held.contains_key(&item) {
                    return;
                }
                let kind = tool["kind"].as_str().unwrap_or_default();
                let name = tool["name"]
                    .as_str()
                    .or_else(|| tool["title"].as_str())
                    .unwrap_or("a tool");
                let title = match kind {
                    "execute" => "Allow Antigravity to run this command?".into(),
                    "edit" | "delete" | "move" => "Allow Antigravity to change this file?".into(),
                    _ => format!(
                        "Allow Antigravity to use {}?",
                        crate::trace::truncate(name, 80)
                    ),
                };
                let raw = &tool["rawInput"];
                let detail = raw["CommandLine"]
                    .as_str()
                    .or_else(|| raw["command"].as_str())
                    .or_else(|| raw["AbsolutePath"].as_str())
                    .or_else(|| raw["FilePath"].as_str())
                    .or_else(|| raw["Path"].as_str())
                    .or_else(|| raw["path"].as_str())
                    .map(str::to_owned)
                    .unwrap_or_else(|| {
                        if raw.is_null() {
                            tool["title"].as_str().unwrap_or_default().to_owned()
                        } else {
                            serde_json::to_string_pretty(raw).unwrap_or_default()
                        }
                    });
                let reason = tool["title"]
                    .as_str()
                    .filter(|t| {
                        !t.is_empty()
                            && raw["CommandLine"].is_null()
                            && raw["AbsolutePath"].is_null()
                            && detail != *t
                    })
                    .unwrap_or_default();
                e.trace(&self.run, question_card(&item, &title, &detail, reason));
                self.held.insert(
                    item,
                    Held::Permission {
                        rpc: id.clone(),
                        allow_once,
                        allow_always,
                        reject,
                    },
                );
            }
        }
    }
    fn tool_start(&mut self, id: &str, update: &Value, e: &mut Effects) {
        if id.is_empty() {
            return;
        }
        let label = tool_label(update);
        let name = tool_name(update);
        let detail = tool_detail(update);
        let mut trace = json!({
            "kind": "tool-start",
            "itemId": id,
            "toolName": name,
            "label": label,
        });
        if !detail.is_empty() {
            trace["detail"] = json!(detail);
        }
        e.trace(&self.run, trace);
        if !self.tools.contains(id) {
            e.progress(&self.run, format!("Using {label}…"));
        }
        self.tools.insert(id.to_owned());
        self.tool_details.insert(id.to_owned(), detail);
    }
    fn tool_update(&mut self, update: &Value, e: &mut Effects) {
        let id = text(update, "toolCallId");
        if id.is_empty() {
            return;
        }
        let status = update["status"].as_str().unwrap_or_default();
        if !self.tools.contains(&id) {
            self.tool_start(&id, update, e);
        } else if status != "completed" && status != "failed" {
            let detail = tool_detail(update);
            if !detail.is_empty()
                && self
                    .tool_details
                    .get(&id)
                    .is_none_or(|last| last != &detail)
            {
                e.trace(
                    &self.run,
                    json!({"kind": "tool-start", "itemId": id, "detail": detail}),
                );
                self.tool_details.insert(id.clone(), detail);
            }
        }
        if status == "completed" || status == "failed" {
            let failed = status == "failed";
            let output = tool_output(update);
            let mut trace = json!({
                "kind": "tool-end",
                "itemId": id,
                "isError": failed,
            });
            if !output.is_empty() {
                trace["output"] = json!(crate::trace::excerpt(&Value::String(output)));
            }
            e.trace(&self.run, trace);
            self.tool_details.remove(&id);
        }
    }
    fn session_update(&mut self, update: &Value, e: &mut Effects) {
        match update["sessionUpdate"].as_str().unwrap_or_default() {
            "agent_message_chunk" => {
                let chunk = content_text(&update["content"]);
                if chunk.is_empty() {
                    return;
                }
                self.answer_text.push_str(&chunk);
                self.answer_emitted = true;
                e.trace(
                    &self.run,
                    json!({"kind": "answer", "text": crate::trace::fragment(&json!(chunk))}),
                );
            }
            "agent_thought_chunk" => {
                let chunk = content_text(&update["content"]);
                if !chunk.is_empty() {
                    e.trace(
                        &self.run,
                        json!({"kind": "thought", "text": crate::trace::fragment(&json!(chunk))}),
                    );
                }
            }
            "tool_call" | "tool_call_update" => self.tool_update(update, e),
            _ => {}
        }
    }
    fn failure(&self, message: &Value) -> RunResult {
        let detail = message["error"]["message"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or("Antigravity refused the request.");
        RunResult::failure(
            format!("Antigravity: {}", crate::trace::truncate(detail, 400)),
            false,
        )
    }
    pub fn receive(&mut self, v: Value) -> Effects {
        let mut e = Effects::default();
        if self.done {
            return e;
        }
        // Server-initiated requests (permission, fs, terminal, elicitation).
        if v.get("method").is_some() {
            if let Some(id) = v.get("id") {
                match v["method"].as_str().unwrap_or_default() {
                    "session/request_permission" => self.permission(id, &v["params"], &mut e),
                    "elicitation/create" => self.elicitation(id, &v["params"], &mut e),
                    _ => e.outgoing.push(json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "error": {"code": -32601, "message": "Unsupported by Powermove."}
                    })),
                }
            } else if v["method"] == "session/update" {
                self.session_update(&v["params"]["update"], &mut e);
            }
            return e;
        }
        let Some(id) = v.get("id").and_then(Value::as_u64) else {
            return e;
        };
        if let Some(_error) = v.get("error").filter(|e| !e.is_null()) {
            let result = self.failure(&v);
            e.append(self.finish(result));
            return e;
        }
        let result = &v["result"];
        if self.initialize_id == Some(id) {
            self.initialize_id = None;
            e.append(self.new_session());
            return e;
        }
        if self.pending_session_new == Some(id) {
            self.pending_session_new = None;
            let Some(session) = result["sessionId"]
                .as_str()
                .filter(|s| crate::valid_id(s, 200))
                .map(str::to_owned)
            else {
                let mut failure =
                    json!({"error": {"message": "Antigravity did not return a session id."}});
                if !result.is_object() {
                    failure =
                        json!({"error": {"message": "Antigravity returned an invalid session."}});
                }
                let run_result = self.failure(&failure);
                e.append(self.finish(run_result));
                return e;
            };
            self.session = Some(session.clone());
            e.events.push(Event::Session {
                run: self.run.clone(),
                id: session,
            });
            e.append(self.configure());
            return e;
        }
        if self.config_ids.remove(&id) {
            if self.config_ids.is_empty() {
                e.append(self.send_prompt());
            }
            return e;
        }
        if self.prompt_id == Some(id) {
            self.prompt_id = None;
            let stop = result["stopReason"].as_str().unwrap_or("end_turn");
            crate::stats::turns(&self.run, 1);
            if let Some(usage) = result.get("usage").filter(|u| u.is_object()) {
                let input = usage["inputTokens"]
                    .as_u64()
                    .or_else(|| usage["input_tokens"].as_u64());
                let output = usage["outputTokens"]
                    .as_u64()
                    .or_else(|| usage["output_tokens"].as_u64());
                crate::stats::tokens(&self.run, input, output);
            }
            let outcome = match stop {
                "cancelled" => RunResult::failure("The Antigravity run was cancelled.", true),
                "refusal" if self.answer_text.trim().is_empty() => {
                    RunResult::failure("Antigravity refused this request.", false)
                }
                _ => RunResult::success(self.answer_text.clone(), self.authority.access),
            };
            e.append(self.finish(outcome));
            return e;
        }
        e
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Access, ApprovalMode};

    fn client(access: Access) -> Client {
        let options = Options {
            run: "run".into(),
            cwd: "/workspace".into(),
            prompt: "Do the work".into(),
            model: Some("gemini-4-neon".into()),
            effort: Some("high".into()),
            mode: Some("accept-edits".into()),
            images: vec![],
            mcp_servers: vec![json!({
                "name": "powermove",
                "command": "/bin/app",
                "args": ["--powermove-mcp"],
                "env": []
            })],
        };
        let authority = Authority::new(access, ApprovalMode::Auto, false).unwrap();
        Client::new(options, authority).unwrap()
    }

    fn ready(client: &mut Client) -> Effects {
        let start = client.start();
        assert_eq!(start[0]["method"], "initialize");
        assert_eq!(
            start[0]["params"]["clientCapabilities"]["elicitation"]["form"],
            true
        );
        let initialized =
            client.receive(json!({"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}));
        assert_eq!(initialized.outgoing[0]["method"], "session/new");
        assert_eq!(initialized.outgoing[0]["params"]["cwd"], "/workspace");
        assert_eq!(
            initialized.outgoing[0]["params"]["mcpServers"][0]["name"],
            "powermove"
        );
        let created = client.receive(json!({
            "jsonrpc":"2.0","id":2,
            "result":{"sessionId":"ses_1","configOptions":[]}
        }));
        assert!(
            created
                .events
                .iter()
                .any(|event| matches!(event, Event::Session { id, .. } if id == "ses_1"))
        );
        assert_eq!(created.outgoing[0]["params"]["configId"], "model");
        assert_eq!(created.outgoing[1]["params"]["configId"], "thought_level");
        assert_eq!(created.outgoing[2]["params"]["configId"], "mode");
        client.receive(json!({"jsonrpc":"2.0","id":3,"result":{"configOptions":[]}}));
        client.receive(json!({"jsonrpc":"2.0","id":4,"result":{"configOptions":[]}}));
        let configured =
            client.receive(json!({"jsonrpc":"2.0","id":5,"result":{"configOptions":[]}}));
        assert_eq!(configured.outgoing[0]["method"], "session/prompt");
        assert_eq!(configured.outgoing[0]["params"]["sessionId"], "ses_1");
        configured
    }

    #[test]
    fn initializes_creates_session_and_streams_the_reply() {
        let mut client = client(Access::Editor);
        let prompt = ready(&mut client);
        assert_eq!(
            prompt.outgoing[0]["params"]["prompt"][0]["text"],
            "Do the work"
        );
        let thought = client.receive(json!({
            "jsonrpc":"2.0","method":"session/update",
            "params":{"sessionId":"ses_1","update":{
                "sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"Thinking"}
            }}
        }));
        assert!(matches!(
            thought.events.as_slice(),
            [Event::Trace { value, .. }] if value == &json!({"kind":"thought","text":"Thinking"})
        ));
        let created_tool = client.receive(json!({
            "jsonrpc":"2.0","method":"session/update",
            "params":{"sessionId":"ses_1","update":{
                "sessionUpdate":"tool_call","toolCallId":"call_1",
                "name":"call_mcp_tool","kind":"execute","title":"MCP Tool select_layers",
                "status":"in_progress",
                "rawInput":{"ServerName":"powermove","ToolName":"select_layers","Arguments":{}}
            }}
        }));
        assert!(created_tool.events.iter().any(|event| matches!(
            event,
            Event::Trace { value, .. }
                if value["kind"] == "tool-start"
                    && value["toolName"] == "mcp__powermove__select_layers"
                    && value["label"] == "Select layers"
        )));
        let ended = client.receive(json!({
            "jsonrpc":"2.0","method":"session/update",
            "params":{"sessionId":"ses_1","update":{
                "sessionUpdate":"tool_call_update","toolCallId":"call_1",
                "status":"completed",
                "content":[{"type":"content","content":{"type":"text","text":"Selected"}}]
            }}
        }));
        assert!(ended.events.iter().any(|event| matches!(
            event,
            Event::Trace { value, .. }
                if value == &json!({"kind":"tool-end","itemId":"call_1","isError":false,"output":"Selected"})
        )));
        let answer = client.receive(json!({
            "jsonrpc":"2.0","method":"session/update",
            "params":{"sessionId":"ses_1","update":{
                "sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"OK"}
            }}
        }));
        assert!(matches!(
            answer.events.as_slice(),
            [Event::Trace { value, .. }] if value == &json!({"kind":"answer","text":"OK"})
        ));
        let done = client.receive(json!({"jsonrpc":"2.0","id":6,"result":{"stopReason":"end_turn","usage":{"inputTokens":10,"outputTokens":2}}}));
        assert!(done.close_stdin);
        assert!(done.events.iter().any(|event| matches!(
            event,
            Event::Trace { value, .. } if value == &json!({"kind":"answer-end"})
        )));
        assert!(matches!(
            done.events.last(),
            Some(Event::Completed { result: RunResult::Success { text, access: Access::Editor, .. }, .. }) if text == "OK"
        ));
    }

    #[test]
    fn editor_allows_powermove_mcp_and_refuses_provider_tools() {
        let mut client = client(Access::Editor);
        let _ = ready(&mut client);
        let denied = client.receive(json!({
            "jsonrpc":"2.0","id":"1","method":"session/request_permission",
            "params":{
                "sessionId":"ses_1",
                "toolCall":{"toolCallId":"call_1","name":"run_command","kind":"execute",
                    "rawInput":{"CommandLine":"echo hello"},"title":"echo hello"},
                "options":[
                    {"optionId":"allow","kind":"allow_once","name":"Allow"},
                    {"optionId":"deny","kind":"reject_once","name":"Deny"}
                ]
            }
        }));
        assert_eq!(denied.outgoing[0]["id"], "1");
        assert_eq!(denied.outgoing[0]["result"]["outcome"]["optionId"], "deny");
        let allowed = client.receive(json!({
            "jsonrpc":"2.0","id":"2","method":"session/request_permission",
            "params":{
                "sessionId":"ses_1",
                "toolCall":{"toolCallId":"call_2","name":"call_mcp_tool","kind":"execute",
                    "rawInput":{"ServerName":"powermove","ToolName":"get_project_state","Arguments":{}},
                    "title":"MCP Tool get_project_state"},
                "options":[
                    {"optionId":"allow","kind":"allow_once","name":"Allow"},
                    {"optionId":"deny","kind":"reject_once","name":"Deny"}
                ]
            }
        }));
        assert_eq!(
            allowed.outgoing[0]["result"]["outcome"]["optionId"],
            "allow"
        );
    }

    #[test]
    fn project_holds_an_approval_card_and_denies_external_paths() {
        let mut client = client(Access::Project);
        let _ = ready(&mut client);
        let held = client.receive(json!({
            "jsonrpc":"2.0","id":"7","method":"session/request_permission",
            "params":{
                "sessionId":"ses_1",
                "toolCall":{"toolCallId":"call_1","name":"run_command","kind":"execute",
                    "rawInput":{"CommandLine":"echo hello"},"title":"echo hello"},
                "options":[
                    {"optionId":"allow","kind":"allow_once","name":"Allow"},
                    {"optionId":"deny","kind":"reject_once","name":"Deny"}
                ]
            }
        }));
        assert!(held.events.iter().any(|event| matches!(
            event,
            Event::Trace { value, .. } if value["kind"] == "question" && value["itemId"] == "approval-7"
        )));
        let answered = client
            .answer(
                "approval-7",
                &BTreeMap::from([("decision".to_string(), vec!["Allow once".to_string()])]),
            )
            .unwrap();
        assert_eq!(answered.outgoing[0]["id"], "7");
        assert_eq!(
            answered.outgoing[0]["result"]["outcome"]["optionId"],
            "allow"
        );
        let outside = client.receive(json!({
            "jsonrpc":"2.0","id":"8","method":"session/request_permission",
            "params":{
                "sessionId":"ses_1",
                "toolCall":{"toolCallId":"call_2","name":"write_file","kind":"edit",
                    "rawInput":{"AbsolutePath":"/etc/hosts"},"title":"Write hosts"},
                "options":[
                    {"optionId":"allow","kind":"allow_once","name":"Allow"},
                    {"optionId":"deny","kind":"reject_once","name":"Deny"}
                ]
            }
        }));
        assert_eq!(outside.outgoing[0]["id"], "8");
        assert_eq!(outside.outgoing[0]["result"]["outcome"]["optionId"], "deny");
    }

    #[test]
    fn cancel_notifies_the_session_and_closes_held_approvals() {
        let mut client = client(Access::Project);
        let _ = ready(&mut client);
        let _ = client.receive(json!({
            "jsonrpc":"2.0","id":"8","method":"session/request_permission",
            "params":{
                "sessionId":"ses_1",
                "toolCall":{"toolCallId":"call_1","name":"run_command","kind":"execute","rawInput":{"CommandLine":"rm -rf /"}},
                "options":[{"optionId":"allow","kind":"allow_once","name":"Allow"}]
            }
        }));
        let cancelled = client.cancel("run").unwrap();
        assert!(
            cancelled
                .outgoing
                .iter()
                .any(|message| message["method"] == "session/cancel")
        );
        assert!(cancelled.outgoing.iter().any(|message| {
            message["id"] == "8" && message["result"]["outcome"]["outcome"] == "cancelled"
        }));
        assert!(cancelled.close_stdin);
        assert!(matches!(
            cancelled.events.last(),
            Some(Event::Completed {
                result: RunResult::Failure {
                    cancelled: true,
                    ..
                },
                ..
            })
        ));
    }

    #[test]
    fn a_failed_prompt_reports_the_server_error() {
        let mut client = client(Access::Editor);
        let _ = ready(&mut client);
        let failed = client.receive(json!({
            "jsonrpc":"2.0","id":6,
            "error":{"code":-32000,"message":"model unavailable"}
        }));
        assert!(matches!(
            failed.events.last(),
            Some(Event::Completed { result: RunResult::Failure { error, cancelled: false, .. }, .. })
                if error.contains("model unavailable")
        ));
    }
    #[test]
    fn elicitation_question_card_accepts_choices_and_free_text() {
        let mut client = client(Access::Editor);
        let _ = ready(&mut client);
        let held = client.receive(json!({
            "jsonrpc":"2.0","id":"9","method":"elicitation/create",
            "params":{
                "sessionId":"ses_1",
                "toolCallId":"call_1",
                "mode":"form",
                "message":"The agent has 2 questions.",
                "requestedSchema":{
                    "type":"object",
                    "properties":{
                        "q1":{"type":"string","title":"Which drink?","oneOf":[
                            {"const":"1","title":"Coffee"},
                            {"const":"2","title":"Tea"}
                        ]},
                        "q1_other":{"type":"string","title":"Other","description":"Optional free-form answer to: Which drink?"},
                        "q2":{"type":"array","title":"Which toppings?","items":{"anyOf":[
                            {"const":"1","title":"Boba"},
                            {"const":"2","title":"Whipped cream"}
                        ]}},
                        "q2_other":{"type":"string","title":"Other"}
                    }
                }
            }
        }));
        assert!(held.events.iter().any(|event| matches!(
            event,
            Event::Trace { value, .. }
                if value["kind"] == "question"
                    && value["itemId"] == "elicitation-9"
                    && value["questions"][0]["id"] == "q1"
                    && value["questions"][1]["multiSelect"] == true
                    && value["questions"][1]["options"][1]["label"] == "Whipped cream"
        )));
        let answered = client
            .answer(
                "elicitation-9",
                &BTreeMap::from([
                    ("q1".to_string(), vec!["Coffee".to_string()]),
                    (
                        "q2".to_string(),
                        vec!["Whipped cream".to_string(), "Sprinkles".to_string()],
                    ),
                ]),
            )
            .unwrap();
        assert_eq!(answered.outgoing[0]["id"], "9");
        assert_eq!(answered.outgoing[0]["result"]["action"], "accept");
        assert_eq!(answered.outgoing[0]["result"]["content"]["q1"], "1");
        assert_eq!(
            answered.outgoing[0]["result"]["content"]["q2"],
            json!(["2"])
        );
        assert_eq!(
            answered.outgoing[0]["result"]["content"]["q2_other"],
            "Sprinkles"
        );
    }

    #[test]
    fn elicitation_free_text_declines_on_skip_and_cancels_with_run() {
        let schema = json!({
            "type":"object",
            "properties":{
                "q1":{"type":"string","title":"Favorite drink?","oneOf":[
                    {"const":"1","title":"Coffee"},
                    {"const":"2","title":"Tea"}
                ]},
                "q1_other":{"type":"string","title":"Other"}
            }
        });
        let mut client = client(Access::Project);
        let _ = ready(&mut client);
        let _ = client.receive(json!({
            "jsonrpc":"2.0","id":"10","method":"elicitation/create",
            "params":{"sessionId":"ses_1","requestedSchema":schema}
        }));
        let answered = client
            .answer(
                "elicitation-10",
                &BTreeMap::from([("q1".to_string(), vec!["Mango juice".to_string()])]),
            )
            .unwrap();
        assert_eq!(answered.outgoing[0]["result"]["action"], "accept");
        assert_eq!(
            answered.outgoing[0]["result"]["content"]["q1_other"],
            "Mango juice"
        );
        assert!(
            answered.outgoing[0]["result"]["content"]
                .get("q1")
                .is_none()
        );
        let _ = client.receive(json!({
            "jsonrpc":"2.0","id":"11","method":"elicitation/create",
            "params":{"sessionId":"ses_1","requestedSchema":schema}
        }));
        let skipped = client.answer("elicitation-11", &BTreeMap::new()).unwrap();
        assert_eq!(skipped.outgoing[0]["result"]["action"], "decline");
        let _ = client.receive(json!({
            "jsonrpc":"2.0","id":"12","method":"elicitation/create",
            "params":{"sessionId":"ses_1","requestedSchema":schema}
        }));
        let cancelled = client.cancel("run").unwrap();
        assert!(
            cancelled.outgoing.iter().any(|message| {
                message["id"] == "12" && message["result"]["action"] == "cancel"
            })
        );
    }
}
