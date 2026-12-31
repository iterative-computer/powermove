//! The denoiser of what the path tracer draws, on the renderer's own buffers.
//! On a Mac it is ours, on Metal; elsewhere it is Open Image Denoise, whose
//! networks and weights ours are. Both answer the same calls.
use std::ffi::c_void;

pub(crate) type Device = *mut c_void;
pub(crate) type Filter = *mut c_void;
pub(crate) type Buffer = *mut c_void;
pub(crate) type Monitor = unsafe extern "C" fn(*mut c_void, f64) -> bool;

#[cfg(target_os = "macos")]
mod metal;
#[cfg(target_os = "macos")]
pub(crate) use metal::*;
#[cfg(not(target_os = "macos"))]
mod portable;
#[cfg(not(target_os = "macos"))]
pub(crate) use portable::*;

/// What a filter does with its images.
#[derive(Clone, Copy)]
pub(crate) enum Work {
    /// Beauty, with guides that are clean if `true`.
    Beauty(bool),
    /// An albedo or normal guide by itself, or a light map.
    Alone,
}

/// Quality: 4 fast, 5 balanced, 6 high. `max_memory_mb` only reaches Open Image Denoise.
pub(crate) unsafe fn commit(filter: Filter, work: Work, quality: i32, max_memory_mb: Option<i32>) {
    let (hdr, clean) = match work {
        Work::Beauty(clean) => (true, clean),
        Work::Alone => (false, false),
    };
    unsafe { studioCommitDenoise(filter, hdr, clean, quality, f32::NAN, max_memory_mb.unwrap_or(-1)) };
}
