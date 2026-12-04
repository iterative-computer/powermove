//! Ordered, id-addressable, immutable row publications. Windowing is by logical
//! row, never by pixels. Hosts measure/layout only the requested window.
use crate::{Error, Result};
use serde_json::{Value, json};
use std::{collections::HashMap, ops::Range, sync::Arc};

#[derive(Clone, Debug)]
pub struct Row {
    pub id: String,
    pub value: Arc<Value>,
    pub revision: u64,
}
#[derive(Clone, Debug, Default)]
pub struct Rows {
    order: Vec<Row>,
    index: HashMap<String, usize>,
}
impl Rows {
    pub fn len(&self) -> usize {
        self.order.len()
    }
    pub fn is_empty(&self) -> bool {
        self.order.is_empty()
    }
    pub fn get(&self, id: &str) -> Option<&Row> {
        self.index.get(id).map(|i| &self.order[*i])
    }
    pub fn last(&self) -> Option<&Row> {
        self.order.last()
    }
    pub fn at(&self, index: usize) -> Option<&Row> {
        self.order.get(index)
    }
    pub fn page(&self, range: Range<usize>) -> &[Row] {
        let start = range.start.min(self.len());
        &self.order[start..range.end.max(start).min(self.len())]
    }
    pub fn values(&self) -> impl Iterator<Item = &Value> {
        self.order.iter().map(|r| r.value.as_ref())
    }
    /// A row keeps its position/id and Arc on no-op updates, including streaming.
    pub fn upsert(&mut self, id: String, value: Value) -> Result<bool> {
        if id.is_empty() || !value.is_object() {
            return Err(Error::Invalid("row"));
        }
        if let Some(index) = self.index.get(&id).copied() {
            let old = &mut self.order[index];
            if *old.value == value {
                return Ok(false);
            }
            old.value = Arc::new(value);
            old.revision += 1;
        } else {
            self.index.insert(id.clone(), self.order.len());
            self.order.push(Row {
                id,
                value: Arc::new(value),
                revision: 1,
            });
        }
        Ok(true)
    }
    pub(crate) fn position(&self, id: &str) -> Option<usize> {
        self.index.get(id).copied()
    }
    pub(crate) fn remove(&mut self, id: &str) -> Result<Row> {
        let at = self.index.remove(id).ok_or(Error::Stale)?;
        let row = self.order.remove(at);
        for (index, row) in self.order.iter().enumerate().skip(at) {
            self.index.insert(row.id.clone(), index);
        }
        Ok(row)
    }
    pub(crate) fn move_to_end(&mut self, id: &str) -> Result<()> {
        let at = *self.index.get(id).ok_or(Error::Stale)?;
        let row = self.order.remove(at);
        self.order.push(row);
        for (index, row) in self.order.iter().enumerate().skip(at) {
            self.index.insert(row.id.clone(), index);
        }
        Ok(())
    }

    pub(crate) fn replace_stored_attachments(&mut self, index: usize, stored: &Value) {
        let row = &mut self.order[index];
        if row.value["attachments"] == *stored {
            return;
        }
        // Avoid cloning the very payloads we're dropping.
        let mut record: serde_json::Map<_, _> = row
            .value
            .as_object()
            .expect("stored row")
            .iter()
            .filter(|(key, _)| *key != "attachments")
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        record.insert("attachments".into(), stored.clone());
        row.value = Arc::new(Value::Object(record));
        row.revision += 1;
    }

