//! From the engine's picture to the screen. On the Mac it goes on a Core
//! Animation layer; on Linux it is handed to the window, which draws it with
//! the rest of its own frame.
use crate::policy::Output;
use crate::trace::Trace;
use pm_protocol::{
    common::{Size, Ticks},
    snapshot::CompatNeed,
};
use pm_render::LayerFailure;
use std::sync::Arc;

#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
pub use mac::*;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::*;

/// A drawn picture, as it is presented.
pub(crate) struct Drawn {
    pub(crate) surface: Arc<Surface>,
    pub(crate) failures: Arc<[LayerFailure]>,
    pub(crate) size: Size,
    /// The whole composition, presented as the output's window of it.
    pub(crate) whole: bool,
    /// Its count in `Engine::draws`, when that engine drew it.
    pub(crate) at: Option<u64>,
    pub(crate) stand_ins: bool,
    pub(crate) compat_late: Vec<CompatNeed>,
    /// The start of the frame.
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    pub(crate) time: Ticks,
}

impl crate::OverlayParams {
    /// Points the pass at a picture of `size`, presented in `output`.
    fn aim(&mut self, size: Size, output: Output) {
        self.reduced = u32::from(size != Size::new(output.width, output.height));
        self.drawable = [output.width as f32, output.height as f32];
        self.canvas = match output.crop {
            Some(c) => [
                c.x as f32,
                c.y as f32,
                c.canvas_width as f32,
                c.canvas_height as f32,
            ],
            None => [0., 0., output.width as f32, output.height as f32],
        };
    }
    /// The engine's frame rather than the display's picture, when they
    /// differ: the SDR delivery clip (mode 3) and the channel view are
    /// presentation only.
    fn unclipped(&self) -> Option<Self> {
        (self.output[0] == 3. || self.channels != 0).then(|| Self {
            output: if self.output[0] == 3. { [0.; 4] } else { self.output },
            channels: 0,
            ..*self
        })
    }
}
#[cfg(test)]
pub(crate) type CompletionHook = Arc<dyn Fn(Ended) + Send + Sync>;

pub struct Submission {
    #[cfg(target_os = "macos")]
    pub drawable: Option<metal::MetalDrawable>,
    pub trace: Arc<std::sync::Mutex<Trace>>,
    #[cfg(target_os = "macos")]
    pub command: metal::CommandBuffer,
    pub surface: Arc<Surface>,
    #[cfg(target_os = "macos")]
    pub readback: Option<metal::Buffer>,
    /// The picture's half floats, there once it is complete.
    #[cfg(target_os = "linux")]
    pub readback: Option<Arc<std::sync::OnceLock<Vec<u8>>>>,
    /// Tests: the presented picture of a capture whose readback skipped the
    /// presentation's SDR clip.
    #[cfg(all(target_os = "macos", test))]
    pub presented: Option<metal::Buffer>,
    #[cfg(target_os = "linux")]
    presented: Arc<std::sync::OnceLock<Vec<u8>>>,
    #[cfg(test)]
    pub before_completed: Option<CompletionHook>,
    pub width: u32,
    pub height: u32,
    /// Layers left out of this frame, with why.
    pub failures: Arc<[LayerFailure]>,
    /// Video drew a nearest decoded frame, or a raster override layer its
    /// nearest answer; the exact one is on its way.
    pub stand_ins: bool,
    /// The override layers drawn from a nearest answer (or not at all).
    pub compat_late: Vec<CompatNeed>,
    #[cfg(target_os = "linux")]
    work: std::sync::Mutex<Option<linux::Work>>,
    #[cfg(target_os = "linux")]
    ended: Arc<(std::sync::Mutex<Option<bool>>, std::sync::Condvar)>,
}
impl Submission {
    pub fn commit(&self) {
        self.submit(None);
    }
    pub fn submit(&self, due: Option<f64>) {
        // Metal's present convenience methods may create autoreleased helpers.
        // Drain these every frame as well as the encoding pool above.
        self.submit_notifying(due, None);
    }
    pub fn pixels(&self) -> Vec<[f64; 3]> {
        self.read_back()
            .chunks_exact(8)
            .map(|p| [0, 2, 4].map(|i| half::f16::from_le_bytes([p[i], p[i + 1]]).to_f64()))
            .collect()
    }
    /// A hash of the picture read back, as stored (half floats, alpha
    /// included) with its size: equal hashes are equal pictures.
    pub fn picture_hash(&self) -> u64 {
        crate::render::picture_hash(self.width, self.height, self.read_back())
    }
}
/// Time on the card excludes the wait for earlier frames in the queue.
fn piece_time(trace: Arc<std::sync::Mutex<Trace>>, submitted: f64) -> impl Fn(f64, f64) {
    move |free, done| {
        trace.lock().unwrap().render_gpu_pieces_ms +=
            ((done - submitted.max(free)) * 1e3).max(0.);
    }
}

fn frame_time(trace: Option<Arc<std::sync::Mutex<Trace>>>) -> impl Fn(f64, f64) {
    move |free, done| {
        if let Some(trace) = &trace {
            let mut t = trace.lock().unwrap();
            let ms = ((done - t.render_submitted.max(free)) * 1e3).max(0.);
            t.render_gpu_ms = Some(t.render_gpu_pieces_ms + ms);
        }
    }
}

/// Delays every completion (tests: the card's own handler running late under
/// load).
#[cfg(test)]
pub(crate) static LATE_COMPLETION_MS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
