//! This computer's facts for the super properties and the performance
//! summary, read on the telemetry thread.
#[cfg(not(target_os = "macos"))]
mod linux;
#[cfg(target_os = "macos")]
mod mac;
#[cfg(not(target_os = "macos"))]
pub use linux::*;
#[cfg(target_os = "macos")]
pub use mac::*;