    pub fn update(&mut self, id: &str, f: impl FnOnce(&mut Value)) -> Result<bool> {
        let row = self.get(id).ok_or_else(|| Error::UnknownId(id.into()))?;
        let mut next = (*row.value).clone();
        f(&mut next);
        self.upsert(id.into(), next)
    }
}
#[derive(Clone, Debug, Default)]
pub struct Trace {
    pub rows: Rows,
    serial: u64,
    answer_sources: HashMap<String, String>,
    text_blocks: HashMap<String, String>,
    pub placements: Vec<String>,
}
impl Trace {
    fn next_id(&mut self, prefix: &str) -> String {
        loop {
            self.serial += 1;
            let id = format!("{prefix}-{}", self.serial);
            if self.rows.get(&id).is_none() {
                return id;
            }
        }
    }
    pub fn finish_thought(&mut self, now: u64) -> Result<()> {
        if let Some(row) = self.rows.last()
            && row.value["kind"] == "thought"
            && row.value["live"] == true
        {
            let id = row.id.clone();
            self.rows.update(&id, |v| {
                v["live"] = json!(false);
                v["endedAt"] = json!(now);
            })?;
        }
        Ok(())
    }
    pub fn finish_text(&mut self, now: u64) -> Result<()> {
        let ids: Vec<String> = self
            .rows
            .order
            .iter()
            .filter(|row| row.value["kind"] == "text" && row.value["live"] == true)
            .map(|row| row.id.clone())
            .collect();
        for id in ids {
            self.rows.update(&id, |v| {
                v["live"] = json!(false);
                v["endedAt"] = json!(now);
            })?;
        }
        Ok(())
    }
    /// Provider events emitted by pm-agents; no source code is evaluated here.
    /// UI-placement metadata filtering belongs to the provider/placement adapter.
    /// Full thought/text/output bytes are retained; the view may request excerpts.
    pub fn receive(&mut self, event: &Value, now: u64) -> Result<()> {
        let kind = event["kind"].as_str().ok_or(Error::Invalid("trace kind"))?;
        match kind {
            "thought" | "answer" => {
                let text = event["text"].as_str().ok_or(Error::Invalid("trace text"))?;
                if text.is_empty() {
                    return Ok(());
                }
                if kind == "thought" && crate::placement::is_message(text) {
                    self.finish_text(now)?;
                    return Ok(());
                }
                let field = if kind == "thought" { "label" } else { "text" };
                let row_kind = if kind == "thought" { "thought" } else { "text" };
                let block_key = if kind == "answer" {
                    answer_block_key(event)
                } else {
                    None
                };
                if kind == "answer" {
                    self.finish_thought(now)?;
                    if event["boundary"] == true {
                        self.finish_text(now)?;
                    } else if let Some(k) = &block_key
                        && let Some(last) = self.rows.last()
                        && last.value["kind"] == "text"
                        && last.value["live"] == true
                        && self.text_blocks.get(&last.id).is_some_and(|prev| prev != k)
                    {
                        self.finish_text(now)?;
                    }
                } else {
                    self.finish_text(now)?;
                }
                let id = match self.rows.last() {
                    Some(r) if r.value["kind"] == row_kind && r.value["live"] == true => {
                        r.id.clone()
                    }
                    _ => {
                        let id = self.next_id(row_kind);
                        let value = if kind == "thought" {
                            json!({"id":id,"kind":row_kind,"label":"","live":true,"startedAt":now})
                        } else {
                            json!({"id":id,"kind":row_kind,"text":"","live":true,"startedAt":now})
                        };
                        self.rows.upsert(id.clone(), value)?;
                        if let Some(k) = block_key.clone() {
                            self.text_blocks.insert(id.clone(), k);
                        }
                        id
                    }
                };
                if kind == "answer" {
                    if let Some(k) = block_key {
                        self.text_blocks.entry(id.clone()).or_insert(k);
                    }
                    let mut raw = self.answer_sources.get(&id).cloned().unwrap_or_else(|| {
                        self.rows.get(&id).expect("text row").value["text"]
                            .as_str()
                            .unwrap_or_default()
                            .into()
                    });
                    if !raw.is_empty() {
                        if crate::placement::is_message(text) {
                            raw.push('\n');
                        } else if needs_answer_boundary(&raw, text) {
                            raw.push_str("\n\n");
                        }
                    }
                    raw.push_str(text);
                    let split = crate::placement::split(&raw, true);
                    for message in split.messages {
                        if !self.placements.contains(&message) {
                            self.placements.push(message);
                        }
                    }
                    self.answer_sources.insert(id.clone(), raw);
                    self.rows.update(&id, |v| v["text"] = json!(split.text))?;
                } else {
                    self.rows.update(&id, |v| {
                        let mut s = v[field].as_str().unwrap_or_default().to_owned();
                        s.push_str(text);
                        v[field] = json!(s);
                    })?;
                }
            }
            "answer-end" | "text-end" | "turn-end" => {
                self.finish_thought(now)?;
                self.finish_text(now)?;
            }
            "tool-start" => {
                let id = event_id(event)?;
                self.finish_thought(now)?;
                self.finish_text(now)?;
                if self.rows.get(id).is_some() {
                    self.rows.update(id, |v| {
                        // A harness that learns which tool a call ran names it.
                        if let Some(name) = event.get("toolName") {
                            v["toolName"] = name.clone();
                        }
                        if let Some(label) = event.get("label") {
                            v["label"] = label.clone();
                        }
                        if let Some(detail) = event.get("detail") {
                            v["detail"] = detail.clone();
                        }
                        if let Some(output) = event.get("output") {
                            v["output"] = output.clone();
                        }
                    })?;
                } else {
                    let mut row = event.clone();
                    row["kind"] = json!("tool");
                    row["id"] = json!(id);
                    row.as_object_mut().expect("object").remove("itemId");
                    row["status"] = json!("running");
                    row["startedAt"] = json!(now);
                    self.rows.upsert(id.into(), row)?;
                }
            }
            "tool-end" => {
                let id = event_id(event)?;
                self.rows.update(id, |v| {
                    v["status"] = json!(if event["isError"] == true {
                        "error"
                    } else {
                        "done"
                    });
                    v["endedAt"] = json!(now);
                    if let Some(output) = event.get("output") {
                        v["output"] = output.clone();
                    }
                    if let Some(code) = event.get("exitCode") {
                        v["exitCode"] = code.clone();
                    }
                    if let Some(outcome) = event.get("outcome") {
                        v["outcome"] = outcome.clone();
                    } else if let Some(outcome) =
                        media_outcome(v["toolName"].as_str().unwrap_or_default(), &event["output"])
                    {
                        v["outcome"] = outcome["state"].clone();
                        if let Some(progress) = outcome.get("progress") {
                            v["outcomeProgress"] = progress.clone();
                        }
                        v["status"] = json!("done");
                    }
                })?;
            }
            "question" => {
                let id = event_id(event)?;
                if self.rows.get(id).is_some() {
                    return Ok(());
                }
                if event["questions"].as_array().is_none_or(|q| q.is_empty()) {
                    return Err(Error::Invalid("questions"));
                }
                self.finish_thought(now)?;
                self.finish_text(now)?;
                let mut row = event.clone();
                row["id"] = json!(id);
                row["status"] = json!("open");
                let reply = event["transport"] == "reply";
                row["transport"] = json!(if reply { "reply" } else { "message" });
                row["blocking"] = json!(reply && event["blocking"] == true);
                row.as_object_mut().expect("object").remove("itemId");
                self.rows.upsert(id.into(), row)?;
            }
            "question-closed" => {
                let id = event_id(event)?;
                if self
                    .rows
                    .get(id)
                    .is_some_and(|r| r.value["status"] == "open")
                {
                    self.rows.update(id, |v| v["status"] = json!("closed"))?;
                }
            }
            "task" => {
                let task = &event["task"];
                let id = task["taskId"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .ok_or(Error::Invalid("task id"))?;
                self.finish_thought(now)?;
                self.finish_text(now)?;
                let status = match task["status"].as_str().unwrap_or_default() {
                    "queued" | "running" | "waiting" => "running",
                    "failed" | "interrupted" => "error",
                    _ => "done",
                };
                let summary = match task["status"].as_str() {
                    Some("queued" | "running" | "waiting") => task["progress"].as_str(),
                    Some("cancelled") => None,
                    _ => task["summary"].as_str(),
                }
                .unwrap_or_default();
                let output = serde_json::from_str::<Value>(summary)
                    .ok()
                    .filter(|v| v["summary"].is_string())
                    .map(|v| {
                        std::iter::once(v["summary"].as_str().unwrap().to_owned())
                            .chain(
                                v["notes"]
                                    .as_array()
                                    .into_iter()
                                    .flatten()
                                    .filter_map(Value::as_str)
                                    .map(str::to_owned),
                            )
                            .collect::<Vec<_>>()
                            .join("\n\n")
                    })
                    .unwrap_or_else(|| summary.into());
                self.rows.upsert(id.into(), json!({"kind":"tool","id":id,"toolName":"delegate_task","label":task["title"],"status":status,"task":task,"output":output,"startedAt":task["startedAt"],"endedAt":task["endedAt"]}))?;
            }
            _ => return Err(Error::Invalid("unsupported trace event")),
        }
        Ok(())
    }
    pub fn close_held_questions(&mut self) -> Result<()> {
        let ids: Vec<_> = self
            .rows
            .order
            .iter()
            .filter(|r| {
                r.value["kind"] == "question"
                    && r.value["transport"] == "reply"
                    && r.value["status"] == "open"
            })
            .map(|r| r.id.clone())
            .collect();
        for id in ids {
            self.rows.update(&id, |v| v["status"] = json!("closed"))?;
        }
        Ok(())
    }
    pub(crate) fn settled_answers(&self) -> impl Iterator<Item = String> + '_ {
        self.rows.order.iter().filter(|r| r.value["kind"] == "text").map(|row| {
            self.answer_sources.get(&row.id).map_or_else(
                || pm_agents::launch::reply_text(row.value["text"].as_str().unwrap_or_default()),
                |raw| settled_answer(raw),
            )
        })
    }

