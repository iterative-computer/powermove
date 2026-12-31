//! The outline painted by GPUI: what a picture shows is kept here and painted
//! with that picture, in the window's own frame.
use super::*;

/// A place, a size and a rectangle of the shared geometry (points).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NSPoint {
    pub x: f64,
    pub y: f64,
}
impl NSPoint {
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NSSize {
    pub width: f64,
    pub height: f64,
}
impl NSSize {
    pub const fn new(width: f64, height: f64) -> Self {
        Self { width, height }
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NSRect {
    pub origin: NSPoint,
    pub size: NSSize,
}
impl NSRect {
    pub const fn new(origin: NSPoint, size: NSSize) -> Self {
        Self { origin, size }
    }
}

/// The lines and marks that belong over the picture on screen.
#[derive(Default)]
pub struct GizmoLayer {
    lines: Vec<OverlayLine>,
    marks: Vec<Mark>,
}
impl GizmoLayer {
    /// Where they stand and how fine the pixels are is asked when they are
    /// painted: the picture under them is placed then too.
    pub fn set(&mut self, lines: &[OverlayLine], marks: &[Mark], _: Placement, _: f64) {
        (self.lines, self.marks) = (lines.to_vec(), marks.to_vec());
    }
    pub fn clear(&mut self) {
        self.lines.clear();
        self.marks.clear();
    }
}
impl Lock {
    /// Main thread: from now on drawings are kept for the viewer's picture.
    pub fn attach(&self) {
        self.0.0.lock().unwrap().layer.get_or_insert_default();
    }
}
