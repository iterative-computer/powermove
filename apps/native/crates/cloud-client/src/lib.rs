//! Shared projects, from this Mac's side: the cloud's `/v2` calls
//! ([`Cloud`]), the yes only a person can give ([`person`]) and the types of
//! both. No GPUI and no session of its own: requests leave through the
//! [`Transport`] the app gives it, which holds the one sign-in and the rules
//! about where it may be sent.
//!
//! What comes back is other people's. Every id and hash is checked as it is
//! read (they become paths and ref names), and names lose what could make
//! them read as something else.
mod api;
mod http;
#[cfg(target_os = "linux")]
pub mod keyring;
pub mod library;
pub mod person;
pub mod review;
pub mod shared;
pub mod transfer;
pub mod wire;

pub use api::{Cloud, NewAvatar, Objects, PHOTO_BYTES, PHOTO_SIDE};
pub use http::{Body, Error, Failed, FileError, Moved, Problem, Refusal, Reply, Request, Result, Transport};
