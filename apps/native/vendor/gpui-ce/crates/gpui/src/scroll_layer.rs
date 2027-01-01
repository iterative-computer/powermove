//! Powermove P-SCROLL-LAYER: a scroll step that changes only the offset
//! repaints at the new offset without rendering or laying out the view again.
//!
//! A scrolling div that declares its content independent of the offset
//! ([`crate::InteractiveElement::scroll_layer`]) records what its children
//! drew, at the offset they were drawn at, beyond its own edges by about its
//! size each way along the axes it scrolls. A wheel step that stays inside
//! that recording moves the offset and asks for a frame without notifying the
//! view: the view's cached frame is reused, and its recorded content is
//! replayed shifted to the new offset and clipped to the div again (the scene
//! and the hitboxes, so hover and clicks land on what is drawn). A step past
//! the recording, a focused text input, a deferred draw or a transformed
//! glyph inside it, or the gesture ending notifies the view as before, which
//! records the content again.
use crate::{
    Bounds, ContentMask, Edges, EntityId, Hitbox, Pixels, Point, ScaledPixels, point,
    scene::{PaintOperation, Primitive, TransformationMatrix},
};
use std::{cell::RefCell, ops::Range, rc::Rc};

/// A layer's key: the address of its div's offset cell, which lives as long
/// as the div's element state.
pub(crate) type ScrollLayerKey = usize;

pub(crate) fn key(offset: &Rc<RefCell<Point<Pixels>>>) -> ScrollLayerKey {
    Rc::as_ptr(offset) as usize
}


/// Off with `PM_SCROLL_LAYER=0` (a measurement: every step renders the view
/// and truncations are shaped each time, as before the layer).
pub(crate) fn enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("PM_SCROLL_LAYER").is_none_or(|v| v != "0"))
}

/// Recorded this many frames in a row with no step between, a layer rests
/// (its div draws as a plain scroller) for `REST` frames.
pub(crate) const IDLE_RECORDS: u32 = 3;
pub(crate) const REST: u64 = 60;

/// How far past its edges a layer records, in its own sizes.
pub(crate) const REACH: f32 = 1.0;

/// How long after the last offset-only step the view draws again in full
/// (hover, accessibility and text input positions follow the content then).
pub(crate) const SETTLE: std::time::Duration = std::time::Duration::from_millis(150);

/// A layer whose div fades its content at the scroll edges it can still
/// scroll past: the masks its clip is made from, so a step that reaches or
/// leaves an edge moves the fades instead of drawing the view again.
#[derive(Clone)]
pub(crate) struct EdgeFades {
    /// The layer it is for.
    pub key: ScrollLayerKey,
    /// The clip the div is drawn in (its ancestors').
    pub parent: ContentMask<Pixels>,
    /// The div's own overflow clip, without the edge fades.
    pub own: ContentMask<Pixels>,
    /// How far the fade at an edge reaches.
    pub fade: Pixels,
}

/// Whether content lies past the top and the bottom edge at `offset`.
pub(crate) fn vertical_edges(offset: Pixels, maximum: Pixels) -> (bool, bool) {
    (
        maximum > crate::px(1.) && -offset > crate::px(1.),
        maximum > crate::px(1.) && maximum + offset > crate::px(1.),
    )
}

pub(crate) struct ScrollLayer {
    /// The view whose cached frame holds the layer.
    pub view: EntityId,
    pub offset: Rc<RefCell<Point<Pixels>>>,
    /// The offset the content was drawn at.
    pub recorded: Point<Pixels>,
    /// How far the offset may move from `recorded` and stay inside the recording.
    pub reach: Point<Pixels>,
    /// The least and most offset (both axes; the offset is zero or negative).
    pub max: Point<Pixels>,
    /// The div's own clip, where the content shows.
    pub clip: ContentMask<Pixels>,
    /// How `clip` follows the edges, for a div that fades at them.
    pub edges: Option<EdgeFades>,
    /// The element offset of the div's content less its scroll offset, as
    /// recorded: a plain draw places the content at this plus the offset,
    /// snapped to device pixels (`Window::layout_bounds`).
    pub base: Point<Pixels>,
    /// Where the content was recorded: the clip then, grown by the reach.
    pub drawn: Bounds<Pixels>,
    /// The content as drawn, clipped only to the recording's reach.
    pub ops: Vec<PaintOperation>,
    pub hitboxes: Vec<Hitbox>,
    /// Where the layer's hitboxes sit in the frame last drawn.
    pub hitbox_range: Range<usize>,
    /// False when something inside can't be shifted (see the module docs).
    pub shiftable: bool,
    /// What made it unshiftable, for the draw trace.
    pub why: &'static str,
    /// The frame that last drew the layer.
    pub frame: u64,
    /// Bumped by every offset-only step; the settle timer acts only on the last.
    pub generation: u64,
    /// `generation` when last recorded, and how many frames in a row it was
    /// recorded with no step between: a layer its view draws again anyway
    /// (a panel that redraws while it scrolls) only pays for recording.
    pub recorded_at: u64,
    pub idle_records: u32,
    /// Offset and scale factor last replayed into the rendered scene.
    pub replayed: Option<(Point<Pixels>, f32)>,
    /// Offset last replayed into the rendered hitboxes.
    pub replayed_hitboxes: Option<Point<Pixels>>,
}

