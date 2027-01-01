//! Native worker glue around the pinned shared Studio renderer.
//! This crate contains no UI and does not own authored document state.
#[cfg(feature = "oidn")]
pub use pm_studio::oidn;
/// This build denoises Quality preview and Production/Final frames with Open
/// Image Denoise; without it they use the engine's own guided filter.
pub const OIDN: bool = cfg!(feature = "oidn");
pub use pm_studio::{NVIDIA, bvh, environment, gpu, memory, sampling, math, mesh, nature, scatter, scene, terrain};
pub mod allowed;
pub mod compositor;
pub mod drawing;
pub mod extract;
pub mod service;
pub mod fast;
pub mod splats;
pub mod status;
pub mod swatch;
#[cfg(feature = "yardstick")]
mod yardstick;

pub mod packing;
pub use packing::{MaterialExt, SceneExt};
