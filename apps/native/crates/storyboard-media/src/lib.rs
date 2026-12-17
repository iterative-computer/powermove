//! Pixels for Powermove Storyboard's canvas: footage playing inline, hover
//! skimming strips and posters, images at the size they are drawn, Quick
//! Look thumbnails for any other file, rendered HTML pages, and YouTube
//! videos fetched with a managed yt-dlp.
//!
//! Every picture is a `Picture`: a BGRA8Unorm Metal texture on the caller's
//! device, premultiplied, display-encoded sRGB and upright, with an event
//! already signalled and a lease that keeps its pixels alive while anything
//! draws it. That is exactly what GPUI's `NativeTexture` takes, so the canvas
//! paints media with `Window::paint_texture` and the memory stays ours.
//! Decoding, colour conversion, scaling and file IO happen on this crate's
//! threads; the canvas's main thread only takes finished pictures, in
//! constant time, without waiting on a lock another thread holds across a
//! system call. `docs/native/storyboard-media.md` describes the pipeline,
//! its threads, budgets and measurements.
pub mod cache;
mod error;
pub mod lod;
pub mod ticket;
pub mod youtube;

#[cfg(target_os = "macos")]
mod cg;
#[cfg(target_os = "macos")]
pub mod files;
#[cfg(target_os = "macos")]
pub mod html;
#[cfg(target_os = "macos")]
pub mod images;
#[cfg(target_os = "macos")]
mod picture;
#[cfg(target_os = "macos")]
pub mod player;
#[cfg(target_os = "macos")]
mod pool;
#[cfg(target_os = "macos")]
pub mod stills;

pub use error::{Error, Result};
#[cfg(target_os = "macos")]
pub use picture::{Lease, Media, Picture};
#[cfg(target_os = "macos")]
pub use pool::Priority;
pub use ticket::{Ticket, Waker};

/// Now, in host seconds: the clock of `CACurrentMediaTime`, display links'
/// timestamps and `Player::poll`.
#[cfg(target_os = "macos")]
pub fn host_time() -> f64 {
    objc2_quartz_core::CACurrentMediaTime()
}

/// What makes a temporary file's or folder's name its own, in this process
/// and any other: the process id and a count. Requests running at once
/// never write, rename or remove each other's.
pub(crate) fn unique() -> String {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("{}-{n}", std::process::id())
}
