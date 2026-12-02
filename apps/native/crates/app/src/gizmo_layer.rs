//! The viewer's on-canvas outline and handles as Core Animation shape
//! layers over the picture. Each drawing names the document revision it
//! shows and goes on screen with the first picture of that revision, in the
//! transaction that presents it ([`Lock`]): a dragged layer and its box move
//! as one, never the box first. Guides and safe areas stay in the engine's
//! overlay.
use objc2::{msg_send, rc::Retained, runtime::AnyObject};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, Weak},
    time::Instant,
};
use objc2_core_graphics::{CGColor, CGColorSpace, CGMutablePath};
use objc2_foundation::{NSPoint, NSRect, NSSize};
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
    /// A solid arrow tip at `at`, `size` points long, pointing along this
    /// direction on screen (x right, y down): a 3D Move axis's tip.
    Arrow([f32; 2]),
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
}
/// What the gizmo layer draws, as shape layers bottom to top: keylines under
/// the lines, the lines (1 pt, grouped by colour), then the marks over them.
pub fn drawing(lines: &[OverlayLine], marks: &[Mark], at: Placement) -> Vec<(Look, Vec<Draw>)> {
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
            };
            let half = f64::from(mark.size) / 2.;
            let rect = NSRect::new(
                NSPoint::new(x - half, y - half),
                NSSize::new(2. * half, 2. * half),
            );
            let draw = match mark.shape {
                Shape::Square => Draw::Rect(rect),
                Shape::Circle => Draw::Ellipse(rect),
                Shape::To(to) => {
                    let (x1, y1) = place(to);
                    if !(x1.is_finite() && y1.is_finite()) {
                        continue;
                    }
                    Draw::Line([x, y, x1, y1])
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
    for (color, segments) in segments(lines, at) {
        let look = Look {
            fill: None,
            stroke: Some(color),
            width: 1.,
        };
        for segment in segments {
            push(&mut groups, look, Draw::Line(segment));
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
}
pub struct GizmoLayer {
    parent: Retained<CALayer>,
    root: Retained<CALayer>,
    shapes: Vec<Retained<CAShapeLayer>>,
}
impl GizmoLayer {
    pub fn new(parent: Retained<CALayer>) -> Self {
        let root = CALayer::new();
        root.setMasksToBounds(true);
        root.setZPosition(10.);
        parent.addSublayer(&root);
        Self {
            parent,
            root,
            shapes: vec![],
        }
    }
    /// Still attached to `parent` (the viewer's layer can be replaced).
    pub fn on(&self, parent: &CALayer) -> bool {
        std::ptr::eq(&*self.parent, parent)
    }
    pub fn set(&mut self, lines: &[OverlayLine], marks: &[Mark], at: Placement, scale: f64) {
        let groups = drawing(lines, marks, at);
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        self.root.setFrame(NSRect::new(
            NSPoint::new(0., 0.),
            NSSize::new(at.view[0], at.view[1]),
        ));
        while self.shapes.len() < groups.len() {
            let shape = CAShapeLayer::new();
            self.root.addSublayer(&shape);
            self.shapes.push(shape);
        }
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
        for (i, shape) in self.shapes.iter().enumerate() {
            let Some((look, draws)) = groups.get(i) else {
                shape.setHidden(true);
                continue;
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
                    }
                }
            }
            shape.setHidden(false);
            shape.setContentsScale(scale);
            shape.setFillColor(colour(look.fill).as_deref());
            shape.setStrokeColor(colour(look.stroke).as_deref());
            shape.setLineWidth(f64::from(look.width));
            shape.setPath(Some(&path));
        }
        CATransaction::commit();
    }
    pub fn clear(&mut self) {
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        for shape in &self.shapes {
            shape.setHidden(true);
        }
        CATransaction::commit();
    }
}
impl Drop for GizmoLayer {
    fn drop(&mut self) {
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
    /// The revision the kernel gives this drag step, once it answers
    /// (`Lock::resolve`): the pointer's outline waits for it off the main
    /// thread.
    Step(u64),
}
/// One drawing of the outline: what [`GizmoLayer::set`] takes, and what it
/// shows.
pub struct Drawing {
    pub depicts: Depicts,
    pub lines: Vec<OverlayLine>,
    pub marks: Vec<Mark>,
    pub at: Option<Placement>,
    pub scale: f64,
    pub since: Instant,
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
pub struct Lock(Arc<Mutex<Locked>>);
#[derive(Default)]
struct Locked {
    layer: Option<GizmoLayer>,
    waiting: VecDeque<Waiting>,
    /// The newest revision whose picture has finished (`retired`): a
    /// drawing of it or an earlier one is shown at once.
    finished: Option<u64>,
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
impl Locked {
    /// `via`: what put it on screen, for the main trace's box timing.
    fn show(&mut self, revision: Option<u64>, d: &Drawing, via: &str) {
        #[cfg(test)]
        self.shown.push(revision);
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
    /// The newest waiting drawing whose revision is known and at most
    /// `revision` (any known one for `None`), now. A step not answered yet
    /// keeps waiting.
    fn show_through(&mut self, revision: Option<u64>, via: &str) {
        let mut due = None;
        while let Some(front) = self.waiting.front()
            && front
                .revision
                .is_some_and(|r| revision.is_none_or(|limit| r <= limit))
        {
            due = self.waiting.pop_front();
        }
        if let Some(w) = due {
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
        let mut l = self.0.lock().unwrap();
        if l.layer.as_ref().is_none_or(|layer| !layer.on(&parent)) {
            l.layer = Some(GizmoLayer::new(parent));
        }
    }
    /// Main thread: shown now when its picture has already finished (or it
    /// names none), else with that picture.
    pub fn draw(&self, d: Drawing) {
        let mut l = self.0.lock().unwrap();
        match d.depicts {
            Depicts::Now => {
                l.waiting.clear();
                l.show(None, &d, "now");
            }
            Depicts::Revision(r) if l.finished.is_none_or(|f| r <= f) => {
                l.waiting.clear();
                l.show(Some(r), &d, "now");
            }
            Depicts::Revision(r) => {
                l.waiting.retain(|w| w.revision.is_some_and(|w| w < r));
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
        let mut l = self.0.lock().unwrap();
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
        let mut l = self.0.lock().unwrap();
        l.waiting
            .retain(|w| w.revision.is_some() || w.step.is_none_or(|s| s > step));
    }
    /// Render thread, inside the transaction presenting a picture of
    /// `revision`: the newest drawing of that revision or an earlier one.
    pub fn presented(&self, revision: u64) {
        self.0.lock().unwrap().show_through(Some(revision), "present");
    }
    /// Main thread: a picture of `revision` finished. Drawings it should
    /// have taken with it (no drawable, a playing frame) show now.
    pub fn retired(&self, revision: u64) {
        let mut l = self.0.lock().unwrap();
        l.finished = l.finished.max(Some(revision));
        let finished = l.finished;
        l.show_through(finished, "retired");
    }
    /// For the viewer's present sync: holds the lock weakly, so a retired
    /// viewer's last frame never keeps the layers alive off the main thread.
    pub fn sync(&self) -> pm_engine_service::PresentSync {
        let lock: Weak<Mutex<Locked>> = Arc::downgrade(&self.0);
        Arc::new(move |stamp| {
            if let Some(lock) = lock.upgrade() {
                if crate::diag::enabled() {
                    crate::diag::line(serde_json::json!({
                        "gizmo_present": stamp.revision, "sequence": stamp.sequence,
                    }));
                }
                Lock(lock).presented(stamp.revision);
            }
        })
    }
    /// A new viewer: none of its pictures has finished yet.
    pub fn restart(&self) {
        let mut l = self.0.lock().unwrap();
        l.finished = None;
        l.show_through(None, "restart");
    }
    /// Since when the oldest drawing has waited.
    pub fn waiting_since(&self) -> Option<Instant> {
        self.0.lock().unwrap().waiting.front().map(|w| w.drawing.since)
    }
    /// Main thread: every waiting drawing's picture is overdue (a failed
    /// frame, a hidden viewer): the newest of a known revision shows now; a
    /// step the kernel never answered is dropped.
    pub fn flush(&self) {
        let mut l = self.0.lock().unwrap();
        l.show_through(None, "overdue");
        l.waiting.clear();
    }
    #[cfg(test)]
    pub(crate) fn shown(&self) -> Vec<Option<u64>> {
        self.0.lock().unwrap().shown.clone()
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
        };
        let marks = [
            mark(Shape::Square, false, Some(accent)),
            mark(Shape::To([1., 0.5]), true, None),
        ];
        let groups = drawing(&lines, &marks, at);
        assert_eq!(groups.len(), 3);
        assert!(matches!(groups[0].1[0], Draw::Line([300., 237.5, 500., 237.5])), "keyline first");
        assert_eq!(groups[1].0.stroke, Some(accent), "then the lines");
        let Draw::Rect(r) = groups[2].1[0] else {
            panic!("the handle last");
        };
        assert_eq!((r.size.width, r.size.height), (7., 7.));
        assert_eq!((r.origin.x, r.origin.y), (296.5, 234.));
        assert_eq!(groups[2].0.fill, Some(accent));
    }

    fn outline(revision: Option<u64>) -> Drawing {
        Drawing {
            depicts: revision.map_or(Depicts::Now, Depicts::Revision),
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
        lock.retired(4);
        lock.draw(outline(Some(4)));
        assert_eq!(lock.shown(), [Some(4)], "its picture is on screen");
        lock.draw(outline(Some(5)));
        lock.draw(outline(Some(6)));
        assert_eq!(lock.shown(), [Some(4)], "never ahead of the picture");
        lock.presented(4);
        assert_eq!(lock.shown(), [Some(4)], "an older picture again");
        lock.presented(5);
        assert_eq!(lock.shown(), [Some(4), Some(5)]);
        lock.presented(6);
        assert_eq!(lock.shown(), [Some(4), Some(5), Some(6)]);
        assert!(lock.waiting_since().is_none());
    }
    /// A picture that skips revisions (a drag faster than a frame) takes the
    /// newest drawing at or before its own revision; later ones keep waiting.
    #[test]
    fn a_picture_takes_the_newest_drawing_at_or_before_its_revision() {
        let lock = Lock::default();
        lock.retired(1);
        for r in [2, 3, 4] {
            lock.draw(outline(Some(r)));
        }
        lock.presented(3);
        assert_eq!(lock.shown(), [Some(3)]);
        lock.presented(9);
        assert_eq!(lock.shown(), [Some(3), Some(4)]);
    }
    /// A newer drawing of an earlier revision replaces the ones waiting for
    /// later pictures: the newest drawing is what the gizmo shows.
    #[test]
    fn the_newest_drawing_wins() {
        let lock = Lock::default();
        lock.retired(1);
        lock.draw(outline(Some(5)));
        lock.draw(outline(Some(3)));
        lock.presented(5);
        assert_eq!(lock.shown(), [Some(3)]);
    }
    /// A picture presented without the sync (no drawable, playing) lets its
    /// drawings go when it finishes; one with no revision shows at once.
    #[test]
    fn a_finished_picture_or_no_revision_shows_the_box_at_once() {
        let lock = Lock::default();
        lock.retired(1);
        lock.draw(outline(Some(2)));
        lock.retired(2);
        assert_eq!(lock.shown(), [Some(2)]);
        lock.draw(outline(Some(3)));
        lock.draw(outline(None));
        assert_eq!(lock.shown(), [Some(2), None]);
        lock.presented(3);
        assert_eq!(lock.shown(), [Some(2), None], "the waiting one was dropped");
        lock.draw(outline(Some(7)));
        lock.flush();
        assert_eq!(lock.shown(), [Some(2), None, Some(7)], "overdue");
    }
    /// The engine's present sync names the picture by its stamp; a lock
    /// gone with its window ignores it.
    #[test]
    fn the_present_sync_presents_by_stamp() {
        let lock = Lock::default();
        lock.retired(1);
        lock.draw(outline(Some(2)));
        let sync = lock.sync();
        let stamp = |revision| pm_engine_service::Stamp {
            generation: 1,
            doc_id: 1,
            revision,
            sequence: 9,
        };
        sync(stamp(2));
        assert_eq!(lock.shown(), [Some(2)]);
        drop(lock);
        sync(stamp(3));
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
        lock.retired(4);
        lock.draw(step(1));
        lock.draw(step(2));
        lock.presented(9);
        assert!(lock.shown().is_empty(), "no revision yet: never ahead");
        lock.resolve(2, 6);
        lock.presented(5);
        assert!(lock.shown().is_empty());
        lock.presented(6);
        assert_eq!(lock.shown(), [Some(6)], "step 1 went out in step 2");
        lock.draw(step(3));
        lock.abandon(3);
        lock.presented(7);
        assert_eq!(lock.shown(), [Some(6)]);
        // An answer that comes after its picture finished shows at once.
        lock.draw(step(4));
        lock.retired(8);
        lock.resolve(4, 8);
        assert_eq!(lock.shown(), [Some(6), Some(8)]);
    }
}
