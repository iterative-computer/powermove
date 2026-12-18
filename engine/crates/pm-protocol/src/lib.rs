//! Shared in-process engine types and their validation rules.

pub mod clock;
pub mod color;
pub mod common;
pub mod definitions;
pub mod error;
pub mod frame;
pub mod host;
pub mod interop;
pub mod lease;
pub mod media;
pub mod priority;
pub mod shader_fallback;
pub mod snapshot;
pub mod validate;

pub use validate::{Validate, Violation};