    pub fn seal(&mut self, now: u64) -> Result<()> {
        self.finish_thought(now)?;
        self.finish_text(now)?;
        for (id, raw) in &self.answer_sources {
            self.rows.update(id, |v| v["text"] = json!(settled_answer(raw)))?;
        }
        let ids: Vec<_> = self
            .rows
            .order
            .iter()
            .filter(|r| r.value["status"] == "running")
            .map(|r| r.id.clone())
            .collect();
        for id in ids {
            self.rows.update(&id, |v| {
                v["status"] = json!(if v["kind"] == "question" {
                    "closed"
                } else {
                    "continued"
                })
            })?;
        }
        Ok(())
    }
}
fn settled_answer(raw: &str) -> String {
    crate::placement::split(&pm_agents::launch::reply_text(raw), false).text
}

fn answer_block_key(event: &Value) -> Option<String> {
    let mut parts = Vec::new();
    for field in ["turnId", "messageId", "itemId", "blockId"] {
        if let Some(val) = event.get(field).filter(|v| !v.is_null()) {
            let s = match val {
                Value::String(s) if !s.is_empty() => s.clone(),
                Value::Number(n) => n.to_string(),
                _ => continue,
            };
            parts.push(format!("{field}={s}"));
        }
    }
    (!parts.is_empty()).then(|| parts.join("|"))
}

