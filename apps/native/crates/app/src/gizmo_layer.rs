//! The viewer's on-canvas outline and handles as Core Animation shape
//! layers over the picture. Each drawing names the document revision it
//! shows and goes on screen with the first picture of that revision, in the
//! transaction that presents it ([`Lock`]): a dragged layer and its box move
//! as one, never the box first. Guides and safe areas stay in the engine's
//! overlay.
use objc2::{msg_send, rc::Retained, runtime::AnyObject};
use std::{
    collections::VecDeque,
    sync::{Arc, Condvar, Mutex, Weak},
    time::Instant,
};
use objc2_core_graphics::{CGColor, CGColorSpace, CGMutablePath};
use objc2_foundation::{NSPoint, NSRect, NSSize, ns_string};
use objc2_quartz_core::{CALayer, CAShapeLayer, CATransaction};
use pm_engine_service::OverlayLine;

/// Where the lines go: the composition's rectangle in the viewer view's
/// coordinates (points, top-left origin), and that view's size.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
    /// The composition's top-left corner and size in the viewer view (pt).
    pub origin: [f64; 2],
    pub size: [f64; 2],
    /// The viewer view's size (pt): its layer is y-up.
    pub view: [f64; 2],
}

/// What a mark is: a square or a circle `size` points across, or a stroke
/// to another place in the composition.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shape {
    Square,
    Circle,
    /// A stroke to here (the composition's unit square), `width` points wide.
    To([f32; 2]),
    /// A white Shape tool preview stroke blended against the viewer.
    InvertTo([f32; 2]),
    /// A solid arrow tip at `at`, `size` points long, pointing along this
    /// direction on screen (x right, y down): a 3D Move axis's tip.
    Arrow([f32; 2]),
    /// A square turned by this many radians on screen (x right, y down),
    /// its corners rounded by the second value (points): a transform handle
    /// that follows its box's rotation.
    Turned(f32, f32),
}
/// A mark of the gizmo that keeps its size on screen whatever the zoom
/// (viewer-chrome.md): a handle, the rotation knob, the anchor's rings, the
/// box's keyline. `at` is in the composition's unit square, as lines are.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mark {
    pub shape: Shape,
    pub at: [f32; 2],
    /// Across (a square's side, a circle's diameter), in points.
    pub size: f32,
    pub fill: Option<[f32; 4]>,
    pub stroke: Option<[f32; 4]>,
    pub width: f32,
    /// Drawn under the lines (a keyline), else over them.
    pub under: bool,
    /// A soft dark halo around the mark, so a light mark reads on white
    /// footage without a heavy border.
    pub halo: Option<Halo>,
}
/// A soft black shadow round a mark, dropped `offset` points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Halo {
    pub opacity: f32,
    /// Blur radius, points.
    pub radius: f32,
    /// How far the shadow falls below the mark on screen, points.
    pub offset: f32,
}
/// The lines grouped by colour, in the viewer view's y-up layer points.
pub fn segments(lines: &[OverlayLine], at: Placement) -> Vec<([f32; 4], Vec<[f64; 4]>)> {
    let mut groups: Vec<([f32; 4], Vec<[f64; 4]>)> = vec![];
    for line in lines {
        let [x0, y0, x1, y1] = line.ends.map(f64::from);
        let point = |x: f64, y: f64| {
            (
                at.origin[0] + x * at.size[0],
                at.view[1] - (at.origin[1] + y * at.size[1]),
            )
        };
        let (a, b) = (point(x0, y0), point(x1, y1));
        if ![a.0, a.1, b.0, b.1].iter().all(|v| v.is_finite()) {
            continue;
        }
        let segment = [a.0, a.1, b.0, b.1];
        match groups.iter_mut().find(|(c, _)| *c == line.color) {
            Some((_, s)) => s.push(segment),
            None => groups.push((line.color, vec![segment])),
        }
    }
    groups
}

