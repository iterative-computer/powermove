//! Studio: Powermove's product-shot renderer (docs/3d-studio-redesign.md).
//!
//! Phase 0 renders every tier with one GPU path tracer:
//! - **Live**: one sample per pixel per frame, denoised (dragging, playback).
//! - **Refine**: keeps accumulating while nothing changes (paused).
//! - **Final**: adaptive bounded quality rendering (export, agent frames).

pub mod bvh;
pub mod environment;
mod light_table;
pub mod terrain;
pub mod displacement;
pub mod scatter;
pub mod geometry;
pub mod corpus;
pub mod gpu;
pub mod film;
pub mod math;
pub mod mesh;
pub mod nature;
pub mod scene;
pub mod validation;
pub mod sampling;
pub mod strategy;
#[cfg(all(feature = "oidn", target_os = "macos"))]
mod denoise;
#[cfg(feature = "oidn")]
pub mod oidn;

mod parallel;

/// The error of every render that stopped because its caller asked it to.
pub const SUPERSEDED: &str = "Studio refinement superseded";
