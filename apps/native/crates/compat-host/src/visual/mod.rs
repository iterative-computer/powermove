//! The viewer for an agent's visual reply, on each system.
#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
pub use mac::show;