/// One piece of a shape layer's path, in the viewer view's y-up points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Draw {
    Rect(NSRect),
    Ellipse(NSRect),
    Line([f64; 4]),
    /// A closed triangle: three points.
    Triangle([f64; 6]),
    /// A closed quadrilateral: four points.
    Quad([f64; 8]),
    /// A quadrilateral with its corners rounded by the last value.
    RoundQuad([f64; 8], f64),
}
/// `c` (points) moved onto the device-pixel grid so a stroke `width` points
/// wide centred on it covers whole pixels: crisp at any backing scale.
pub fn snap(c: f64, width: f64, scale: f64) -> f64 {
    let pixels = (stroke_width(width, scale) * scale).round().max(1.);
    if pixels as i64 % 2 == 1 {
        ((c * scale).floor() + 0.5) / scale
    } else {
        (c * scale).round() / scale
    }
}
/// A stroke `width` points wide; 0 is one device pixel (a hairline: 0.5 pt
/// on Retina).
pub fn stroke_width(width: f64, scale: f64) -> f64 {
    if width > 0. { width } else { 1. / scale }
}
/// A segment that is level or plumb on screen lands on whole pixels.
fn snap_line([x0, y0, x1, y1]: [f64; 4], width: f64, scale: f64) -> [f64; 4] {
    if (y0 - y1).abs() < 1e-6 {
        let y = snap(y0, width, scale);
        [x0, y, x1, y]
    } else if (x0 - x1).abs() < 1e-6 {
        let x = snap(x0, width, scale);
        [x, y0, x, y1]
    } else {
        [x0, y0, x1, y1]
    }
}
/// What the gizmo layer draws, as shape layers bottom to top: keylines under
/// the lines, the lines (1 pt, grouped by colour), then the marks over them.
/// Level and plumb strokes and every square or circle land on the backing
/// store's pixel grid (`scale` pixels per point), so the box is a crisp
/// hairline at any viewer zoom.
pub fn drawing(
    lines: &[OverlayLine],
    marks: &[Mark],
    at: Placement,
    scale: f64,
) -> Vec<(Look, Vec<Draw>)> {
    let scale = if scale.is_finite() && scale > 0. {
        scale
    } else {
        1.
    };
    let mut groups: Vec<(Look, Vec<Draw>)> = vec![];
    fn push(groups: &mut Vec<(Look, Vec<Draw>)>, look: Look, draw: Draw) {
        match groups.iter_mut().find(|(l, _)| *l == look) {
            Some((_, draws)) => draws.push(draw),
            None => groups.push((look, vec![draw])),
        }
    }
    let place = |p: [f32; 2]| {
        (
            at.origin[0] + f64::from(p[0]) * at.size[0],
            at.view[1] - (at.origin[1] + f64::from(p[1]) * at.size[1]),
        )
    };
    let add = |under: bool, groups: &mut Vec<(Look, Vec<Draw>)>| {
        for mark in marks.iter().filter(|m| m.under == under) {
            let (x, y) = place(mark.at);
            if !(x.is_finite() && y.is_finite()) {
                continue;
            }
            let look = Look {
                fill: mark.fill,
                stroke: mark.stroke,
                width: mark.width,
                halo: mark.halo,
                invert: matches!(mark.shape, Shape::InvertTo(_)),
            };
            let half = f64::from(mark.size) / 2.;
            // Each edge on the grid for the mark's own stroke (a filled
            // mark without one: its edge on a pixel boundary).
            let edge_width = if mark.stroke.is_some() {
                f64::from(mark.width)
            } else {
                2.
            };
            let (left, right) = (
                snap(x - half, edge_width, scale),
                snap(x + half, edge_width, scale),
            );
            let (bottom, top) = (
                snap(y - half, edge_width, scale),
                snap(y + half, edge_width, scale),
            );
            let rect = NSRect::new(
                NSPoint::new(left, bottom),
                NSSize::new(right - left, top - bottom),
            );
            let draw = match mark.shape {
                Shape::Square => Draw::Rect(rect),
                Shape::Circle => Draw::Ellipse(rect),
                Shape::To(to) | Shape::InvertTo(to) => {
                    let (x1, y1) = place(to);
                    if !(x1.is_finite() && y1.is_finite()) {
                        continue;
                    }
                    Draw::Line(snap_line([x, y, x1, y1], f64::from(mark.width), scale))
                }
                Shape::Turned(angle, round) => {
                    // The layer is y-up: a turn on screen goes the other way.
                    let (s, c) = (-f64::from(angle)).sin_cos();
                    if !(s.is_finite() && c.is_finite()) {
                        continue;
                    }
                    let round = f64::from(round).max(0.);
                    let corners = if s.abs() < 1e-6 {
                        let (l, b) = (rect.origin.x, rect.origin.y);
                        let (r, t) = (l + rect.size.width, b + rect.size.height);
                        [l, b, r, b, r, t, l, t]
                    } else {
                        let corner = |u: f64, v: f64| (x + c * u - s * v, y + s * u + c * v);
                        let [a, b, d, e] =
                            [(-half, -half), (half, -half), (half, half), (-half, half)]
                                .map(|(u, v)| corner(u, v));
                        [a.0, a.1, b.0, b.1, d.0, d.1, e.0, e.1]
                    };
                    match (round > 0., s.abs() < 1e-6) {
                        (true, _) => Draw::RoundQuad(corners, round.min(half)),
                        (false, true) => Draw::Rect(rect),
                        (false, false) => Draw::Quad(corners),
                    }
                }
                Shape::Arrow([dx, dy]) => {
                    // The layer is y-up: the screen's down is its minus y.
                    let (dx, dy) = (f64::from(dx), -f64::from(dy));
                    let l = dx.hypot(dy);
                    if !(l > 0. && l.is_finite()) {
                        continue;
                    }
                    let (ux, uy) = (dx / l, dy / l);
                    let s = 2. * half;
                    let (bx, by) = (x - ux * s, y - uy * s);
                    let (px, py) = (-uy * half, ux * half);
                    Draw::Triangle([x, y, bx + px, by + py, bx - px, by - py])
                }
            };
            push(groups, look, draw);
        }
    };
    add(true, &mut groups);
    // A clear line carries geometry only (an outline drawn as marks).
    for (color, segments) in segments(lines, at).into_iter().filter(|(c, _)| c[3] > 0.) {
        let look = Look {
            fill: None,
            stroke: Some(color),
            width: 1.,
            halo: None,
            invert: false,
        };
        for segment in segments {
            push(&mut groups, look, Draw::Line(snap_line(segment, 1., scale)));
        }
    }
    add(false, &mut groups);
    groups
}
/// One shape layer's paint.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    pub fill: Option<[f32; 4]>,
    pub stroke: Option<[f32; 4]>,
    pub width: f32,
    pub halo: Option<Halo>,
    pub invert: bool,
}
pub struct GizmoLayer {
    parent: Retained<CALayer>,
    root: Retained<CALayer>,
    preview: Retained<CAShapeLayer>,
    shapes: Vec<Retained<CAShapeLayer>>,
}
impl GizmoLayer {
    pub fn new(parent: Retained<CALayer>) -> Self {
        let root = CALayer::new();
        root.setMasksToBounds(true);
        root.setZPosition(10.);
        parent.addSublayer(&root);
        // Difference needs the picture as its backdrop. Inside the transparent
        // gizmo group it would only see the other marks. Keep all preview
        // edges in one path so their shared corners invert just once.
        let preview = CAShapeLayer::new();
        preview.setHidden(true);
        preview.setMasksToBounds(true);
        preview.setZPosition(11.);
        // SAFETY: Core Animation accepts an NSString blend mode as its filter.
        unsafe { preview.setCompositingFilter(Some(ns_string!("differenceBlendMode"))) };
        parent.addSublayer(&preview);
        Self {
            parent,
            root,
            preview,
            shapes: vec![],
        }
    }
    /// Still attached to `parent` (the viewer's layer can be replaced).
    pub fn on(&self, parent: &CALayer) -> bool {
        std::ptr::eq(&*self.parent, parent)
    }
    pub fn set(&mut self, lines: &[OverlayLine], marks: &[Mark], at: Placement, scale: f64) {
        let groups = drawing(lines, marks, at, scale);
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        self.root.setFrame(NSRect::new(
            NSPoint::new(0., 0.),
            NSSize::new(at.view[0], at.view[1]),
        ));
        let space = CGColorSpace::with_name(Some(unsafe {
            objc2_core_graphics::kCGColorSpaceExtendedLinearDisplayP3
        }));
        let colour = |c: Option<[f32; 4]>| {
            let components = c?.map(f64::from);
            space
                .as_deref()
                .and_then(|space| unsafe { CGColor::new(Some(space), components.as_ptr()) })
        };
        let null = std::ptr::null();
        let mut used = 0;
        self.preview.setHidden(true);
        for (look, draws) in &groups {
            let shape = if look.invert {
                self.preview.setFrame(self.root.bounds());
                &self.preview
            } else {
                if used == self.shapes.len() {
                    let shape = CAShapeLayer::new();
                    self.root.addSublayer(&shape);
                    self.shapes.push(shape);
                }
                used += 1;
                &self.shapes[used - 1]
            };
            let path = CGMutablePath::new();
            for draw in draws {
                unsafe {
                    match *draw {
                        Draw::Rect(r) => CGMutablePath::add_rect(Some(&path), null, r),
                        Draw::Ellipse(r) => CGMutablePath::add_ellipse_in_rect(Some(&path), null, r),
                        Draw::Line([x0, y0, x1, y1]) => {
                            CGMutablePath::move_to_point(Some(&path), null, x0, y0);
                            CGMutablePath::add_line_to_point(Some(&path), null, x1, y1);
                        }
                        Draw::Triangle([x0, y0, x1, y1, x2, y2]) => {
                            CGMutablePath::move_to_point(Some(&path), null, x0, y0);
                            CGMutablePath::add_line_to_point(Some(&path), null, x1, y1);
                            CGMutablePath::add_line_to_point(Some(&path), null, x2, y2);
                            CGMutablePath::close_subpath(Some(&path));
                        }
                        Draw::Quad([x0, y0, x1, y1, x2, y2, x3, y3]) => {
                            CGMutablePath::move_to_point(Some(&path), null, x0, y0);
                            CGMutablePath::add_line_to_point(Some(&path), null, x1, y1);
                            CGMutablePath::add_line_to_point(Some(&path), null, x2, y2);
                            CGMutablePath::add_line_to_point(Some(&path), null, x3, y3);
                            CGMutablePath::close_subpath(Some(&path));
                        }
                        Draw::RoundQuad(q, round) => {
                            // From the middle of the last edge, each corner
                            // an arc tangent to its two edges.
                            let p = |i: usize| (q[2 * (i % 4)], q[2 * (i % 4) + 1]);
                            let (a, d) = (p(3), p(0));
                            CGMutablePath::move_to_point(
                                Some(&path),
                                null,
                                (a.0 + d.0) / 2.,
                                (a.1 + d.1) / 2.,
                            );
                            for i in 0..4 {
                                let (c, n) = (p(i), p(i + 1));
                                CGMutablePath::add_arc_to_point(
                                    Some(&path),
                                    null,
                                    c.0,
                                    c.1,
                                    n.0,
                                    n.1,
                                    round,
                                );
                            }
                            CGMutablePath::close_subpath(Some(&path));
                        }
                    }
                }
            }
            shape.setHidden(false);
            shape.setContentsScale(scale);
            shape.setFillColor(colour(look.fill).as_deref());
            shape.setStrokeColor(colour(look.stroke).as_deref());
            shape.setLineWidth(stroke_width(f64::from(look.width), scale));
            shape.setPath(Some(&path));
            // The halo comes from an explicit shadow path (the stroke's
            // outline, or the filled shape), so Core Animation never has to
            // find it in the layer's pixels; a halo-only layer (no paint)
            // casts it under a mark drawn above.
            if let Some(halo) = look.halo {
                let stroked = match look.fill {
                    Some(_) => None,
                    None => unsafe {
                        objc2_core_graphics::CGPath::new_copy_by_stroking_path(
                            Some(&path),
                            null,
                            stroke_width(f64::from(look.width), scale),
                            objc2_core_graphics::CGLineCap::Butt,
                            objc2_core_graphics::CGLineJoin::Miter,
                            10.,
                        )
                    },
                };
                shape.setShadowPath(Some(stroked.as_deref().unwrap_or(&path)));
                shape.setShadowColor(colour(Some([0., 0., 0., 1.])).as_deref());
                shape.setShadowOpacity(halo.opacity);
                shape.setShadowRadius(f64::from(halo.radius));
                // y-up: a shadow falling down the screen is negative.
                shape.setShadowOffset(NSSize::new(0., -f64::from(halo.offset)));
            } else {
                shape.setShadowOpacity(0.);
                shape.setShadowPath(None);
            }
        }
        for shape in &self.shapes[used..] {
            shape.setHidden(true);
        }
        CATransaction::commit();
    }
    pub fn clear(&mut self) {
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        self.preview.setHidden(true);
        for shape in &self.shapes {
            shape.setHidden(true);
        }
        CATransaction::commit();
    }
}
impl Drop for GizmoLayer {
    fn drop(&mut self) {
        self.preview.removeFromSuperlayer();
        self.root.removeFromSuperlayer();
    }
}
/// One drawing of the outline: what [`GizmoLayer::set`] takes, and the
/// document revision it shows (`None`: no revision, shown at once).
/// What document revision a drawing of the outline shows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Depicts {
    /// None in particular (a cleared outline): shown at once.
    Now,
    Revision(u64),
    /// A projected 3D outline needs the same camera sample as the picture.
    Frame(u64, i64),
    /// The revision the kernel gives this drag step, once it answers
    /// (`Lock::resolve`): the pointer's outline waits for it off the main
    /// thread.
    Step(u64),
}
/// One drawing of the outline: what [`GizmoLayer::set`] takes, and what it
/// shows.
pub struct Drawing {
    pub depicts: Depicts,
    /// The start, in ticks, of the only frame it belongs over, where another
    /// one is still on screen.
    pub time: Option<i64>,
    pub lines: Vec<OverlayLine>,
    pub marks: Vec<Mark>,
    pub at: Option<Placement>,
    pub scale: f64,
    pub since: Instant,
}
impl Drawing {
    /// Whether it belongs over the picture of `time`: to the millisecond, as
    /// seconds and frames round.
    fn over(&self, time: i64) -> bool {
        self.time.is_none_or(|own| same(own, time))
    }
}
fn same(one: i64, other: i64) -> bool {
    (one - other).abs() < pm_protocol::common::TICKS_PER_SECOND / 1000
}
/// A waiting drawing: its revision once known, and the step that gives it.
struct Waiting {
    revision: Option<u64>,
    step: Option<u64>,
    drawing: Drawing,
}
/// Drawings of revisions whose picture is not on screen yet wait here; the
/// viewer's present sync puts each on screen with the first picture of its
/// revision (`presented`, on the render thread, in that picture's
/// transaction). The newest drawing wins: older ones waiting for a later
/// picture are dropped.
#[derive(Clone, Default)]
pub struct Lock(Arc<(Mutex<Locked>, Condvar)>);
#[derive(Default)]
struct Locked {
    layer: Option<GizmoLayer>,
    waiting: VecDeque<Waiting>,
    /// The newest revision whose picture has finished (`retired`): a
    /// drawing of it or an earlier one is shown at once.
    finished: Option<u64>,
    /// The time, in ticks, of the picture on screen.
    on_screen: i64,
    /// Another time's picture was handed over and isn't seen yet: what is
    /// drawn now would be seen before it.
    lands: bool,
    /// The time whose picture waits for what the main thread draws with it.
    held: Option<i64>,
    picture: Option<(pm_engine_service::Stamp, i64)>,
    /// Keep the playhead outline while skimming so leaving the timeline
    /// can restore it even though neither selection nor playhead changed.
    projected: Option<Drawing>,
    // Selection and predicted handles can change without a new frame.
    projected_shown: bool,
    shown_time: Option<(u64, i64)>,
    /// The revisions of the drawings shown, in order.
    #[cfg(test)]
    shown: Vec<Option<u64>>,
}
// SAFETY: Core Animation layers may be changed from any thread; the mutex
// keeps the outline's own changes (main, kernel reply and render threads)
// in order.
unsafe impl Send for Locked {}
/// At most this many drawings wait (a drag far ahead of its pictures).
const WAITING: usize = 16;
/// The longest a picture that is ready waits for the main thread's own frame.
const HELD_AT_MOST: std::time::Duration = std::time::Duration::from_millis(250);
impl Locked {
    /// `via`: what put it on screen, for the main trace's box timing.
    fn show(&mut self, revision: Option<u64>, d: &Drawing, via: &str) {
        #[cfg(test)]
        self.shown.push(revision);
        self.shown_time = match d.depicts {
            Depicts::Frame(revision, time) => Some((revision, time)),
            _ => None,
        };
        if crate::diag::enabled() {
            crate::diag::line(serde_json::json!({
                "gizmo_box": revision, "via": via, "at": pm_engine_service::trace::now(),
            }));
        }
        let Some(layer) = self.layer.as_mut() else {
            return;
        };
        match d.at {
            Some(at) if !d.lines.is_empty() || !d.marks.is_empty() => {
                layer.set(&d.lines, &d.marks, at, d.scale)
            }
            _ => layer.clear(),
        }
    }
    // Pictures and pose reads can skip different revisions during a drag.
    // Keep the last available handles until a newer read is ready, but never
    // put one camera sample's handles over another sample's picture.
    fn picture(&mut self, stamp: pm_engine_service::Stamp, time: i64) {
        self.picture = Some((stamp, time));
        if self.shown_time.is_some_and(|(_, shown)| shown != time) {
            self.shown_time = None;
            self.projected_shown = false;
            if let Some(layer) = self.layer.as_mut() {
                layer.clear();
            }
        }
        self.show_projected(false);
    }

