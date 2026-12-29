//! The live picture inside a custom interface.
//!
//! The composition is drawn by the engine into a Metal layer beneath the
//! window's content. `<Viewer>` (powermove/components) marks where an
//! extension panel wants it: the first one laid out in a frame claims the
//! picture, the layer is placed there, and what the panel painted behind the
//! composition is erased so the layer shows; around it the panel's own
//! background stays. Playback, quality, colour and hit
//! testing are the built-in viewer's; only the place is the panel's.
use crate::{
    session::Controller,
    v4_view::{Natives, SurfaceView},
};
use gpui::{prelude::*, *};
use pm_shell::layout::Rect;
use serde_json::Value;

/// The `<canvas surface>` that stands for the picture.
pub(crate) const SURFACE: &str = "viewer.picture";

/// How a slot shows the composition at Fit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Look {
    /// Room left around the composition, in points.
    pub inset: f32,
    /// The composition covers the whole slot, cropped, instead of fitting in.
    pub cover: bool,
    /// The picture alone: no selection outline, handles or 3D markers.
    pub bare: bool,
}
impl Look {
    pub fn read(metadata: Option<&Value>) -> Self {
        let read = |key: &str| metadata.and_then(|m| m.get(key));
        Self {
            inset: read("inset")
                .and_then(Value::as_f64)
                .filter(|inset| inset.is_finite())
                .map_or(0., |inset| inset.clamp(0., 400.) as f32),
            cover: read("fit").and_then(Value::as_str) == Some("cover"),
            bare: read("tools").and_then(Value::as_bool) == Some(false),
        }
    }
}

/// `bounds` on whole device pixels, as the erased area is: a layer half a
/// pixel off would show a seam beside it.
fn snapped(bounds: Bounds<Pixels>, scale: f32) -> Rect {
    let snap = |v: Pixels| (f32::from(v) * scale).round() / scale;
    let (x, y) = (snap(bounds.left()), snap(bounds.top()));
    Rect { x, y, w: snap(bounds.right()) - x, h: snap(bounds.bottom()) - y }
}

/// The part of `slot` the composition covers, `shown` points large and `pan`
/// from its middle. `None` where it is panned out of sight.
fn covered(slot: Rect, shown: [f64; 2], pan: [f64; 2]) -> Option<Rect> {
    let axis = |start: f32, length: f32, shown: f64, pan: f64| {
        let first = start + (length - shown as f32) / 2. + pan as f32;
        let (from, to) = (first.max(start), (first + shown as f32).min(start + length));
        (to > from).then_some((from, to - from))
    };
    let (x, w) = axis(slot.x, slot.w, shown[0], pan[0])?;
    let (y, h) = axis(slot.y, slot.h, shown[1], pan[1])?;
    Some(Rect { x, y, w, h })
}

/// The slot: claims the picture as it is laid out, and clears the area the
/// composition covers when it has it.
pub(crate) fn element(
    natives: &Natives,
    owner: WeakEntity<SurfaceView>,
    look: Look,
    corners: Corners<Pixels>,
    smoothing: f32,
) -> AnyElement {
    let controller = natives.gain_preview.borrow().clone();
    let holder = natives.picture.clone();
    canvas(
        move |bounds, window, cx| {
            let place = snapped(bounds, window.scale_factor());
            let claimed = controller.and_then(|controller| controller.upgrade()).and_then(|controller| {
                controller.update(cx, |v, cx| v.claim_picture(place, look, window, cx))
            });
            // The handles over the picture come with the next frame.
            let id = owner.entity_id();
            let holds = claimed.is_some();
            if holds != (holder.get() == Some(id)) {
                holder.set(holds.then_some(id));
                cx.defer(move |cx| {
                    let _ = owner.update(cx, |_, cx| cx.notify());
                });
            }
            claimed.flatten()
        },
        move |_, picture, window, _| {
            if let Some(r) = picture {
                let bounds = Bounds::new(point(px(r.x), px(r.y)), size(px(r.w), px(r.h)));
                window.erase_quad(bounds, corners, smoothing);
            }
        },
    )
    .absolute()
    .inset_0()
    .into_any_element()
}

impl Controller {
    /// Gives the picture to a slot at `place` for this frame. The built-in
    /// viewer keeps it while it shows, then the first slot laid out has it.
    /// Returns where the composition is seen, `None` inside when it is not.
    fn claim_picture(
        &mut self,
        place: Rect,
        look: Look,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Option<Rect>> {
        if place.w < 1. || place.h < 1. || self.builtins.viewer_place.is_some() {
            return None;
        }
        {
            let host = self.host.borrow();
            if host.picture_slot.get().is_some() {
                return None;
            }
            host.picture_slot.set(Some(place));
        }
        self.place_picture(place, Some(look), window, cx);
        let scale = self.view.scale.get();
        Some(covered(place, self.dimensions.map(|v| v * scale), self.view.shown_pan()))
    }
}

#[cfg(test)]
mod tests {
    // By name: gpui's own `test` attribute must not shadow Rust's.
    use super::{covered, snapped, Look};
    use gpui::{point, px, size, Bounds};
    use pm_shell::layout::Rect;
    use serde_json::{json, Value};

    #[test]
    fn a_slot_reads_its_look_and_bounds_what_an_extension_sends() {
        let look = |v: Value| Look::read(Some(&v));
        assert_eq!(Look::read(None), Look { inset: 0., cover: false, bare: false });
        assert_eq!(look(json!({"fit": "cover", "inset": 24})), Look { inset: 24., cover: true, bare: false });
        assert_eq!(look(json!({"fit": "contain", "inset": -9})), Look { inset: 0., cover: false, bare: false });
        assert!(look(json!({"tools": false})).bare && !look(json!({"tools": "off"})).bare);
        assert_eq!(look(json!({"inset": 1e9})).inset, 400.);
        assert_eq!(look(json!({"inset": "wide"})).inset, 0.);
    }

    #[test]
    fn only_the_composition_is_cleared_of_the_panel() {
        let slot = Rect { x: 100., y: 50., w: 400., h: 400. };
        // Fitted: the panel's background stays above and below.
        assert_eq!(covered(slot, [400., 225.], [0., 0.]), Some(Rect { x: 100., y: 137.5, w: 400., h: 225. }));
        // Zoomed in: never past the slot.
        assert_eq!(covered(slot, [1600., 900.], [30., -20.]), Some(slot));
        assert_eq!(covered(slot, [200., 200.], [150., 0.]), Some(Rect { x: 350., y: 150., w: 150., h: 200. }));
        assert_eq!(covered(slot, [200., 200.], [900., 0.]), None);
    }

    #[test]
    fn a_slot_stands_on_device_pixels() {
        let bounds = Bounds::new(point(px(10.3), px(20.6)), size(px(100.5), px(50.2)));
        assert_eq!(snapped(bounds, 2.), Rect { x: 10.5, y: 20.5, w: 100.5, h: 50.5 });
        assert_eq!(snapped(bounds, 1.), Rect { x: 10., y: 21., w: 101., h: 50. });
    }
}