fn is_single_prose_opener(raw: &str, punct_len: usize) -> bool {
    let word = &raw[..raw.len() - punct_len];
    let mut chars = word.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_uppercase() && chars.all(|c| c.is_ascii_alphabetic())
}

fn starts_with_markdown_block(s: &str) -> bool {
    if s.starts_with("```")
        || s.starts_with("---")
        || s.starts_with("***")
        || s.starts_with("**")
        || s.starts_with("- ")
        || s.starts_with("* ")
        || s.starts_with("+ ")
        || s.starts_with("> ")
        || s == ">"
    {
        return true;
    }
    if let Some(rest) = s.strip_prefix('#') {
        let hashes = rest.trim_start_matches('#');
        if hashes.starts_with(' ') || (hashes.is_empty() && s.len() >= 2) {
            return true;
        }
    }
    let digits = s.bytes().take_while(|b| b.is_ascii_digit()).count();
    digits > 0 && s[digits..].starts_with(". ")
}

fn starts_sentence_or_block(s: &str, after_colon: bool) -> bool {
    if starts_with_markdown_block(s) {
        return true;
    }
    if after_colon && (s.starts_with('{') || s.starts_with('[')) {
        return true;
    }
    let trimmed = s.trim_start_matches(['"', '\'', '(', '[', '*', '_']);
    trimmed
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_uppercase())
}

fn needs_answer_boundary(raw: &str, text: &str) -> bool {
    if raw.is_empty() || text.is_empty() {
        return false;
    }
    if raw.ends_with(char::is_whitespace) || text.starts_with(char::is_whitespace) {
        return false;
    }
    if text.starts_with(['.', ',', ';', ':', '!', '?', ')', ']', '}']) {
        return false;
    }
    if raw.ends_with("```") && raw.matches("```").count() >= 2 {
        return starts_sentence_or_block(text, false);
    }
    if raw.starts_with('{') && raw.ends_with('}') && raw.contains(':') {
        return starts_sentence_or_block(text, false);
    }
    let Some(last) = raw.chars().last() else {
        return false;
    };
    if !matches!(last, '.' | '!' | '?' | ':' | '…') {
        return false;
    }
    let has_space = raw.chars().any(char::is_whitespace);
    let prose_context = has_space || is_single_prose_opener(raw, last.len_utf8());
    if !prose_context {
        return false;
    }
    starts_sentence_or_block(text, last == ':')
}