    fn pending_projection(&self) -> Option<(u64, i64)> {
        let Depicts::Frame(r, time) = self.projected.as_ref()?.depicts else {
            return None;
        };
        (!self.projected_shown).then_some((r, time))
    }

    fn show_projected(&mut self, overdue: bool) {
        let Some((r, time)) = self.pending_projection() else { return };
        if let Some((stamp, t)) = self.picture {
            if t != time || (!overdue && r > stamp.revision) {
                return;
            }
        } else if !overdue {
            return;
        }
        let drawing = self.projected.take().unwrap();
        self.show(Some(r), &drawing, "frame");
        self.projected = Some(drawing);
        self.projected_shown = true;
    }

    /// The newest waiting drawing whose revision is known and at most
    /// `revision` (any known one for `None`), now. A step not answered yet
    /// keeps waiting, and so does one of another time.
    fn show_through(&mut self, revision: Option<u64>, via: &str) {
        let known = |w: &&Waiting| w.revision.is_some_and(|r| revision.is_none_or(|limit| r <= limit));
        let known = self.waiting.iter().take_while(known).enumerate();
        let due = known.filter(|(_, w)| revision.is_none() || w.drawing.over(self.on_screen)).map(|(at, _)| at).last();
        if let Some(w) = due.and_then(|at| self.waiting.drain(..=at).next_back()) {
            self.show(w.revision, &w.drawing, via);
        }
    }
    fn wait(&mut self, w: Waiting) {
        if self.waiting.len() == WAITING {
            self.waiting.pop_front();
        }
        self.waiting.push_back(w);
    }
}
impl Lock {
    /// Main thread: the layer under `parent` (the viewer's can be replaced).
    pub fn attach(&self, parent: Retained<CALayer>) {
        let mut l = self.0.0.lock().unwrap();
        if l.layer.as_ref().is_none_or(|layer| !layer.on(&parent)) {
            l.layer = Some(GizmoLayer::new(parent));
        }
    }
    /// Main thread: shown now when its picture has already finished (or it
    /// names none), else with that picture.
    pub fn draw(&self, d: Drawing) {
        let mut l = self.0.0.lock().unwrap();
        l.projected = None;
        match d.depicts {
            Depicts::Frame(r, time) => {
                l.waiting.clear();
                // Once a slow frame has timed out, keep drawing selection
                // changes and predicted handles for it without another wait.
                let already_visible = l.shown_time == Some((r, time));
                l.projected = Some(d);
                l.projected_shown = false;
                l.show_projected(already_visible);
            }
            Depicts::Now => {
                l.waiting.clear();
                l.show(None, &d, "now");
            }
            Depicts::Revision(r) if l.finished.is_none_or(|f| r <= f && d.over(l.on_screen) && !(l.lands && d.time.is_some())) => {
                l.waiting.clear();
                l.show(Some(r), &d, "now");
            }
            Depicts::Revision(r) => {
                l.waiting.retain(|w| w.revision.is_some_and(|was| was < r) || w.drawing.time != d.time);
                l.wait(Waiting {
                    revision: Some(r),
                    step: None,
                    drawing: d,
                });
            }
            Depicts::Step(step) => {
                l.waiting.retain(|w| w.step.is_some() || w.revision.is_some());
                l.wait(Waiting {
                    revision: None,
                    step: Some(step),
                    drawing: d,
                });
            }
        }
    }
    /// Any thread (the kernel's answer to a drag step): the step's drawing
    /// shows `revision`. Older steps never answered (their pointer moves
    /// went out in this step) are dropped.
    pub fn resolve(&self, step: u64, revision: u64) {
        let mut l = self.0.0.lock().unwrap();
        l.waiting
            .retain(|w| w.revision.is_some() || w.step.is_none_or(|s| s >= step));
        for w in l.waiting.iter_mut().filter(|w| w.step == Some(step)) {
            w.revision = Some(revision);
        }
        let finished = l.finished;
        if finished.is_some_and(|f| revision <= f) {
            l.show_through(finished, "resolved");
        }
    }
    /// The kernel refused the step: its drawing never shows.
    pub fn abandon(&self, step: u64) {
        let mut l = self.0.0.lock().unwrap();
        l.waiting
            .retain(|w| w.revision.is_some() || w.step.is_none_or(|s| s > step));
    }
    /// Render thread, inside the transaction presenting a picture of
    /// `stamp` at `time`: the newest drawing of its revision or an earlier
    /// one.
    fn presents(&self, stamp: pm_engine_service::Stamp, time: i64) {
        let mut l = self.0.0.lock().unwrap();
        l.lands |= !same(l.on_screen, time);
        l.on_screen = time;
        l = self.0.1.wait_timeout_while(l, HELD_AT_MOST, |l| l.held.is_some_and(|held| same(held, time))).unwrap().0;
        l.picture(stamp, time);
        l.show_through(Some(stamp.revision), "present");
    }
    #[cfg(test)]
    pub fn presented(&self, revision: u64, time: i64) {
        self.presents(pm_engine_service::Stamp { generation: 1, doc_id: 1, revision, sequence: 1 }, time);
    }
    /// Main thread: the picture of `time` goes on screen with the frame that
    /// is drawn once it is ready ([`Self::pictures`]), when [`Self::let_go`]
    /// says so.
    pub fn hold(&self, time: i64) {
        self.0.0.lock().unwrap().held = Some(time);
        self.0.1.notify_all();
    }
    pub fn let_go(&self) {
        self.0.0.lock().unwrap().held = None;
        self.0.1.notify_all();
    }
    /// Main thread: a picture of `revision` at `time` finished. Drawings it
    /// should have taken with it (no drawable, a playing frame) show now.
    pub fn retired(&self, revision: u64, time: i64) {
        let mut l = self.0.0.lock().unwrap();
        // One that is held comes after it.
        if !l.held.is_some_and(|held| same(held, l.on_screen)) {
            (l.on_screen, l.lands) = (time, false);
        }
        l.finished = l.finished.max(Some(revision));
        let finished = l.finished;
        l.show_through(finished, "retired");
    }
    /// For the viewer's present sync: holds the lock weakly, so a retired
    /// viewer's last frame never keeps the layers alive off the main thread.
    pub fn sync(&self) -> pm_engine_service::PresentSync {
        let lock: Weak<(Mutex<Locked>, Condvar)> = Arc::downgrade(&self.0);
        Arc::new(move |stamp, time| {
            if let Some(lock) = lock.upgrade() {
                if crate::diag::enabled() {
                    crate::diag::line(serde_json::json!({
                        "gizmo_present": stamp.revision, "sequence": stamp.sequence,
                    }));
                }
                Lock(lock).presents(stamp, time.get());
            }
        })
    }
    /// A new viewer: none of its pictures has finished yet.
    pub fn restart(&self) {
        let mut l = self.0.0.lock().unwrap();
        (l.finished, l.lands) = (None, false);
        l.picture = None;
        l.shown_time = None;
        l.projected = None;
        l.show_through(None, "restart");
    }
    /// Whether the picture on screen is the one of the frame that starts at
    /// `time`, from the moment it is ready to be put there.
    pub fn pictures(&self, time: i64) -> bool {
        same(self.0.0.lock().unwrap().on_screen, time)
    }
    /// Since when the oldest drawing has waited.
    pub fn waiting_since(&self) -> Option<Instant> {
        let l = self.0.0.lock().unwrap();
        l.waiting.front().map(|w| w.drawing.since).or_else(|| {
            let (_, time) = l.pending_projection()?;
            if l.picture.is_some_and(|(_, t)| t != time) {
                return None;
            }
            Some(l.projected.as_ref()?.since)
        })
    }
    /// Main thread: every waiting drawing's picture is overdue (a failed
    /// frame, a hidden viewer): the newest of a known revision shows now; a
    /// step the kernel never answered is dropped.
    pub fn flush(&self) {
        let mut l = self.0.0.lock().unwrap();
        l.lands = false;
        l.show_through(None, "overdue");
        l.show_projected(true);
        l.waiting.clear();
    }
    #[cfg(test)]
    pub(crate) fn shown(&self) -> Vec<Option<u64>> {
        self.0.0.lock().unwrap().shown.clone()
    }
}
/// The viewer view's layer, as a CALayer.
pub fn layer_of(object: &AnyObject) -> Option<Retained<CALayer>> {
    let layer: Option<Retained<CALayer>> = unsafe { msg_send![object, layer] };
    layer
}

