//! Review links in the app: a video sent to a watcher, and what they wrote on
//! it (`wire/reviews.ts`). A note belongs to the video it was written on and
//! stays there: nothing here says where it would be in the edit as it is now.
//!
//! What a watcher typed is a stranger's text. It is shown, and given to a run
//! that can only look at and change this project ([`fix`]), and to nothing
//! else.
#![allow(dead_code)]
pub mod files;
pub mod fix;
pub mod flip;
pub mod links;
#[cfg_attr(not(target_os = "macos"), path = "notes_absent.rs")]
pub mod notes;
#[cfg(target_os = "macos")]
pub mod pins;
pub mod sending;
mod stand_in;
pub mod veil;