impl ScrollLayer {
    /// The offset now, clamped to the layer's extent.
    pub fn current(&self) -> Point<Pixels> {
        *self.offset.borrow()
    }

    /// The clip at the current offset: the edge fades where content lies
    /// past an edge, as the div draws them. False when the edges changed
    /// and the layer cannot follow them.
    pub fn fit_edges(&mut self, changed: bool) -> bool {
        let Some(edges) = &self.edges else {
            return !changed;
        };
        let (top, bottom) = vertical_edges(self.current().y, self.max.y);
        let mut own = edges.own.clone();
        if top {
            own.fade_out.top = edges.fade;
        }
        if bottom {
            own.fade_out.bottom = edges.fade;
        }
        self.clip = own.intersect(&edges.parent);
        true
    }

    /// How far the content moved since it was recorded, in device pixels:
    /// exactly as far as a plain draw at the current offset places it from
    /// where it was recorded (each snaps its whole element offset to device
    /// pixels), so a fractional step replays what a full draw draws.
    fn moved(&self, scale_factor: f32) -> Point<ScaledPixels> {
        let at = |o: Pixels, base: Pixels| {
            crate::util::round_to_device_pixel((base + o).0, scale_factor)
        };
        point(
            ScaledPixels(at(self.current().x, self.base.x) - at(self.recorded.x, self.base.x)),
            ScaledPixels(at(self.current().y, self.base.y) - at(self.recorded.y, self.base.y)),
        )
    }

    /// Whether `offset` keeps the visible content inside the recording.
    pub fn covers(&self, offset: Point<Pixels>) -> bool {
        (offset.x - self.recorded.x).abs() <= self.reach.x
            && (offset.y - self.recorded.y).abs() <= self.reach.y
    }

    /// A moved view's layer ([`crate::ViewElement::moves`]) shown at `bounds`
    /// under `clip`: false when that shows something past the recording.
    pub fn move_to(&mut self, bounds: Bounds<Pixels>, clip: ContentMask<Pixels>) -> bool {
        let shown = clip.bounds.intersect(&bounds);
        let then = Bounds::new(shown.origin - (bounds.origin - self.recorded), shown.size);
        let covered = shown.is_empty()
            || (then.left() >= self.drawn.left()
                && then.top() >= self.drawn.top()
                && then.right() <= self.drawn.right()
                && then.bottom() <= self.drawn.bottom());
        if !self.shiftable || !covered {
            return false;
        }
        *self.offset.borrow_mut() = bounds.origin;
        self.clip = clip;
        // The clip can change where the place does not.
        self.replayed = None;
        self.replayed_hitboxes = None;
        self.generation += 1;
        true
    }