#[cfg(test)]
mod tests {
    use super::*;
    /// A line across the composition's top edge lands at the composition's
    /// rectangle in the viewer view, in its y-up layer coordinates.
    #[test]
    fn lines_land_on_the_composition_in_the_viewer() {
        let at = Placement {
            origin: [100., 50.],
            size: [400., 225.],
            view: [600., 400.],
        };
        let red = [1., 0., 0., 1.];
        let lines = [
            OverlayLine {
                ends: [0., 0., 1., 0.],
                color: red,
            },
            OverlayLine {
                ends: [0.5, 0.5, 0.5, 1.],
                color: red,
            },
            OverlayLine {
                ends: [0., 0., 0., 1.],
                color: [0., 1., 0., 1.],
            },
        ];
        let groups = segments(&lines, at);
        assert_eq!(groups.len(), 2, "one shape per colour");
        assert_eq!(groups[0].1[0], [100., 350., 500., 350.]);
        assert_eq!(groups[0].1[1], [300., 237.5, 300., 125.]);
        assert_eq!(groups[1].1[0], [100., 350., 100., 125.]);
    }
    /// Keylines go under the lines and the marks over them, each mark its
    /// size in points wherever the composition is scaled.
    #[test]
    fn keylines_go_under_the_lines_and_marks_over_them() {
        let at = Placement {
            origin: [100., 50.],
            size: [400., 225.],
            view: [600., 400.],
        };
        let accent = [1., 0.5, 0., 1.];
        let dark = [0.05, 0.05, 0.05, 1.];
        let lines = [OverlayLine {
            ends: [0., 0., 1., 0.],
            color: accent,
        }];
        let mark = |shape, under, fill| Mark {
            shape,
            at: [0.5, 0.5],
            size: 7.,
            fill,
            stroke: Some(dark),
            width: 1.,
            under,
            halo: None,
        };
        let marks = [
            mark(Shape::Square, false, Some(accent)),
            mark(Shape::To([1., 0.5]), true, None),
        ];
        let groups = drawing(&lines, &marks, at, 1.);
        assert_eq!(groups.len(), 3);
        assert!(matches!(groups[0].1[0], Draw::Line([300., 237.5, 500., 237.5])), "keyline first");
        assert_eq!(groups[1].0.stroke, Some(accent), "then the lines");
        let Draw::Rect(r) = groups[2].1[0] else {
            panic!("the handle last");
        };
        assert_eq!((r.size.width, r.size.height), (7., 7.));
        assert_eq!(
            (r.origin.x, r.origin.y),
            (296.5, 234.5),
            "its 1 pt rim on whole pixels"
        );
        assert_eq!(groups[2].0.fill, Some(accent));
    }
    /// The box is a crisp hairline: a level or plumb 1 pt line sits on pixel
    /// centres at 1x and on pixel edges at 2x (two whole device pixels),
    /// wherever the zoom put it; a slanted line is left as it is.
    #[test]
    fn level_lines_land_on_whole_pixels_at_any_backing_scale() {
        assert_eq!(snap(10.2, 1., 1.), 10.5);
        assert_eq!(snap(10.2, 1., 2.), 10.);
        assert_eq!(snap(10.3, 1., 2.), 10.5);
        assert!(
            (snap(10.2, 1., 3.) - 30.5 / 3.).abs() < 1e-12,
            "three pixels: centred on one"
        );
        assert_eq!(
            snap_line([0.3, 7.2, 50.7, 7.2], 1., 2.),
            [0.3, 7., 50.7, 7.]
        );
        assert_eq!(
            snap_line([4.2, 0.1, 4.2, 9.9], 1., 1.),
            [4.5, 0.1, 4.5, 9.9]
        );
        assert_eq!(snap_line([0., 0., 3.3, 4.4], 1., 2.), [0., 0., 3.3, 4.4]);
    }
    /// A handle turned with its box is a turned square of the same size,
    /// and its halo reaches the shape layer's look.
    #[test]
    fn turned_handles_are_turned_squares_with_their_halo() {
        let at = Placement {
            origin: [0., 0.],
            size: [100., 100.],
            view: [100., 100.],
        };
        let halo = Some(Halo {
            opacity: 0.5,
            radius: 1.5,
            offset: 0.,
        });
        let mark = |turn| Mark {
            shape: Shape::Turned(turn, 0.),
            at: [0.5, 0.5],
            size: 8.,
            fill: Some([1., 1., 1., 1.]),
            stroke: None,
            width: 0.,
            under: false,
            halo,
        };
        let groups = drawing(&[], &[mark(0.), mark(std::f32::consts::FRAC_PI_4)], at, 2.);
        assert_eq!(groups[0].0.halo, halo);
        assert!(
            matches!(groups[0].1[0], Draw::Rect(_)),
            "unturned: an axis square"
        );
        let Draw::Quad(q) = groups[0].1[1] else {
            panic!("turned: a quad");
        };
        // A square 8 pt across turned 45° reaches 4√2 from its centre.
        let reach = (q[0] - 50.).hypot(q[1] - 50.);
        assert!((reach - 4. * 2f64.sqrt()).abs() < 1e-4, "{reach}");
        assert!(
            (q[0] - 50.).abs() < 1e-4 || (q[1] - 50.).abs() < 1e-4,
            "a corner straight above, below or aside"
        );
        let rounded = Mark {
            shape: Shape::Turned(0., 1.25),
            ..mark(0.)
        };
        let groups = drawing(&[], &[rounded], at, 2.);
        assert!(
            matches!(groups[0].1[0], Draw::RoundQuad(_, r) if r == 1.25),
            "rounded corners"
        );
    }
    /// A zero-width stroke is one device pixel: 0.5 pt on Retina, 1 pt at 1x,
    /// on pixel centres; a clear line is geometry only and draws nothing.
    #[test]
    fn hairlines_are_one_device_pixel() {
        assert_eq!(stroke_width(0., 2.), 0.5);
        assert_eq!(stroke_width(0., 1.), 1.);
        assert_eq!(snap(10.1, 0., 2.), 10.25);
        let at = Placement {
            origin: [0., 0.],
            size: [100., 100.],
            view: [100., 100.],
        };
        let clear = OverlayLine {
            ends: [0., 0., 1., 0.],
            color: [0., 0., 0., 0.],
        };
        assert!(drawing(&[clear], &[], at, 2.).is_empty());
    }

