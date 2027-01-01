//! Where the viewer's picture stands: its slot in the window and, zoomed, the
//! part of the picture the slot shows.
use super::{Host, zoom_limit};
use crate::layout::Rect;

/// The viewer's slot and the picture in it. Every edge is on a whole pixel of
/// the screen, so the picture is shown as it was drawn.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewerPlace {
    /// In the window's points.
    pub slot: Rect,
    /// In the slot, in points, counting down.
    pub picture: Rect,
    /// How many pixels the picture has there.
    pub pixels: [u32; 2],
    /// The part of the zoomed picture this is, when not all of it:
    /// `[x, y, whole width, whole height]` in pixels.
    pub crop: Option<[u32; 4]>,
    /// The slot's bottom-left and bottom-right corners.
    pub corners: [f64; 2],
}
/// The picture along one side of the slot, all in pixels: where it begins in
/// the slot, how long it is, and how much of it comes before. A picture moved
/// wholly out keeps a pixel at its nearest edge, so that there always is one.
fn along(slot: f64, whole: f64, pan: f64) -> (f64, f64, f64) {
    let start = ((slot - whole) / 2. + pan).round();
    let end = start + whole;
    let (mut from, mut to) = (0f64.clamp(start, end), slot.clamp(start, end));
    if to - from < 1. {
        if from + 1. <= end { to = from + 1. } else { from = to - 1. }
    }
    (from, to - from, from - start)
}

impl Host {
    pub fn viewer_transform(&mut self, dimensions: [f64; 2], zoom: Option<f64>, pan: [f64; 2]) {
        self.viewer_transform = Some((dimensions, zoom, pan));
        self.place_viewer();
    }
    /// The highest zoom the display can show `dimensions` at.
    pub fn viewer_zoom_limit(&self, dimensions: [f64; 2]) -> f64 {
        zoom_limit(dimensions, f64::from(self.scale.get()))
    }
    /// Where the picture stands on a screen of `scale` pixels a point. None
    /// while the viewer doesn't show.
    pub fn viewer_place(&self, scale: f64) -> Option<ViewerPlace> {
        let r = self.viewer_rect.get()?;
        let edge = |at: f32| (f64::from(at) * scale).round();
        let (left, top) = (edge(r.x), edge(r.y));
        let slot = [edge(r.x + r.w) - left, edge(r.y + r.h) - top];
        let (whole, pan) = match self.viewer_transform {
            Some((dimensions, zoom, pan)) => {
                let fit = (slot[0] / dimensions[0]).min(slot[1] / dimensions[1]);
                let zoom = zoom.map_or(fit, |zoom| zoom * scale).min(zoom_limit(dimensions, 1.));
                (dimensions.map(|side| (side * zoom).round().max(1.)), pan)
            }
            None => (slot.map(|side| side.max(1.)), [0., 0.]),
        };
        let (x, w, before) = along(slot[0], whole[0], pan[0] * scale);
        let (y, h, above) = along(slot[1], whole[1], pan[1] * scale);
        let points = |pixels: f64| (pixels / scale) as f32;
        // The slot sits a border inside its panel: its corners are the
        // panel's less that.
        let m = &self.tokens.metrics;
        let radius = f64::from((m.panel_radius - m.border).max(0.));
        Some(ViewerPlace {
            slot: Rect { x: points(left), y: points(top), w: points(slot[0]), h: points(slot[1]) },
            picture: Rect { x: points(x), y: points(y), w: points(w), h: points(h) },
            pixels: [w as u32, h as u32],
            crop: ([w, h] != whole).then(|| [before, above, whole[0], whole[1]].map(|side| side as u32)),
            corners: self.viewer_corners.get().map(|on| if on { radius } else { 0. }),
        })
    }
    /// Takes the shape set by `viewer_transform` now, so a picture asked for
    /// next is drawn in it.
    pub fn place_viewer(&mut self) {
        let place = self.viewer_place(f64::from(self.scale.get()));
        self.viewer_crop.set(place.and_then(|place| place.crop));
    }

    // Whoever paints the picture places it with what is over it, in the same
    // frame: there is no older one to hold, cover or hand over.

    pub fn hold_viewer_picture(&mut self) {}
    pub fn viewer_picture_ready(&mut self) -> bool {
        false
    }
    pub fn settle_viewer_picture(&mut self) {}
    pub fn defer_viewer_raster(&mut self, _active: bool) {}
    pub fn place_cached_viewer(&mut self) -> bool {
        self.place_viewer();
        false
    }
    pub fn reveal_viewer_raster(&mut self) {}
    pub fn viewer_covered(&mut self, _covered: bool) {}
    pub fn set_viewer_label(&self, _label: &str) {}
}

#[cfg(test)]
mod tests {
    use super::along;

    #[test]
    fn a_picture_that_fits_is_whole_and_in_the_middle() {
        assert_eq!(along(100., 60., 0.), (20., 60., 0.));
        assert_eq!(along(100., 60., -30.), (0., 50., 10.), "moved past the edge");
    }
    #[test]
    fn a_zoomed_picture_shows_the_part_the_slot_is_over() {
        assert_eq!(along(100., 400., 0.), (0., 100., 150.));
        assert_eq!(along(100., 400., 150.), (0., 100., 0.));
        assert_eq!(along(100., 400., 1000.), (850. - 0., 1., 0.), "one pixel is left");
    }
}
