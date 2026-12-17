//! # `pm-storyboard`: the Powermove Storyboard document
//!
//! Pure Rust with no platform code: the canvas, the app's store and the agent
//! tools share this one model of a storyboard (docs/native/storyboard.md).
//!
//! * **The document**: [`Document`] holds the elements back to front, the
//!   comment threads and the storyboard's AI ([`ModelChoice`]). Its JSON is
//!   the `.pmstoryboard` file: [`Document::to_json`], [`Document::from_json`],
//!   [`Document::load`] and [`Document::save`] (atomic; a newer format is
//!   never read or overwritten). Unknown fields at every level survive.
//! * **Changing it**: only through [`Op`]s, the one edit vocabulary of the
//!   canvas and agents. [`Document::apply`] applies a list atomically,
//!   validates the result ([`validate`]), keeps arrows attached and returns a
//!   [`Change`] whose inverse undoes it exactly. [`History`] keeps undo steps,
//!   coalesces a drag into one, and tracks whether the file is up to date.
//! * **Geometry**: [`geometry`] resolves arrow paths and answers hit tests,
//!   marquee selection and snapping in canvas units; [`freehand`] outlines
//!   sketch strokes.
//! * **For agents**: [`flow`] orders a storyboard the way a reader follows it
//!   and [`flow::describe`] outlines it.
pub mod flow;
pub mod freehand;
pub mod geometry;
pub mod time;
pub mod validate;

mod error;
mod history;
mod id;
mod json;
mod model;
mod num;
mod ops;

pub use error::Error;
pub use history::History;
pub use id::Id;
pub use json::pretty;
pub use kurbo;
pub use model::*;
pub use ops::{Change, Op, Order};