fn event_id(event: &Value) -> Result<&str> {
    event["itemId"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or(Error::Invalid("trace item id"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupKind {
    Text,
    Thought,
    Question,
    Tools,
    Unknown,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkStatus {
    Running,
    Error,
    Partial,
    Done,
}
#[derive(Clone, Debug)]
pub struct Group {
    pub id: String,
    pub kind: GroupKind,
    pub rows: Range<usize>,
    pub tool_count: usize,
    pub task_count: usize,
    pub failed_count: usize,
    pub success_count: usize,
    pub status: WorkStatus,
}
/// A semantic snapshot index, built once on a worker, then paged without
/// materializing its rows. Source: activity-rows.ts:204–335. No labels/glyphs.
#[derive(Clone, Debug, Default)]
pub struct GroupIndex {
    groups: Vec<Group>,
    pub newest_active: Option<String>,
}
impl GroupIndex {
    pub fn build(rows: &Rows) -> Self {
        let mut out = Self::default();
        for (index, row) in rows.order.iter().enumerate() {
            let kind = match row.value["kind"].as_str() {
                Some("text") => GroupKind::Text,
                Some("thought") => GroupKind::Thought,
                Some("question") => GroupKind::Question,
                Some("tool") => GroupKind::Tools,
                _ => GroupKind::Unknown,
            };
            if matches!(kind, GroupKind::Text | GroupKind::Thought)
                && row.value[if kind == GroupKind::Text {
                    "text"
                } else {
                    "label"
                }]
                .as_str()
                .is_none_or(|s| s.trim().is_empty())
            {
                continue;
            }
            let merge = kind == GroupKind::Tools
                && out
                    .groups
                    .last()
                    .is_some_and(|g| g.kind == GroupKind::Tools);
            if !merge {
                out.groups.push(Group {
                    id: row.id.clone(),
                    kind,
                    rows: index..index,
                    tool_count: 0,
                    task_count: 0,
                    failed_count: 0,
                    success_count: 0,
                    status: WorkStatus::Done,
                });
            }
            let group = out.groups.last_mut().expect("pushed");
            group.rows.end = index + 1;
            if kind == GroupKind::Tools {
                group.tool_count += 1;
                group.task_count += usize::from(row.value["task"].is_object());
                group.failed_count += usize::from(row.value["status"] == "error");
                group.success_count += usize::from(row.value["status"] == "done");
                if row.value["status"] == "running" || group.status == WorkStatus::Running {
                    group.status = WorkStatus::Running;
                } else if group.failed_count == group.tool_count {
                    group.status = WorkStatus::Error;
                } else if group.failed_count > 0 {
                    group.status = WorkStatus::Partial;
                }
            } else if kind == GroupKind::Thought && row.value["live"] == true {
                group.status = WorkStatus::Running;
            }
        }
        out.newest_active = out
            .groups
            .iter()
            .rev()
            .find(|g| g.status == WorkStatus::Running)
            .map(|g| g.id.clone());
        out
    }
    pub fn len(&self) -> usize {
        self.groups.len()
    }
    pub fn is_empty(&self) -> bool {
        self.groups.is_empty()
    }
    pub fn page(&self, range: Range<usize>) -> &[Group] {
        let start = range.start.min(self.len());
        &self.groups[start..range.end.max(start).min(self.len())]
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TranscriptRef {
    /// Scoped identity remains unique even for duplicate ids in legacy traces.
    pub id: String,
    pub message: String,
    pub step_index: Option<usize>,
}
/// Flattened transcript snapshot. Build after structural conversation changes
/// on a worker; keep the original Rows/Arcs alive. Paging/resolution never clones
/// a whole trace just to show one old tool/question among 60k archived steps.
#[derive(Clone, Debug, Default)]
pub struct TranscriptIndex {
    rows: Vec<TranscriptRef>,
    ids: HashMap<String, usize>,
}
impl TranscriptIndex {
    pub fn build(messages: &Rows) -> Self {
        let mut out = Self::default();
        for message in &messages.order {
            // Older archives stored the host's rollback notice as a reply.
            if message.value["role"] == "assistant" && message.value["rolledBack"] == true {
                continue;
            }
            if message.value["role"] == "trace"
                && let Some(steps) = message.value["steps"].as_array()
            {
                for (index, step) in steps.iter().enumerate() {
                    let id = format!(
                        "{}/step-{index}:{}",
                        message.id,
                        step["id"].as_str().unwrap_or_default()
                    );
                    out.ids.insert(id.clone(), out.rows.len());
                    out.rows.push(TranscriptRef {
                        id,
                        message: message.id.clone(),
                        step_index: Some(index),
                    });
                }
            } else {
                out.ids.insert(message.id.clone(), out.rows.len());
                out.rows.push(TranscriptRef {
                    id: message.id.clone(),
                    message: message.id.clone(),
                    step_index: None,
                });
            }
        }
        out
    }
    pub fn len(&self) -> usize {
        self.rows.len()
    }
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }
    pub fn get(&self, id: &str) -> Option<&TranscriptRef> {
        self.ids.get(id).map(|i| &self.rows[*i])
    }
    pub fn page(&self, range: Range<usize>) -> &[TranscriptRef] {
        let start = range.start.min(self.len());
        &self.rows[start..range.end.max(start).min(self.len())]
    }
    pub fn resolve<'a>(&self, row: &TranscriptRef, messages: &'a Rows) -> Option<&'a Value> {
        let message = messages.get(&row.message)?;
        match row.step_index {
            Some(index) => message.value["steps"].as_array()?.get(index),
            None => Some(message.value.as_ref()),
        }
    }
}

/// Source: shared/media-tools.ts:278–290. A successful transcription tool call
/// may still be pending, and model-required is a recoverable outcome, not a
/// completed transcript or an unexplained failure: the view offers Settings ›
/// Transcription on it. Captions need a model too. Keep labels with the view.
/// Aero reaches them as `look transcribe` and `edit captions`: only its
/// model-required answer is read there.
pub fn media_outcome(tool: &str, output: &Value) -> Option<Value> {
    let tool = tool.trim().to_lowercase();
    let short = if tool.starts_with("mcp__") {
        tool.rsplit("__").next()?
    } else {
        &tool
    };
    let aero = matches!(short, "look" | "edit");
    if short != "transcribe_media" && short != "generate_captions" && !aero {
        return None;
    }
    let text = output.as_str()?;
    let (prefix, tail) = text.split_once('{')?;
    if prefix.encode_utf16().count() > 80 {
        return None;
    }
    let tail = tail
        .trim_start()
        .strip_prefix("\"status\"")?
        .trim_start()
        .strip_prefix(':')?
        .trim_start();
    let status = tail.strip_prefix('"')?.split('"').next()?;
    if status == "model-required" {
        return Some(json!({"state":"needs-model"}));
    }
    if aero || status != "transcribing" || short != "transcribe_media" {
        return None;
    }
    let mut value = json!({"state":"pending"});
    if let Some((_, tail)) = text.split_once("\"progress\"")
        && let Some(tail) = tail.trim_start().strip_prefix(':')
    {
        let tail = tail.trim_start();
        let mut dot = false;
        let mut count = 0;
        let number: String = tail
            .chars()
            .take_while(|c| {
                if c.is_ascii_digit() {
                    count += 1;
                    true
                } else if *c == '.' && !dot {
                    dot = true;
                    true
                } else {
                    false
                }
            })
            .collect();
        if count > 0
            && let Ok(progress) = number.parse::<f64>()
            && progress > 0.0
            && progress <= 1.0
        {
            value["progress"] = json!(progress);
        }
    }
    Some(value)
}

#[cfg(test)]
mod tests {
    use super::Trace;
    use serde_json::json;

    fn render_text(events: &[serde_json::Value]) -> String {
        let mut trace = Trace::default();
        for (i, ev) in events.iter().enumerate() {
            trace.receive(ev, i as u64 + 1).unwrap();
        }
        trace.seal(1000).unwrap();
        trace
            .rows
            .values()
            .filter(|v| v["kind"] == "text")
            .filter_map(|v| v["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn sentence_and_block_boundaries_never_glue() {
        let cases = [
            (
                vec![
                    json!({"kind":"answer","text":"Applied the change."}),
                    json!({"kind":"answer","text":"I'll check the layout now."}),
                ],
                "change.I'll",
            ),
            (
                vec![
                    json!({"kind":"answer","text":"Step 1 complete."}),
                    json!({"kind":"thought","text":"POWERMOVE_UI_TARGET {\"kind\":\"panel\",\"id\":\"timeline\",\"label\":\"Timeline\"}"}),
                    json!({"kind":"answer","text":"Inspecting panel."}),
                ],
                "complete.Inspecting",
            ),
            (
                vec![
                    json!({"kind":"answer","itemId":"a","text":"First finished."}),
                    json!({"kind":"answer","itemId":"b","text":"Second starts."}),
                ],
                "finished.Second",
            ),
            (
                vec![
                    json!({"kind":"answer","blockId":0,"text":"First block."}),
                    json!({"kind":"answer","blockId":1,"text":"Second block."}),
                ],
                "block.Second",
            ),
            (
                vec![
                    json!({"kind":"answer","text":"First turn."}),
                    json!({"kind":"answer-end"}),
                    json!({"kind":"answer","text":"Second turn."}),
                ],
                "turn.Second",
            ),
            (
                vec![
                    json!({"kind":"answer","text":"Done."}),
                    json!({"kind":"answer","text":"## Verification"}),
                ],
                "Done.##",
            ),
            (
                vec![
                    json!({"kind":"answer","text":"```ts\nreturn 1;\n```"}),
                    json!({"kind":"answer","text":"All good."}),
                ],
                "```All",
            ),
            (
                vec![
                    json!({"kind":"answer","text":"{\"ok\":true}"}),
                    json!({"kind":"answer","text":"Verified."}),
                ],
                "}Verified.",
            ),
        ];
        for (events, forbidden) in cases {
            let rendered = render_text(&events);
            assert!(!rendered.contains(forbidden), "found {forbidden} in {rendered:?}");
        }
    }

    #[test]
    fn normal_token_streams_never_oversplit() {
        let cases: &[(&[&str], &str)] = &[
            (&["hel", "lo"], "hello"),
            (&["Hel", "lo ", "world."], "Hello world."),
            (&["3.", "14"], "3.14"),
            (&["v1.", "2.0"], "v1.2.0"),
            (&["pm.", "layers"], "pm.layers"),
            (&["pm.", "layers.", "list()"], "pm.layers.list()"),
            (&["https://", "example.", "com/path"], "https://example.com/path"),
            (&["api.", "d.ts"], "api.d.ts"),
            (&["#FF", "6B", "1A"], "#FF6B1A"),
        ];
        for (chunks, expected) in cases {
            let events: Vec<_> = chunks
                .iter()
                .map(|c| json!({"kind": "answer", "text": c}))
                .collect();
            assert_eq!(render_text(&events), *expected);
        }
    }

    #[test]
    fn answer_end_seals_live_text_row() {
        let mut trace = Trace::default();
        trace.receive(&json!({"kind":"answer","text":"First."}), 1).unwrap();
        assert_eq!(trace.rows.at(0).unwrap().value["live"], true);
        trace.receive(&json!({"kind":"answer-end"}), 2).unwrap();
        assert_eq!(trace.rows.at(0).unwrap().value["live"], false);
        assert_eq!(trace.rows.at(0).unwrap().value["endedAt"], 2);
        trace.receive(&json!({"kind":"answer","text":"Second."}), 3).unwrap();
        assert_eq!(trace.rows.len(), 2);
        assert_eq!(trace.rows.at(0).unwrap().value["text"], "First.");
        assert_eq!(trace.rows.at(1).unwrap().value["text"], "Second.");
        assert_eq!(trace.rows.at(1).unwrap().value["live"], true);
    }

    #[test]
    fn hundred_adversarial_streaming_cases_and_oversplits_have_zero_defects() {
        let pairs_1 = [
            ("Applied the change.", "I'll check the layout now.", "change.I'll"),
            ("Updated the title.", "Next I will verify.", "title.Next"),
            ("Added the blur effect.", "Checking frames.", "effect.Checking"),
            ("Removed unused layers.", "Here is the summary:", "layers.Here"),
            ("Saved the workspace.", "Everything looks aligned.", "workspace.Everything"),
            ("Switched to After Effects keymap.", "You can test cmd+t now.", "keymap.You"),
            ("Created 3 keyframes.", "Let me render a preview.", "keyframes.Let"),
            ("Done!", "All checks passed.", "Done!All"),
            ("Ready?", "Let's inspect the timeline.", "Ready?Let's"),
            ("Note:", "Only one Undo step was created.", "Note:Only"),
            ("Set opacity to 80%.", "Now adjusting scale.", "80%.Now"),
            ("Grouped the lower third.", "Moving it to safe margin.", "third.Moving"),
            ("Imported audio.wav.", "Measuring loudness now.", "audio.wav.Measuring"),
            ("Trimmed the tail clip.", "Closing the gap.", "clip.Closing"),
            ("Reset theme tokens.", "Dark mode is active.", "tokens.Dark"),
            ("Added marker at 2.5s.", "Rendering comparison.", "2.5s.Rendering"),
            ("Fixed the typo.", "Re-running type-check.", "typo.Re-running"),
            ("Selected the text layer.", "Updating font weight.", "layer.Updating"),
            ("Export queued.", "Polling status now.", "queued.Polling"),
            ("Completed step 1.", "Moving to step 2.", "1.Moving"),
        ];
        for (a, b, glue) in pairs_1 {
            let rendered = render_text(&[
                json!({"kind": "answer", "text": a}),
                json!({"kind": "answer", "text": b}),
            ]);
            assert!(!rendered.contains(glue), "glue {glue} in {rendered:?}");
        }
        for idx in 0..20 {
            let rendered = render_text(&[
                json!({"kind": "answer", "text": format!("Step {idx} complete.")}),
                json!({"kind": "thought", "text": format!("POWERMOVE_UI_TARGET {{\"kind\":\"panel\",\"id\":\"timeline\",\"label\":\"Timeline {idx}\"}}")}),
                json!({"kind": "answer", "text": format!("Inspecting panel {idx}.")}),
            ]);
            assert!(!rendered.contains("complete.Inspecting"), "{rendered:?}");
        }
        for idx in 0..20 {
            let rendered = render_text(&[
                json!({"kind": "answer", "itemId": format!("msg-a-{idx}"), "text": format!("First block {idx} finished.")}),
                json!({"kind": "answer", "itemId": format!("msg-b-{idx}"), "text": format!("Second block {idx} starts here.")}),
            ]);
            assert!(!rendered.contains("finished.Second"), "{rendered:?}");
        }
        let md_pairs = [
            ("Summary:", "- Added layer", "Summary:- Added"),
            ("Changes:", "1. Moved dock", "Changes:1. Moved"),
            ("Done.", "## Verification", "Done.##"),
            ("Result:", "### Details", "Result:###"),
            ("Code:", "```ts\nreturn 1;\n```", "Code:```ts"),
            ("```ts\nreturn 1;\n```", "All good.", "```All"),
            ("Checked.", "> Note: preserved edits.", "Checked.>"),
            ("First paragraph.", "Second paragraph.", "paragraph.Second"),
            ("List complete.", "* Item A", "complete.* Item"),
            ("Heading.", "---", "Heading.---"),
            ("Updated **bold**.", "Next **item**.", "**bold**.Next"),
            ("See `pm.layers`.", "Also `pm.effects`.", "`.Also"),
            ("Step A done.", "Step B next.", "done.Step"),
            ("Pass 1.", "Pass 2.", "1.Pass"),
            ("Checked [timeline].", "Checked [viewer].", "].Checked"),
            ("Phase 1:", "- Layout", "1:- Layout"),
            ("Phase 2:", "- Theme", "2:- Theme"),
            ("Output:", "{\"ok\":true}", "Output:{\"ok\""),
            ("{\"ok\":true}", "Verified.", "}Verified."),
            ("End of log.", "**Outcome:** Ready.", "log.**Outcome:**"),
        ];
        for (a, b, glue) in md_pairs {
            let rendered = render_text(&[
                json!({"kind": "answer", "text": a}),
                json!({"kind": "answer", "text": b}),
            ]);
            assert!(!rendered.contains(glue), "glue {glue} in {rendered:?}");
        }
        let punct_pairs = [
            ("(done)", "Checking next.", ")Checking"),
            ("[ok]", "Proceeding.", "]Proceeding"),
            ("\"Title\"", "Added at 0s.", "\"Added"),
            ("'Layer 1'", "Locked.", "'Locked"),
            ("Wait...", "Found it.", "...Found"),
            ("Done!", "Next step.", "!Next"),
            ("Ready?", "Yes.", "?Yes"),
            ("Count: 5.", "Total: 10.", "5.Total"),
            ("Width 1920px.", "Height 1080px.", "1920px.Height"),
            ("Updated.", "I'll inspect.", "Updated.I'll"),
            ("Changed.", "We're set.", "Changed.We're"),
            ("Saved.", "It's live.", "Saved.It's"),
            ("Built.", "No errors.", "Built.No"),
            ("Checked.", "Zero warnings.", "Checked.Zero"),
            ("Applied.", "Rendering.", "Applied.Rendering"),
            ("Finished!", "Closing.", "Finished!Closing"),
            ("Verified?", "Confirmed.", "Verified?Confirmed"),
            ("Aligned.", "Centered.", "Aligned.Centered"),
            ("Muted.", "Ducked.", "Muted.Ducked"),
            ("Exported.", "Done.", "Exported.Done"),
        ];
        for (idx, (a, b, glue)) in punct_pairs.iter().enumerate() {
            let rendered = render_text(&[
                json!({"kind": "answer", "itemId": format!("p1-{idx}"), "text": a}),
                json!({"kind": "answer", "itemId": format!("p2-{idx}"), "text": b}),
            ]);
            assert!(!rendered.contains(glue), "glue {glue} in {rendered:?}");
        }
        let delta_cases: &[(&[&str], &str)] = &[
            (&["Hel", "lo ", "world."], "Hello world."),
            (&["pm.", "layers.", "list()"], "pm.layers.list()"),
            (&["v1.", "2.0"], "v1.2.0"),
            (&["api.", "d.ts"], "api.d.ts"),
            (&["col", "or", "Wheels"], "colorWheels"),
            (&["3.", "14159"], "3.14159"),
            (&["https://", "example.", "com/path"], "https://example.com/path"),
            (&["foo_", "bar_", "baz"], "foo_bar_baz"),
            (&["100", "%"], "100%"),
            (&["#FF", "6B", "1A"], "#FF6B1A"),
        ];
        for (chunks, expected) in delta_cases {
            let events: Vec<_> = chunks
                .iter()
                .map(|c| json!({"kind": "answer", "text": c}))
                .collect();
            assert_eq!(render_text(&events), *expected);
        }
    }
}
