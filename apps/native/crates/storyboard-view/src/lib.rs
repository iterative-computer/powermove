//! Powermove Storyboard's canvas: an infinite board of footage, images,
//! notes and drawings, drawn by GPUI at the display's full rate. The board
//! is painted by one element that culls to the viewport and draws each item
//! straight into the scene (no layout per item); the chrome around it is
//! AppKit's Liquid Glass, placed through native slots.
pub mod camera;
#[cfg(target_os = "macos")]
pub mod ai;
#[cfg(target_os = "macos")]
pub mod board;
#[cfg(target_os = "macos")]
pub mod canvas;
#[cfg(target_os = "macos")]
mod chrome;
#[cfg(target_os = "macos")]
mod clipboard;
#[cfg(target_os = "macos")]
mod comments;
#[cfg(target_os = "macos")]
mod edit;
#[cfg(target_os = "macos")]
pub mod geometry;
#[cfg(target_os = "macos")]
mod import;
#[cfg(target_os = "macos")]
mod input;
#[cfg(target_os = "macos")]
mod keys;
#[cfg(target_os = "macos")]
pub mod media;
#[cfg(target_os = "macos")]
pub mod paint;
#[cfg(target_os = "macos")]
pub mod snapshot;
#[cfg(target_os = "macos")]
pub mod theme;
#[cfg(target_os = "macos")]
pub mod tool;
#[cfg(target_os = "macos")]
pub mod video;

#[cfg(target_os = "macos")]
pub use {
    board::Board,
    canvas::{Canvas, CanvasEvent},
    tool::Tool,
};
