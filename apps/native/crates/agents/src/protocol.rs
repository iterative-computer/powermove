//! Wire envelopes follow `codex app-server generate-ts` (no jsonrpc field).
//! Params remain JSON at the boundary to preserve experimental fields exactly.
use serde_json::{Value, json};

pub fn initialize() -> Value {
    json!({"clientInfo":{"name":"powermove_agent","title":"Powermove Agent","version":"1.0.0"},"capabilities":{"experimentalApi":true,"requestAttestation":false}})
}
pub fn method_is(method: &str, suffix: &str) -> bool {
    method == suffix
        || method
            .strip_suffix(suffix)
            .is_some_and(|s| s.ends_with('/'))
}
/// The provider's own message for one fragment of a reply or its reasoning.
pub fn text_delta(method: &str) -> bool {
    [
        "item/agentMessage/delta",
        "item/reasoning/textDelta",
        "item/reasoning/summaryTextDelta",
    ]
    .iter()
    .any(|delta| method_is(method, delta))
}
pub fn normalized_type(v: &Value) -> String {
    v.as_str().unwrap_or("").replace('_', "").to_lowercase()
}

/// The longest event line a provider runtime may emit. A tool result
/// carrying frames (render_frames, a script's pm.show) is several MB of base64
/// on one line; at the old 1 MiB its tool-end was dropped and the row never
/// finished (sealed "continued").
pub const EVENT_LINE_LIMIT: usize = 64 * 1024 * 1024;

/// Byte framing survives arbitrary UTF-8 chunk boundaries and discards an entire
/// oversized line (never interprets its suffix as a fresh permission request).
pub struct Lines {
    pending: Vec<u8>,
    dropping: bool,
    limit: usize,
}
impl Lines {
    pub fn new(limit: usize) -> Self {
        Self {
            pending: vec![],
            dropping: false,
            limit,
        }
    }
    pub(crate) fn at_boundary(&self) -> bool {
        self.pending.is_empty() && !self.dropping
    }
    pub fn push(&mut self, bytes: &[u8]) -> Vec<Result<Value, String>> {
        let mut out = vec![];
        for &b in bytes {
            if b == b'\n' {
                if self.dropping {
                    self.dropping = false;
                    out.push(Err("Runtime emitted an oversized event".into()));
                } else if let Some(v) = self.parse() {
                    out.push(Ok(v));
                }
                self.pending.clear();
            } else if !self.dropping {
                self.pending.push(b);
                if self.pending.len() > self.limit {
                    self.pending.clear();
                    self.dropping = true;
                }
            }
        }
        out
    }
    fn parse(&self) -> Option<Value> {
        serde_json::from_slice::<Value>(&self.pending)
            .ok()
            .filter(Value::is_object)
    }
    pub fn finish(&mut self) -> Vec<Result<Value, String>> {
        if self.pending.is_empty() && !self.dropping {
            vec![]
        } else {
            self.push(b"\n")
        }
    }
}
