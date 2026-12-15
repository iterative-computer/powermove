//! OpenCode's Agent Client Protocol (ACP) client over JSON-RPC 2.0 stdio.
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

/// The launch parameters an OpenCode run needs before its ACP session starts.
pub struct Options {
    pub run: String,
    pub cwd: String,
    pub prompt: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub images: Vec<String>,
    /// ACP `session/new` MCP servers (the Powermove tool server and any user servers).
    pub mcp_servers: Vec<Value>,
}

/// A held `session/request_permission` request waiting for the person's answer.
struct Held {
    rpc: Value,
    allow_once: Option<String>,
    allow_always: Option<String>,
    reject: Option<String>,
}

pub struct Client {
    run: String,
    authority: Authority,
    cwd: String,
    prompt: String,
    model: Option<String>,
    effort: Option<String>,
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
fn valid_model_id(id: &str) -> bool {
    id.len() <= 128
        && id.starts_with(|c: char| c.is_ascii_alphanumeric())
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._:/[]-#@".contains(c))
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
fn tool_label(update: &Value) -> String {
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
fn tool_name(update: &Value) -> String {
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
fn tool_detail(update: &Value) -> String {
    let name = update["name"].as_str().unwrap_or_default();
    let raw = &update["rawInput"];
    let from_input = if raw.is_object() {
        crate::trace::detail(name, raw)
    } else {
        String::new()
    };
    if !from_input.is_empty() {
        return from_input;
    }
    let title = update["title"].as_str().unwrap_or_default().trim();
    if title.is_empty() {
        String::new()
    } else {
        crate::trace::truncate(
            &title
                .replace("\r\n", "\n")
                .replace('\r', "\n")
                .replace('\n', " ⏎ "),
            200,
        )
    }
}

impl Client {
    pub fn new(options: Options, authority: Authority) -> Result<Self, String> {
        if let Some(model) = options.model.as_deref().filter(|m| !m.is_empty())
            && !valid_model_id(model)
        {
            return Err("Invalid OpenCode model id.".into());
        }
        if let Some(effort) = options.effort.as_deref().filter(|e| !e.is_empty())
            && effort != "default"
            && !crate::valid_id(effort, 40)
        {
            return Err("Invalid OpenCode effort.".into());
        }
        Ok(Self {
            run: options.run,
            authority,
            cwd: options.cwd,
            prompt: options.prompt,
            model: options.model.filter(|m| !m.is_empty()),
            effort: options.effort.filter(|e| !e.is_empty() && e != "default"),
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
                    "terminal": false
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
                json!({"sessionId": session, "configId": "effort", "value": effort}),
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
            e.outgoing.push(json!({
                "jsonrpc": "2.0",
                "id": held.rpc,
                "result": {"outcome": {"outcome": "cancelled"}}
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
        e.append(self.finish(RunResult::failure("The OpenCode run was cancelled.", true)));
        Some(e)
    }
    pub fn stopped(&mut self, reason: &str) -> Effects {
        let mut e = Effects::default();
        if !self.done {
            let result = if reason == crate::RUNTIME_STOPPED {
                RunResult::failure("OpenCode stopped without a result.", false)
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
                "The OpenCode run took too long to respond.",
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
        let (allowed, _) = self.approvals.decide(
            &self.run,
            answers.get("decision").map(Vec::as_slice).unwrap_or(&[]),
        );
        // "Allow for this run" stays in Powermove's in-memory Approvals:
        // OpenCode's allow_always would save a durable project rule.
        let option = if allowed {
            held.allow_once.or(held.allow_always)
        } else {
            held.reject
        };
        let result = match option {
            Some(option_id) => json!({"outcome": {"outcome": "selected", "optionId": option_id}}),
            None => json!({"outcome": {"outcome": "cancelled"}}),
        };
        Some(Effects {
            outgoing: vec![json!({"jsonrpc": "2.0", "id": held.rpc, "result": result})],
            ..Effects::default()
        })
    }
    fn permission(&mut self, id: &Value, params: &Value, e: &mut Effects) {
        let rpc_id = id.clone();
        if self.done {
            e.outgoing.push(json!({
                "jsonrpc": "2.0",
                "id": rpc_id,
                "result": {"outcome": {"outcome": "cancelled"}}
            }));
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
        if self.approvals.allowed(&self.run)
            && let Some(option_id) = allow_once.clone().or_else(|| allow_always.clone())
        {
            e.outgoing.push(json!({
                "jsonrpc": "2.0",
                "id": rpc_id,
                "result": {"outcome": {"outcome": "selected", "optionId": option_id}}
            }));
            return;
        }
        let item = id_string(id).map_or_else(|| "approval".into(), |s| format!("approval-{s}"));
        if self.held.contains_key(&item) {
            return;
        }
        let tool = &params["toolCall"];
        let name = tool["name"]
            .as_str()
            .or_else(|| tool["title"].as_str())
            .unwrap_or("a tool");
        let kind = tool["kind"].as_str().unwrap_or_default();
        let title = match kind {
            "execute" => "Allow OpenCode to run this command?".into(),
            "edit" | "delete" | "move" => "Allow OpenCode to change this file?".into(),
            _ => format!(
                "Allow OpenCode to use {}?",
                crate::trace::truncate(name, 80)
            ),
        };
        let raw = &tool["rawInput"];
        let detail = raw["command"]
            .as_str()
            .map(str::to_owned)
            .or_else(|| {
                raw["filePath"]
                    .as_str()
                    .or_else(|| raw["path"].as_str())
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| {
                if raw.is_null() {
                    tool["title"].as_str().unwrap_or_default().to_owned()
                } else {
                    serde_json::to_string_pretty(raw).unwrap_or_default()
                }
            });
        let reason = tool["title"]
            .as_str()
            .filter(|t| !t.is_empty() && raw["command"].is_null() && detail != *t)
            .unwrap_or_default();
        e.trace(&self.run, question_card(&item, &title, &detail, reason));
        self.held.insert(
            item,
            Held {
                rpc: rpc_id,
                allow_once,
                allow_always,
                reject,
            },
        );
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
            if !detail.is_empty() {
                e.trace(
                    &self.run,
                    json!({"kind": "tool-start", "itemId": id, "detail": detail}),
                );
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
            "session_info_update" => {
                if let Some(retry) = update
                    .get("_meta")
                    .and_then(|m| m.get("opencode/retry"))
                    .filter(|r| !r.is_null())
                {
                    let attempt = retry["attempt"].as_u64().unwrap_or(0);
                    let message = retry["error"]["message"]
                        .as_str()
                        .or_else(|| retry["error"].as_str())
                        .unwrap_or_default();
                    let progress = if attempt > 0 {
                        format!("Retrying the request ({attempt})…")
                    } else if message.is_empty() {
                        "Retrying the request…".into()
                    } else {
                        format!(
                            "Retrying the request: {}",
                            crate::trace::truncate(message, 120)
                        )
                    };
                    e.progress(&self.run, progress);
                }
            }
            _ => {}
        }
    }
    fn failure(&self, message: &Value) -> RunResult {
        let detail = message["error"]["message"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or("OpenCode refused the request.");
        RunResult::failure(
            format!("OpenCode: {}", crate::trace::truncate(detail, 400)),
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
                    json!({"error": {"message": "OpenCode did not return a session id."}});
                if !result.is_object() {
                    failure =
                        json!({"error": {"message": "OpenCode returned an invalid session."}});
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
                "cancelled" => RunResult::failure("The OpenCode run was cancelled.", true),
                "refusal" if self.answer_text.trim().is_empty() => {
                    RunResult::failure("OpenCode refused this request.", false)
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
            model: Some("opencode/test-model".into()),
            effort: None,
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
        let configured =
            client.receive(json!({"jsonrpc":"2.0","id":3,"result":{"configOptions":[]}}));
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
                "sessionUpdate":"tool_call","toolCallId":"call_1","name":"powermove_select_layers",
                "title":"Select layers","kind":"other","status":"pending","rawInput":{}
            }}
        }));
        assert!(created_tool.events.iter().any(|event| matches!(
            event,
            Event::Trace { value, .. }
                if value["kind"] == "tool-start"
                    && value["toolName"] == "mcp__powermove__select_layers"
                    && value["label"] == "Select layers"
        )));
        let started = client.receive(json!({
            "jsonrpc":"2.0","method":"session/update",
            "params":{"sessionId":"ses_1","update":{
                "sessionUpdate":"tool_call_update","toolCallId":"call_1","status":"in_progress",
                "title":"Select layers","kind":"other","rawInput":{"text":"a"}
            }}
        }));
        assert!(started.events.iter().any(|event| matches!(
            event,
            Event::Trace { value, .. }
                if value["kind"] == "tool-start" && value["itemId"] == "call_1"
                    && value["detail"] == "a"
        )));
        let ended = client.receive(json!({
            "jsonrpc":"2.0","method":"session/update",
            "params":{"sessionId":"ses_1","update":{
                "sessionUpdate":"tool_call_update","toolCallId":"call_1","status":"completed",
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
        let done = client.receive(json!({"jsonrpc":"2.0","id":4,"result":{"stopReason":"end_turn","usage":{"inputTokens":10,"outputTokens":2}}}));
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
    fn permission_request_holds_a_card_and_selected_option_is_answered() {
        let mut client = client(Access::Project);
        let _ = ready(&mut client);
        let held = client.receive(json!({
            "jsonrpc":"2.0","id":7,"method":"session/request_permission",
            "params":{
                "sessionId":"ses_1",
                "toolCall":{"toolCallId":"call_1","name":"shell","kind":"execute","rawInput":{"command":"echo hello"},"title":"Run command"},
                "options":[
                    {"optionId":"once","kind":"allow_once","name":"Allow once"},
                    {"optionId":"always","kind":"allow_always","name":"Always allow"},
                    {"optionId":"reject","kind":"reject_once","name":"Reject"}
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
        assert_eq!(answered.outgoing[0]["id"], 7);
        assert_eq!(
            answered.outgoing[0]["result"]["outcome"]["outcome"],
            "selected"
        );
        assert_eq!(
            answered.outgoing[0]["result"]["outcome"]["optionId"],
            "once"
        );
    }

    #[test]
    fn cancel_notifies_the_session_and_closes_held_approvals() {
        let mut client = client(Access::Project);
        let _ = ready(&mut client);
        let _ = client.receive(json!({
            "jsonrpc":"2.0","id":8,"method":"session/request_permission",
            "params":{
                "sessionId":"ses_1",
                "toolCall":{"toolCallId":"call_1","name":"shell","kind":"execute","rawInput":{"command":"rm -rf /"}},
                "options":[{"optionId":"once","kind":"allow_once","name":"Allow once"}]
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
            message["id"] == 8 && message["result"]["outcome"]["outcome"] == "cancelled"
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
            "jsonrpc":"2.0","id":4,
            "error":{"code":-32000,"message":"model unavailable"}
        }));
        assert!(matches!(
            failed.events.last(),
            Some(Event::Completed { result: RunResult::Failure { error, cancelled: false, .. }, .. })
                if error.contains("model unavailable")
        ));
    }
}
