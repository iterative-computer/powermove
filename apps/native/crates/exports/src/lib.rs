//! Exports: what one is asked for, the line they wait in, how each is going and
//! what it delivered. Agents (`pm-mcp`), extensions ([`Service`]) and the
//! headless tools start theirs here; the renderer is the embedder's
//! ([`ExportChild`]). Everything that starts or waits may block: call it on a
//! worker.
pub mod captions;
pub mod jobs;
pub mod project;
mod request;
mod service;

pub use jobs::{ExportJobs, Pending, Progress};
pub use project::FrozenProject;
pub use request::*;
use serde::{Deserialize, Serialize};
pub use service::{Ask, Projects, Service};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Error {
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backing: Option<String>,
}
pub type Result<T> = std::result::Result<T, Error>;
impl Error {
    pub fn invalid(message: impl Into<String>) -> Self {
        Self {
            code: "invalid_arguments".into(),
            message: message.into(),
            backing: None,
        }
    }
    pub fn unavailable(backing: impl Into<String>) -> Self {
        let backing = backing.into();
        Self {
            code: "not_available_in_this_build".into(),
            message: format!("Not available in this build: {backing}"),
            backing: Some(backing),
        }
    }
    /// A run without a project has no window it may use or capture: every
    /// open one has a project.
    pub fn no_window(message: impl Into<String>) -> Self {
        Self {
            code: "no_window".into(),
            message: message.into(),
            backing: None,
        }
    }
    pub fn is_no_window(&self) -> bool {
        self.code == "no_window"
    }
    pub fn kernel(e: impl std::fmt::Debug) -> Self {
        Self {
            code: "kernel_error".into(),
            message: format!("{e:?}"),
            backing: Some("pm-kernel".into()),
        }
    }
    pub fn conflict(message: impl Into<String>) -> Self {
        Self {
            code: "revision_conflict".into(),
            message: message.into(),
            backing: Some("pm-kernel".into()),
        }
    }
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for Error {}
impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Self {
            code: "io_error".into(),
            message: e.to_string(),
            backing: None,
        }
    }
}
