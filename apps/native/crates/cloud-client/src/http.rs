//! How a request leaves and what can come back. The app implements
//! [`Transport`] over its one HTTP path; tests over theirs.
use pm_environment::{here, words::HERE};
use crate::wire::sync::SyncRefusal;
use serde_json::Value;
use std::{fmt, time::Duration};

/// Bytes of one request that moved so far.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Moved {
    pub sent: u64,
    pub received: u64,
}
#[derive(Clone, Default)]
pub struct Body {
    pub kind: Option<String>,
    pub bytes: Vec<u8>,
}
/// One request to the cloud's own origin. What it carries may be secret, so
/// `Debug` says only what it is and how much of it there is.
#[derive(Clone)]
pub struct Request {
    pub method: &'static str,
    /// From the origin: starts with `/`.
    pub path: String,
    pub body: Body,
    /// Beside what every request carries (the app's version, the sign-in).
    pub headers: Vec<(&'static str, String)>,
    /// Whether it goes with the account's sign-in. A download's own address
    /// doesn't.
    pub signed_in: bool,
    /// The largest answer taken.
    pub limit: usize,
    pub timeout: Duration,
}
impl fmt::Debug for Request {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let headers: Vec<_> = self.headers.iter().map(|(name, _)| name).collect();
        write!(f, "{} {} ({} bytes, {headers:?})", self.method, self.path, self.body.bytes.len())
    }
}
#[derive(Clone, Default)]
pub struct Reply {
    pub status: u16,
    /// `Retry-After`, in seconds.
    pub retry_after: Option<u64>,
    pub body: Vec<u8>,
}
impl fmt::Debug for Reply {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ({} bytes)", self.status, self.body.len())
    }
}
/// Why there is no answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failed {
    /// No connection, or it broke.
    Offline,
    /// Nobody is signed in.
    SignedOut,
    /// `watch` said stop.
    Stopped,
}
pub trait Transport: Send + Sync {
    /// Sends `request` and waits for the answer, asking `watch` several times
    /// a second whether to go on. Follows no redirect to another origin. A
    /// 401 to a signed-in request signs the app out before this returns.
    fn send(
        &self,
        request: Request,
        watch: &mut dyn FnMut(Moved) -> bool,
    ) -> std::result::Result<Reply, Failed>;
}

