//! The transport's feed where the interface is drawn by GPUI: one small view
//! under the panels (the picture and its box) and one over them (playhead,
//! timecode, meters), which alone redraw while playing.
use super::*;
use gpui::Entity;

pub(crate) fn styled_timecode_slot(t: &pm_design::Tokens, size: f32, _weight: f32) -> Slot {
    Slot {
        // Eight figures and three colons of Inter.
        w: (size * 5.9).ceil() + t.metrics.border,
        h: (size * t.typography.dense_leading).ceil(),
    }
}

/// A `width` pt outline just outside the composition frame, shown only when
/// the comp cannot be told from the surround.
#[derive(Default)]
pub struct FrameOutline;
impl FrameOutline {
    pub fn show(&mut self, _host: &pm_shell::Host, _visible: bool, _color: u32, _width: f32) {}
}

pub fn install(_entity: &Entity<Controller>, _cx: &mut App) {}
