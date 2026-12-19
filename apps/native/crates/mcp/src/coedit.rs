//! MCP-owned hold policy. The kernel never owns or polls this queue.
//! Time is supplied by the host so an idle queue schedules no work.
use std::collections::{HashMap, HashSet};

pub const RELEASE_DELAY_MS: u64 = 250;
pub const TOOL_WAIT_MS: u64 = 4_000;
pub const MAX_HOLD_MS: u64 = 120_000;
// Approved shortcuts. Keep independent of the existing shell cancel/grid keys.
pub const STOP: &str = "cmd+alt+.";

// Focus is transient host state. A property text editor registers while its
// uncommitted text owns the value; no document revision or UI wake is emitted.
fn fields() -> &'static std::sync::Mutex<HashSet<(String, String)>> {
    static FIELDS: std::sync::OnceLock<std::sync::Mutex<HashSet<(String, String)>>> =
        std::sync::OnceLock::new();
    FIELDS.get_or_init(Default::default)
}
pub fn touch_field(project: &str, field: &str, active: bool) {
    let mut fields = fields().lock().unwrap();
    let key = (project.into(), field.into());
    if active {
        fields.insert(key);
    } else {
        fields.remove(&key);
    }
}
pub fn typing(project: &str) -> bool {
    fields().lock().unwrap().iter().any(|(id, _)| id == project)
}

// A fresh human steer can authorize a specific owned value. The write must
// explicitly opt out of preserveHandEdits; the grant is consumed by that batch.
fn steers() -> &'static std::sync::Mutex<HashMap<String, u64>> {
    static STEERS: std::sync::OnceLock<std::sync::Mutex<HashMap<String, u64>>> =
        std::sync::OnceLock::new();
    STEERS.get_or_init(Default::default)
}
pub fn record_steer(project: &str) {
    *steers().lock().unwrap().entry(project.into()).or_default() += 1;
}
pub fn steer_epoch(project: &str) -> u64 {
    steers().lock().unwrap().get(project).copied().unwrap_or(0)
}