/// What the cloud said no with.
#[derive(Clone, Debug, PartialEq)]
pub struct Refusal {
    pub status: u16,
    /// One of the codes the wire names; `unknown` when it isn't one.
    pub code: String,
    pub reason: Option<String>,
    /// Seconds to wait before asking again.
    pub retry_after: Option<u64>,
    /// What push and pull refusals say beside the code.
    pub sync: Option<Box<SyncRefusal>>,
}
#[derive(Clone, Debug, PartialEq)]
pub enum Error {
    Offline,
    SignedOut,
    Stopped,
    Refused(Refusal),
    /// The answer isn't one this app understands.
    Unexpected,
    /// Something on this Mac.
    File(FileError),
    /// This Mac's own history or folders, in words a person can read.
    Here(String),
}
/// A file here that can't be sent or kept.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileError {
    /// As the person knows it.
    pub name: String,
    pub problem: Problem,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Problem {
    /// Not the bytes the project names any more.
    Changed,
    /// Gone, or not readable.
    Missing,
    /// No room for it, or the disk refused it.
    Disk,
}
pub type Result<T> = std::result::Result<T, Error>;
impl Error {
    /// The refusal's code, if that is what this is.
    pub fn code(&self) -> Option<&str> {
        match self {
            Self::Refused(refusal) => Some(&refusal.code),
            _ => None,
        }
    }
    /// Whether the same request may work if it is sent again.
    pub fn passes(&self) -> bool {
        match self {
            Self::Offline => true,
            Self::Refused(r) => r.status == 429 || r.status >= 500 || r.code == "try_again",
            _ => false,
        }
    }
}
impl From<Failed> for Error {
    fn from(failed: Failed) -> Self {
        match failed {
            Failed::Offline => Self::Offline,
            Failed::SignedOut => Self::SignedOut,
            Failed::Stopped => Self::Stopped,
        }
    }
}
impl std::fmt::Display for Error {
    /// In words a person can read. Where a refusal needs more than these, the
    /// caller has its code.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Self::File(FileError { name, problem }) = self {
            return match problem {
                Problem::Changed => write!(f, "“{name}” changed while it was being sent. Save the project and push again."),
                Problem::Missing => write!(f, "“{name}” can’t be read. Relink it, then push again."),
                Problem::Disk => write!(f, "There isn’t enough free space on {HERE} for “{name}”."),
            };
        }
        f.write_str(match self {
            Self::File(_) => unreachable!("above"),
            Self::Here(why) => why,
            Self::Offline => "Powermove can’t reach the cloud. Check your connection and try again.",
            Self::SignedOut => "Sign in to Powermove to use shared projects.",
            Self::Stopped => "Stopped.",
            Self::Unexpected => "The cloud answered in a way this version of Powermove doesn’t understand. Update Powermove and try again.",
            Self::Refused(refusal) => match refusal.code.as_str() {
                "unauthorized" => "Sign in to Powermove to use shared projects.",
                "not_found" => "This isn’t shared with you any more.",
                "suspended" => "This was suspended. Contact support to find out why.",
                "owners_only" => "Only an owner can do this.",
                "members_only" => "Only a member of the workspace can do this.",
                "person_required" => here!("This needs Touch ID or your Mac’s password."),
                "plan_required" => "The workspace’s plan doesn’t include this.",
                "payment_needed" => "Extra storage couldn’t be paid for. An owner can fix this in Settings.",
                "payment_failed" => "The last payment didn’t go through. Fix it in Settings first.",
                "storage_full" => "The workspace’s storage is full.",
                "guest_storage_full" => "Guests’ share of the workspace’s storage is full.",
                "render_waiting" => "Someone was asked to render this project. Finish or cancel that first.",
                "rate_limited" => "Too many requests just now. Try again in a minute.",
                "mac_required" => here!("Approve this Mac before it changes your extensions in the cloud: Settings › Workspaces. If it is approved, check its date and time."),
                "changed" => "This changed since you looked. Check it and try again.",
                "client_too_old" => "Update Powermove to use shared projects.",
                _ => "The cloud couldn’t do that. Try again.",
            },
        })
    }
}
impl std::error::Error for Error {}

/// The refusal in an answer's body: `{"error": {"code", "reason"?, …}}`.
pub(crate) fn refusal(reply: &Reply) -> Refusal {
    let body: Value = serde_json::from_slice(&reply.body).unwrap_or_default();
    let error = &body["error"];
    let word = |v: &Value| {
        let word = v.as_str()?;
        let plain = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_';
        (word.len() <= 60 && word.bytes().all(plain)).then(|| word.to_owned())
    };
    Refusal {
        status: reply.status,
        code: word(&error["code"])
            // The answers from before v2, and what every route may say.
            .or_else(|| word(error))
            .unwrap_or_else(|| "unknown".into()),
        reason: word(&error["reason"]),
        retry_after: reply.retry_after,
        sync: serde_json::from_value(error.clone()).ok().map(Box::new),
    }
}

#[test]
fn what_is_secret_is_not_in_what_is_written_down() {
    let asked = Request {
        method: "POST",
        path: "/v1/sync".into(),
        body: Body { kind: None, bytes: b"kiwi-body".to_vec() },
        headers: vec![("X-Powermove-Person", "kiwi-yes".into())],
        signed_in: true,
        limit: 1,
        timeout: Duration::ZERO,
    };
    let said = format!("{asked:?} {:?}", Reply { body: b"kiwi-token".to_vec(), ..Default::default() });
    assert!(said.contains("X-Powermove-Person") && !said.contains("kiwi"), "{said}");
}
