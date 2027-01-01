//! Hard crashes (a segfault, an abort, a stack overflow) end the process
//! before anything can be sent, but something on this computer writes each
//! down: macOS a crash report, on Linux our own handler a log
//! (`crash_log`). At the next launch, while sharing is on, recent ones are
//! read (bounded: newest [`MAX_SCAN`] files of the last week, each at most
//! [`MAX_FILE_BYTES`]) and one is sent only when it belongs to a recorded
//! Powermove session that was sending at the time (same process id and launch
//! time): a crash of an MCP or engine process, a development run or an
//! opted-out session never leaves. Each is keyed by its incident id (the event
//! uuid derives from it), so it is sent once even if the file is touched.
//!
//! What leaves: the exception and signal from a fixed list, the crashed
//! thread's frames in our own executable (offsets and our symbols), our
//! binary's debug id, and the app version when it is plain numbers. Nothing
//! else from the file: no subtype, termination reason, application text, paths
//! or other binaries.
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};

#[cfg(not(target_os = "macos"))]
mod linux;
#[cfg(target_os = "macos")]
mod mac;
#[cfg(not(target_os = "macos"))]
pub use linux::{parse, reports_folder};
#[cfg(target_os = "macos")]
pub use mac::{parse, reports_folder};
#[cfg(not(target_os = "macos"))]
use linux::EXTENSION;
#[cfg(target_os = "macos")]
use mac::EXTENSION;

pub const MAX_SCAN: usize = 64;
pub const MAX_FILE_BYTES: u64 = 4 << 20;
const LOOKBACK_S: f64 = 7. * 86_400.;
const MAX_FRAMES: usize = 128;

pub struct Report {
    /// The report's incident id (a UUID, uppercase).
    pub incident: String,
    pub pid: u64,
    /// When the crashed process started (seconds since 1970).
    pub launched: f64,
    /// When it crashed.
    pub time: f64,
    pub properties: Map<String, Value>,
}

/// Report files worth reading, oldest first: ours by name, from the last week, not
/// over the size limit, the newest [`MAX_SCAN`] of them.
pub fn candidates(folder: &Path, now: f64) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return vec![];
    };
    let mut found: Vec<(f64, PathBuf)> = entries
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == EXTENSION))
        .filter_map(|e| {
            let meta = e.metadata().ok()?;
            let time = meta
                .modified()
                .ok()?
                .duration_since(std::time::UNIX_EPOCH)
                .ok()?
                .as_secs_f64();
            (meta.len() <= MAX_FILE_BYTES && now - time <= LOOKBACK_S).then(|| (time, e.path()))
        })
        .collect();
    found.sort_by(|a, b| a.0.total_cmp(&b.0));
    let skip = found.len().saturating_sub(MAX_SCAN);
    found.into_iter().skip(skip).map(|(_, p)| p).collect()
}

/// Reads one candidate (size checked again at read).
pub fn read(path: &Path) -> Option<String> {
    use std::io::Read;
    let mut text = String::new();
    std::fs::File::open(path)
        .ok()?
        .take(MAX_FILE_BYTES + 1)
        .read_to_string(&mut text)
        .ok()?;
    (text.len() as u64 <= MAX_FILE_BYTES).then_some(text)
}

/// `1`, `1.2`, `1.2.3` or `1.2.3.4`, numbers of at most four digits.
fn plain_version(v: &str) -> bool {
    let parts: Vec<&str> = v.split('.').collect();
    parts.len() <= 4
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.len() <= 4 && p.bytes().all(|b| b.is_ascii_digit()))
}

/// The event uuid of a report: the same for the same incident, always.
pub fn event_uuid(incident: &str) -> String {
    uuid::Uuid::new_v5(&uuid::Uuid::NAMESPACE_OID, incident.as_bytes()).to_string()
}