    /// The recorded hitboxes shifted to the current offset and clipped.
    pub fn shifted_hitboxes(&self, scale_factor: f32) -> impl Iterator<Item = Hitbox> + '_ {
        let moved = self.moved(scale_factor);
        let delta = point(
            crate::px(moved.x.0 / scale_factor),
            crate::px(moved.y.0 / scale_factor),
        );
        self.hitboxes.iter().map(move |hitbox| {
            let mut hitbox = hitbox.clone();
            hitbox.bounds.origin += delta;
            if let Some(fragments) = &hitbox.fragments {
                hitbox.fragments = Some(
                    fragments
                        .iter()
                        .map(|b| Bounds::new(b.origin + delta, b.size))
                        .collect(),
                );
            }
            hitbox.content_mask.bounds.origin += delta;
            hitbox.content_mask.shape.origin += delta;
            hitbox.content_mask = hitbox.content_mask.intersect(&self.clip);
            hitbox
        })
    }

    /// Inserts the recorded content directly into `scene`, shifted to the
    /// current offset and clipped to the div, culling off-screen primitives
    /// before cloning or shifting their geometry.
    pub fn replay_into(&self, scene: &mut crate::Scene, scale_factor: f32) {
        let delta = self.moved(scale_factor);
        // Covered to device pixels as a full draw covers a content mask
        // (`Window::snapped_content_mask`).
        let mut clip = self.clip.scale(scale_factor);
        let b = self.clip.bounds;
        clip.bounds = Bounds::from_corners(
            point(
                ScaledPixels(crate::util::floor_to_device_pixel(b.left().0, scale_factor)),
                ScaledPixels(crate::util::floor_to_device_pixel(b.top().0, scale_factor)),
            ),
            point(
                ScaledPixels(crate::util::ceil_to_device_pixel(b.right().0, scale_factor)),
                ScaledPixels(crate::util::ceil_to_device_pixel(b.bottom().0, scale_factor)),
            ),
        );
        let zero_delta = delta.x == ScaledPixels(0.0) && delta.y == ScaledPixels(0.0);
        for op in &self.ops {
            match op {
                // An opacity group spans the window, not its content (the
                // viewport, `Window::with_element_opacity`): a plain draw
                // places it there at any offset. Moved with the content it cut
                // off what it groups by the step (a missing-media tile's tint
                // drew from partway down its tile).
                PaintOperation::Primitive(boundary @ Primitive::FilterBoundary(b))
                    if b.filters.is_empty() =>
                {
                    scene.insert_primitive(boundary.clone());
                }
                PaintOperation::Primitive(primitive) => {
                    if !matches!(primitive, Primitive::FilterBoundary(_)) {
                        let bounds = primitive.bounds();
                        let mask = primitive.content_mask().bounds;
                        let visible = if zero_delta {
                            bounds.intersect(&mask).intersect(&clip.bounds)
                        } else {
                            Bounds::new(bounds.origin + delta, bounds.size)
                                .intersect(&Bounds::new(mask.origin + delta, mask.size))
                                .intersect(&clip.bounds)
                        };
                        if visible.is_empty() {
                            continue;
                        }
                    }
                    let mut primitive = primitive.clone();
                    if !zero_delta {
                        shift(&mut primitive, delta);
                    }
                    clip_to(&mut primitive, &clip);
                    scene.insert_primitive(primitive);
                }
                PaintOperation::Live(quad, fill) => {
                    let mut quad = *quad;
                    shift_bounds(&mut quad.bounds, delta);
                    shift_mask(&mut quad.content_mask, delta);
                    quad.content_mask = intersect(&quad.content_mask, &clip);
                    scene.insert_live_quad(quad, fill.clone());
                }
                PaintOperation::StartLayer(bounds) => {
                    let shifted = if zero_delta {
                        *bounds
                    } else {
                        Bounds::new(bounds.origin + delta, bounds.size)
                    };
                    scene.push_layer(shifted.intersect(&clip.bounds));
                }
                PaintOperation::EndLayer => scene.pop_layer(),
                // A nested layer's content was recorded into this one at its own
                // offset; the markers carry no content.
                PaintOperation::ScrollLayerStart(_) | PaintOperation::ScrollLayerEnd => {}
            }
        }
    }
}

/// Whether a primitive can be shifted by moving its bounds (a glyph drawn
/// with a rotation carries its own placement).
pub(crate) fn shiftable(op: &PaintOperation) -> bool {
    match op {
        PaintOperation::Primitive(Primitive::MonochromeSprite(s)) => {
            s.transformation == TransformationMatrix::unit()
        }
        PaintOperation::Primitive(Primitive::SubpixelSprite(s)) => {
            s.transformation == TransformationMatrix::unit()
        }
        _ => true,
    }
}

pub(crate) fn shift_bounds(bounds: &mut Bounds<ScaledPixels>, delta: Point<ScaledPixels>) {
    bounds.origin.x += delta.x;
    bounds.origin.y += delta.y;
}

/// A recorded clip moves with what it clips: its rectangle and its rounded
/// shape (PM-710 review: a rounded thumbnail kept its shape at the recorded
/// place and was sliced or hidden after a replayed step).
pub(crate) fn shift_mask(mask: &mut ContentMask<ScaledPixels>, delta: Point<ScaledPixels>) {
    shift_bounds(&mut mask.bounds, delta);
    shift_bounds(&mut mask.shape, delta);
}

