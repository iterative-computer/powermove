//! Headless V8 realms. All JavaScript and disposal run on owner workers.
//! No kernel, engine, UI, Node, or Chromium dependency is linked here.
mod cache;
mod compiler;
mod store;
pub use compiler::*;
pub use store::*;
mod host;
mod modules;
mod runtime;
mod checker;
mod live;
mod outline;
mod script;
pub use checker::{Diagnostic, StopCheck, check_declarations, type_check, type_check_with, warm_checker};
pub use live::{Clock, Live, LiveCheck};
pub use outline::{Outline, Part, outline};
pub use script::*;
mod vm;
pub use cache::{CacheKey, CodeCache, SnapshotKind};
pub use host::*;
pub use runtime::*;
pub use vm::{HEAP_FULL, start};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    JavaScript(String),
    Terminated,
    Quota(&'static str),
    Host(String),
    Closed,
    Busy,
    /// A newer observation replaced this pending work before evaluation.
    Superseded,
    Invalid(&'static str),
    StaleGeneration,
}
impl Error {
    /// The realm ran out of heap or external memory: a fresh realm may succeed.
    pub fn is_memory(&self) -> bool {
        matches!(self, Error::Quota(q) if *q == "heap" || *q == HEAP_FULL || *q == "external memory")
    }
}
/// Why an extension failed, in one sentence a person reads: the host's
/// wrappers (`JavaScript("Host(\"…\")")`) unwrapped to the innermost reason.
pub fn plain_error(text: &str) -> String {
    let mut text = text.trim().to_owned();
    loop {
        let inner = ["JavaScript(", "Host(", "Invalid(", "Quota("]
            .iter()
            .find_map(|wrapper| {
                let quoted = text.strip_prefix(wrapper)?.strip_suffix(')')?;
                Some((wrapper, quoted.strip_prefix('"')?.strip_suffix('"')?.to_owned()))
            });
        let Some((wrapper, inner)) = inner else { break };
        let inner = inner.replace("\\\"", "\"").replace("\\n", " ").replace("\\\\", "\\");
        text = match (*wrapper, inner.as_str()) {
            ("Quota(", "heap" | "external memory") => "It ran out of memory".into(),
            ("Quota(", what) => format!("It reached its limit for {what}"),
            _ => inner,
        };
    }
    for prefix in ["Uncaught ", "Error: "] {
        if let Some(rest) = text.strip_prefix(prefix) {
            text = rest.to_owned();
        }
    }
    let text = match text.as_str() {
        "" | "Terminated" => "It stopped before it finished starting".to_owned(),
        "Closed" => "Its process closed unexpectedly".to_owned(),
        _ if text.contains("backend not attached") => {
            "It uses something Store extensions can’t do yet".to_owned()
        }
        _ => text,
    };
    // A sentence starts with a capital; a name in code keeps its own case.
    let word = text.split(' ').next().unwrap_or_default();
    let mut sentence = if word.chars().all(char::is_alphabetic) {
        let mut chars = text.chars();
        chars.next().map(|c| c.to_uppercase().collect::<String>()).unwrap_or_default() + chars.as_str()
    } else {
        text
    };
    if !sentence.ends_with(['.', '!', '?']) {
        sentence.push('.');
    }
    sentence
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for Error {}
pub type Result<T> = std::result::Result<T, Error>;

#[cfg(test)]
mod tests;
