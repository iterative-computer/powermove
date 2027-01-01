//! wgpu device, pools, shader compilation, interop, time slicing (section 8)
//!
//! See docs/rust-engine.md.
//!
//! - [`device`]: the engine's Metal device and its features;
//! - [`target`]: working render targets (`rgba16float`, `rgba32float`) and
//!   their pool;
//! - `glsl` (feature `glsl`): the GLSL ES pipeline to naga IR (three.js
//!   programs, amendment 11);
//! - `msl` (feature `glsl`): naga modules as passthrough MSL with an
//!   explicit Metal math mode (safe math for the 3D programs);
//! - [`readback`]: texture readback for tests, captures, and the CPU
//!   encoder-input reference.
//!
//! It also holds the two halves of the interop trait (contract 3) that
//! exist so far:
//!
//! - [`decode_in`] imports decoded frames from `pm-media` into wgpu without
//!   copies and runs the section 13 normalization;
//! - [`bridge_out`] exports IOSurface-backed viewer surfaces and runs the
//!   viewer's display transform.

#[cfg(feature = "decode-in")]
pub mod decode_in;

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub mod blocks;
pub mod device;
#[cfg(feature = "glsl")]
pub mod glsl;
#[cfg(feature = "glsl")]
pub mod msl;
pub mod readback;
#[cfg(target_os = "linux")]
pub mod share;
pub mod target;

pub use blocks::Blocks;
pub use device::{DeviceError, Gpu};
pub use target::{Target, TargetPool, working_format};

#[cfg(target_os = "macos")]
pub mod bridge_out;

/// Runs `f` inside an Objective-C autorelease pool on macOS so temporary Metal
/// objects created on worker threads are released immediately instead of leaking
/// into the thread's missing/outer pool.
pub fn autoreleasepool<R>(f: impl FnOnce() -> R) -> R {
    #[cfg(target_os = "macos")]
    {
        objc2::rc::autoreleasepool(|_| f())
    }
    #[cfg(not(target_os = "macos"))]
    {
        f()
    }
}
