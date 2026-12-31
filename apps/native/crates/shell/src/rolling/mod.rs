//! Words that become others letter by letter.
#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
pub(crate) use mac::*;
#[cfg(not(target_os = "macos"))]
mod drawn;
#[cfg(not(target_os = "macos"))]
pub(crate) use drawn::*;

/// How long the letters take.
pub(crate) const TAKES: f64 = 0.4;