    fn outline(revision: Option<u64>) -> Drawing {
        Drawing {
            depicts: revision.map_or(Depicts::Now, Depicts::Revision),
            time: None,
            lines: vec![],
            marks: vec![],
            at: None,
            scale: 2.,
            since: Instant::now(),
        }
    }
    /// The box never shows a revision before that revision's picture: it
    /// waits, and goes on screen in the transaction presenting the picture.
    #[test]
    fn the_box_waits_for_the_picture_of_its_revision() {
        let lock = Lock::default();
        lock.retired(4, 0);
        lock.draw(outline(Some(4)));
        assert_eq!(lock.shown(), [Some(4)], "its picture is on screen");
        lock.draw(outline(Some(5)));
        lock.draw(outline(Some(6)));
        assert_eq!(lock.shown(), [Some(4)], "never ahead of the picture");
        lock.presented(4, 0);
        assert_eq!(lock.shown(), [Some(4)], "an older picture again");
        lock.presented(5, 0);
        assert_eq!(lock.shown(), [Some(4), Some(5)]);
        lock.presented(6, 0);
        assert_eq!(lock.shown(), [Some(4), Some(5), Some(6)]);
        assert!(lock.waiting_since().is_none());
    }
    /// A picture that skips revisions (a drag faster than a frame) takes the
    /// newest drawing at or before its own revision; later ones keep waiting.
    #[test]
    fn a_picture_takes_the_newest_drawing_at_or_before_its_revision() {
        let lock = Lock::default();
        lock.retired(1, 0);
        for r in [2, 3, 4] {
            lock.draw(outline(Some(r)));
        }
        lock.presented(3, 0);
        assert_eq!(lock.shown(), [Some(3)]);
        lock.presented(9, 0);
        assert_eq!(lock.shown(), [Some(3), Some(4)]);
    }
    /// A newer drawing of an earlier revision replaces the ones waiting for
    /// later pictures: the newest drawing is what the gizmo shows.
    #[test]
    fn the_newest_drawing_wins() {
        let lock = Lock::default();
        lock.retired(1, 0);
        lock.draw(outline(Some(5)));
        lock.draw(outline(Some(3)));
        lock.presented(5, 0);
        assert_eq!(lock.shown(), [Some(3)]);
    }
    /// A picture presented without the sync (no drawable, playing) lets its
    /// drawings go when it finishes; one with no revision shows at once.
    #[test]
    fn a_finished_picture_or_no_revision_shows_the_box_at_once() {
        let lock = Lock::default();
        lock.retired(1, 0);
        lock.draw(outline(Some(2)));
        lock.retired(2, 0);
        assert_eq!(lock.shown(), [Some(2)]);
        lock.draw(outline(Some(3)));
        lock.draw(outline(None));
        assert_eq!(lock.shown(), [Some(2), None]);
        lock.presented(3, 0);
        assert_eq!(lock.shown(), [Some(2), None], "the waiting one was dropped");
        lock.draw(outline(Some(7)));
        lock.flush();
        assert_eq!(lock.shown(), [Some(2), None, Some(7)], "overdue");
    }
    /// The playhead jumped: the box of where it is now comes with the picture
    /// there, not over the one that is still shown, however many pictures of
    /// other times come first.
    #[test]
    fn the_box_waits_for_the_picture_of_its_time() {
        let frame = |n: i64| n * pm_protocol::common::TICKS_PER_SECOND / 25;
        let at = |n| Drawing { time: Some(frame(n)), ..outline(Some(4)) };
        let lock = Lock::default();
        lock.retired(4, frame(2));
        lock.draw(at(2));
        assert_eq!(lock.shown().len(), 1);
        lock.draw(at(4));
        lock.draw(at(6));
        lock.retired(4, frame(2));
        assert_eq!(lock.shown().len(), 1, "another time is on screen");
        lock.presented(4, frame(4));
        lock.presented(4, frame(5));
        assert_eq!(lock.shown().len(), 2);
        lock.presented(4, frame(6));
        assert_eq!(lock.shown().len(), 3);
        // The picture was handed over, and isn't seen before it is done.
        lock.draw(at(6));
        assert_eq!(lock.shown().len(), 3);
        lock.retired(4, frame(6));
        lock.draw(at(6));
        assert_eq!(lock.shown().len(), 5);
        // A picture that never comes keeps no box from being seen.
        lock.draw(at(8));
        lock.flush();
        assert_eq!(lock.shown().len(), 6);
    }
    /// The engine's present sync names the picture by its stamp; a lock
    /// gone with its window ignores it.
    #[test]
    fn a_held_picture_is_ready_and_waits_to_be_let_go() {
        let lock = Lock::default();
        lock.hold(5000);
        lock.presented(1, 0);
        let (done, on_screen) = std::sync::mpsc::channel();
        let render = std::thread::spawn({
            let lock = lock.clone();
            move || {
                lock.presented(1, 5000);
                done.send(()).unwrap();
            }
        });
        while !lock.pictures(5000) {
            std::thread::yield_now();
        }
        lock.retired(1, 0);
        assert!(lock.pictures(5000), "the one before it finished only now");
        assert!(on_screen.try_recv().is_err());
        lock.let_go();
        assert!(on_screen.recv_timeout(HELD_AT_MOST / 2).is_ok());
        render.join().unwrap();
        // Nobody lets go: it is shown all the same.
        lock.hold(9000);
        lock.presented(1, 9000);
        assert!(lock.pictures(9000));
    }
    #[test]
    fn the_present_sync_presents_by_stamp() {
        let lock = Lock::default();
        lock.retired(1, 0);
        lock.draw(outline(Some(2)));
        let sync = lock.sync();
        let stamp = |revision| pm_engine_service::Stamp {
            generation: 1,
            doc_id: 1,
            revision,
            sequence: 9,
        };
        let time = pm_protocol::common::Ticks::ZERO;
        sync(stamp(2), time);
        assert_eq!(lock.shown(), [Some(2)]);
        drop(lock);
        sync(stamp(3), time);
    }
    #[test]
    fn projected_boxes_wait_for_the_camera_sample_even_at_the_same_revision() {
        use pm_protocol::common::Ticks;
        let lock = Lock::default();
        let sync = lock.sync();
        let stamp = pm_engine_service::Stamp { generation: 1, doc_id: 1, revision: 7, sequence: 1 };
        sync(stamp, Ticks::ZERO);
        let frame = |time| Drawing { depicts: Depicts::Frame(7, time), ..outline(Some(7)) };
        lock.draw(frame(0));
        lock.draw(frame(10));
        lock.draw(frame(20));
        lock.retired(7, 0);
        sync(stamp, Ticks::new(10).unwrap());
        assert_eq!(lock.shown(), [Some(7)]);
        assert_eq!(lock.0.0.lock().unwrap().shown_time, None);
        sync(stamp, Ticks::new(20).unwrap());
        assert_eq!(lock.shown(), [Some(7), Some(7)]);
        assert_eq!(lock.0.0.lock().unwrap().shown_time, Some((7, 20)));
        sync(stamp, Ticks::ZERO);
        assert_eq!(lock.0.0.lock().unwrap().shown_time, None);
        sync(stamp, Ticks::new(20).unwrap());
        assert_eq!(lock.0.0.lock().unwrap().shown_time, Some((7, 20)));
        assert_eq!(lock.shown().len(), 3);
        // The next picture beats its pose read. A predicted Studio drag
        // can still draw new positions using the previous read's revision.
        sync(pm_engine_service::Stamp { revision: 8, ..stamp }, Ticks::new(20).unwrap());
        assert_eq!(lock.0.0.lock().unwrap().shown_time, Some((7, 20)));
        lock.draw(frame(20));
        assert_eq!(lock.shown().len(), 4);
        sync(stamp, Ticks::ZERO);
        assert!(lock.waiting_since().is_none());
        lock.flush();
        assert_eq!(lock.0.0.lock().unwrap().shown_time, None);
    }

