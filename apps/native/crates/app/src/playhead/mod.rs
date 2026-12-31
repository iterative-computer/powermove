//! The timeline playhead's CALayers, driven by the display link (S3: no GPUI
//! repaint while playing): pm-design's `playhead` (v1's accent hairline with
//! a `panel` halo so it reads over strips of any hue, under a pin resting on
//! the foot of the ruler, as the paused timeline draws it).
#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
pub(crate) use mac::*;
#[cfg(not(target_os = "macos"))]
mod drawn;
#[cfg(not(target_os = "macos"))]
pub(crate) use drawn::*;

type Rect = gpui::Bounds<gpui::Pixels>;

pub(crate) struct EasingOverlay {
    pub popup: Rect,
    pub button: Option<Rect>,
    pub line: Option<Rect>,
}

