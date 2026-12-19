//! Bridge-out: the export half of the interop trait (contract 3,
//! `export_surface`, plan section 18).
//!
//! - [`surface`]: IOSurfaces adopted by wgpu as render targets.

pub mod surface;

use pm_protocol::common::Size;
use pm_protocol::interop::SurfaceFormat;

#[derive(Debug, thiserror::Error)]
pub enum BridgeOutError {
    #[error("{0:?} is not a viewer surface format")]
    Format(SurfaceFormat),
    #[error("surface size {0:?} is outside 1..16384")]
    Size(Size),
    #[error("{0}")]
    Platform(&'static str),
}