fn shift(primitive: &mut Primitive, delta: Point<ScaledPixels>) {
    match primitive {
        Primitive::Shadow(s) => {
            shift_bounds(&mut s.bounds, delta);
            shift_bounds(&mut s.element_bounds, delta);
            shift_mask(&mut s.content_mask, delta);
        }
        Primitive::Quad(q) => {
            shift_bounds(&mut q.bounds, delta);
            shift_mask(&mut q.content_mask, delta);
        }
        Primitive::Path(p) => {
            shift_bounds(&mut p.bounds, delta);
            shift_mask(&mut p.content_mask, delta);
            for v in &mut p.vertices {
                v.xy_position.x += delta.x;
                v.xy_position.y += delta.y;
                shift_mask(&mut v.content_mask, delta);
            }
        }
        Primitive::Underline(u) => {
            shift_bounds(&mut u.bounds, delta);
            shift_mask(&mut u.content_mask, delta);
        }
        Primitive::MonochromeSprite(s) => {
            shift_bounds(&mut s.bounds, delta);
            shift_mask(&mut s.content_mask, delta);
        }
        Primitive::SubpixelSprite(s) => {
            shift_bounds(&mut s.bounds, delta);
            shift_mask(&mut s.content_mask, delta);
        }
        Primitive::PolychromeSprite(s) => {
            shift_bounds(&mut s.bounds, delta);
            shift_mask(&mut s.content_mask, delta);
        }
        Primitive::Surface(s) => {
            shift_bounds(&mut s.bounds, delta);
            shift_mask(&mut s.content_mask, delta);
        }
        Primitive::BackdropFilter(f) => {
            shift_bounds(&mut f.bounds, delta);
            shift_mask(&mut f.content_mask, delta);
        }
        Primitive::FilterBoundary(b) => {
            shift_bounds(&mut b.bounds, delta);
            shift_mask(&mut b.content_mask, delta);
        }
    }
}

fn clip_to(primitive: &mut Primitive, clip: &ContentMask<ScaledPixels>) {
    let mask = match primitive {
        Primitive::Shadow(s) => &mut s.content_mask,
        Primitive::Quad(q) => &mut q.content_mask,
        Primitive::Path(p) => {
            for v in &mut p.vertices {
                v.content_mask = intersect(&v.content_mask, clip);
            }
            &mut p.content_mask
        }
        Primitive::Underline(u) => &mut u.content_mask,
        Primitive::MonochromeSprite(s) => &mut s.content_mask,
        Primitive::SubpixelSprite(s) => &mut s.content_mask,
        Primitive::PolychromeSprite(s) => &mut s.content_mask,
        Primitive::Surface(s) => &mut s.content_mask,
        Primitive::BackdropFilter(f) => &mut f.content_mask,
        Primitive::FilterBoundary(b) => &mut b.content_mask,
    };
    *mask = intersect(mask, clip);
}

/// [`ContentMask::intersect`] in device pixels: each edge keeps the fade of
/// the mask that clips there.
pub(crate) fn intersect(
    a: &ContentMask<ScaledPixels>,
    b: &ContentMask<ScaledPixels>,
) -> ContentMask<ScaledPixels> {
    let fade = |a_edge: f32, b_edge: f32, a_fade, b_fade, a_closer: fn(f32, f32) -> bool| {
        if a_closer(a_edge, b_edge) {
            a_fade
        } else if a_closer(b_edge, a_edge) {
            b_fade
        } else if a_fade > b_fade {
            a_fade
        } else {
            b_fade
        }
    };
    let (ab, bb) = (&a.bounds, &b.bounds);
    // `b` is the clip the recording shows through, `a` a recorded mask inside it.
    // As a plain draw chooses: the element's own mask within its parent's
    // (`ContentMask::intersect`), so a rounded thumbnail partly outside a
    // rounded viewport keeps its own corners (PM-710 review).
    let (shape, corner_radii, corner_smoothing) = a.shape_within(b);
    ContentMask {
        bounds: ab.intersect(bb),
        shape,
        corner_radii,
        corner_smoothing,
        fade_out: Edges {
            top: fade(ab.top().0, bb.top().0, a.fade_out.top, b.fade_out.top, |x, y| x > y),
            right: fade(ab.right().0, bb.right().0, a.fade_out.right, b.fade_out.right, |x, y| x < y),
            bottom: fade(ab.bottom().0, bb.bottom().0, a.fade_out.bottom, b.fade_out.bottom, |x, y| x < y),
            left: fade(ab.left().0, bb.left().0, a.fade_out.left, b.fade_out.left, |x, y| x > y),
        },
        ..Default::default()
    }
}

/// The recording's mask: the div's clip grown by its reach along the axes it
/// scrolls, without the clip's fades (they apply when the content is shown).
pub(crate) fn recording_mask(clip: &ContentMask<Pixels>, reach: Point<Pixels>) -> ContentMask<Pixels> {
    let b = clip.bounds;
    ContentMask {
        bounds: Bounds::from_corners(
            Point::new(b.left() - reach.x, b.top() - reach.y),
            Point::new(b.right() + reach.x, b.bottom() + reach.y),
        ),
        fade_out: Edges::default(),
        ..Default::default()
    }
}