    #[test]
    fn a_projected_box_waits_for_its_revision_or_the_overdue_timeout() {
        use pm_protocol::common::Ticks;
        let lock = Lock::default();
        let sync = lock.sync();
        let stamp = pm_engine_service::Stamp { generation: 1, doc_id: 1, revision: 4, sequence: 1 };
        let frame = |r| Drawing { depicts: Depicts::Frame(r, 0), ..outline(Some(r)) };
        sync(stamp, Ticks::ZERO);
        lock.draw(frame(5));
        assert!(lock.shown().is_empty());
        sync(pm_engine_service::Stamp { revision: 6, ..stamp }, Ticks::ZERO);
        assert_eq!(lock.shown(), [Some(5)]);
        lock.draw(frame(7));
        assert!(lock.waiting_since().is_some());
        lock.flush();
        assert_eq!(lock.shown(), [Some(5), Some(7)]);
        assert!(lock.waiting_since().is_none());
        // A new selection at the timed-out frame must replace the old box.
        lock.draw(frame(7));
        assert_eq!(lock.shown(), [Some(5), Some(7), Some(7)]);
        sync(pm_engine_service::Stamp { revision: 7, ..stamp }, Ticks::ZERO);
        assert_eq!(lock.shown().len(), 3);
    }

    fn step(step: u64) -> Drawing {
        Drawing {
            depicts: Depicts::Step(step),
            ..outline(None)
        }
    }
    /// The pointer's outline is drawn before the kernel answers its step;
    /// the answer (off the main thread) names its revision, and it goes on
    /// screen with that revision's picture. A step whose moves went out in
    /// a later one never shows; a refused one neither.
    #[test]
    fn a_steps_outline_waits_for_its_answer_and_then_its_picture() {
        let lock = Lock::default();
        lock.retired(4, 0);
        lock.draw(step(1));
        lock.draw(step(2));
        lock.presented(9, 0);
        assert!(lock.shown().is_empty(), "no revision yet: never ahead");
        lock.resolve(2, 6);
        lock.presented(5, 0);
        assert!(lock.shown().is_empty());
        lock.presented(6, 0);
        assert_eq!(lock.shown(), [Some(6)], "step 1 went out in step 2");
        lock.draw(step(3));
        lock.abandon(3);
        lock.presented(7, 0);
        assert_eq!(lock.shown(), [Some(6)]);
        // An answer that comes after its picture finished shows at once.
        lock.draw(step(4));
        lock.retired(8, 0);
        lock.resolve(4, 8);
        assert_eq!(lock.shown(), [Some(6), Some(8)]);
    }
}
