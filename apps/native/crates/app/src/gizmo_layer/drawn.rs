//! The outline painted by GPUI: what belongs over the picture on screen is
//! kept here and painted right after that picture, in the same frame.
use super::*;
use gpui::{
    Bounds, BoxShadow, Corners, Hsla, PaintQuad, PathBuilder, Pixels, Point, Rgba, Window, point,
    px, size,
};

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
    /// Asks for a frame when they change without a new picture: also off the
    /// main thread, with the kernel's answer to a drag step.
    wake: Option<async_channel::Sender<()>>,
}
impl GizmoLayer {
    /// Where they stand and how fine the pixels are is asked when they are
    /// painted: the picture under them is placed then too.
    pub fn set(&mut self, lines: &[OverlayLine], marks: &[Mark], _: Placement, _: f64) {
        (self.lines, self.marks) = (lines.to_vec(), marks.to_vec());
        self.changed();
    }
    pub fn clear(&mut self) {
        self.lines.clear();
        self.marks.clear();
        self.changed();
    }
    fn changed(&self) {
        if let Some(wake) = &self.wake {
            let _ = wake.try_send(());
        }
    }
}
/// The longest a picture waits for the kernel to say which drag step it shows:
/// the engine may have drawn it before that answer is here.
const ANSWER_AT_MOST: std::time::Duration = std::time::Duration::from_millis(100);
impl Lock {
    /// Main thread: from now on drawings are kept for the viewer's picture,
    /// and `wake` hears when they change.
    pub fn attach(&self, wake: Option<&async_channel::Sender<()>>) {
        let mut l = self.0.0.lock().unwrap();
        l.layer.get_or_insert_default().wake = wake.cloned();
    }
    /// Main thread, before a frame: whether the picture of `stamp` at `time`
    /// goes on screen with that frame, and with it the newest drawing of its
    /// revision or an earlier one. Not yet while the picture is held or may
    /// be of a drag step not answered yet, unless it has `waited` too long.
    pub fn takes(
        &self,
        stamp: pm_engine_service::Stamp,
        time: i64,
        waited: std::time::Duration,
    ) -> bool {
        let mut l = self.0.0.lock().unwrap();
        l.on_screen = time;
        if waited < HELD_AT_MOST && l.held.is_some_and(|held| same(held, time)) {
            return false;
        }
        let news = l.finished.is_none_or(|f| stamp.revision > f);
        let known = |w: &Waiting| w.revision == Some(stamp.revision);
        let asked = |w: &Waiting| w.revision.is_none() && w.step == l.sent;
        let unanswered = l.waiting.iter().any(asked);
        if waited < ANSWER_AT_MOST && news && unanswered && !l.waiting.iter().any(known) {
            return false;
        }
        l.finished = l.finished.max(Some(stamp.revision));
        // The frame that shows them is this one.
        let wake = l.layer.as_mut().and_then(|layer| layer.wake.take());
        l.picture(stamp, time);
        l.show_through(Some(stamp.revision), "present");
        if let Some(layer) = l.layer.as_mut() {
            layer.wake = wake;
        }
        true
    }
    /// Paints them over the composition, which stands in `canvas` (window
    /// points).
    pub fn paint(&self, canvas: Bounds<Pixels>, window: &mut Window) {
        let l = self.0.0.lock().unwrap();
        let Some(layer) = &l.layer else { return };
        let scale = f64::from(window.scale_factor());
        // The shared geometry counts up: from the window's top edge, so that
        // its pixel grid is the window's.
        let at = Placement {
            origin: [canvas.origin.x, canvas.origin.y].map(|v| f64::from(f32::from(v))),
            size: [canvas.size.width, canvas.size.height].map(|v| f64::from(f32::from(v))),
            view: [0., 0.],
        };
        for (look, draws) in drawing(&layer.lines, &layer.marks, at, scale) {
            paint(&look, &draws, scale, window);
        }
    }
}

/// The document's colours are linear Display P3; the window takes sRGB.
fn colour([r, g, b, a]: [f32; 4]) -> Hsla {
    let linear = [
        1.224_940_2 * r - 0.224_940_2 * g,
        -0.042_056_95 * r + 1.042_056_9 * g,
        -0.019_637_55 * r - 0.078_636_04 * g + 1.098_273_6 * b,
    ];
    let [r, g, b] = linear.map(|c| {
        let c = c.clamp(0., 1.);
        if c <= 0.003_130_8 {
            c * 12.92
        } else {
            1.055 * c.powf(1. / 2.4) - 0.055
        }
    });
    gpui::rgb_to_hsla(Rgba::new(r, g, b, a))
}
fn shade(opacity: f32) -> Hsla {
    gpui::hsla(0., 0., 0., opacity)
}
fn place(x: f64, y: f64) -> Point<Pixels> {
    point(px(x as f32), px(-y as f32))
}
/// The upright rectangle between two corners, `grow` wider all round.
fn upright(a: (f64, f64), b: (f64, f64), grow: f64) -> Bounds<Pixels> {
    let (left, right) = (a.0.min(b.0) - grow, a.0.max(b.0) + grow);
    let (top, bottom) = (-a.1.max(b.1) - grow, -a.1.min(b.1) + grow);
    Bounds::new(
        point(px(left as f32), px(top as f32)),
        size(px((right - left) as f32), px((bottom - top) as f32)),
    )
}
/// Upright, with the corners as round as given: painted as a quad, whose
/// edges are whole pixels.
fn quad_of(draw: &Draw) -> Option<((f64, f64), (f64, f64), f64)> {
    let rect = |r: NSRect| {
        let NSPoint { x, y } = r.origin;
        ((x, y), (x + r.size.width, y + r.size.height))
    };
    match *draw {
        Draw::Rect(r) => Some((rect(r).0, rect(r).1, 0.)),
        Draw::Ellipse(r) => Some((rect(r).0, rect(r).1, r.size.width / 2.)),
        Draw::RoundQuad(q, round) if (q[1] - q[3]).abs() < 1e-6 => {
            Some(((q[0], q[1]), (q[4], q[5]), round))
        }
        _ => None,
    }
}
/// The corners of what isn't upright, and how round they are.
fn corners(draw: &Draw) -> (Vec<(f64, f64)>, f64) {
    let pairs = |q: &[f64]| q.chunks_exact(2).map(|p| (p[0], p[1])).collect();
    match draw {
        Draw::Line(q) => (pairs(q), 0.),
        Draw::Triangle(q) => (pairs(q), 0.),
        Draw::Quad(q) => (pairs(q), 0.),
        Draw::RoundQuad(q, round) => (pairs(q), *round),
        Draw::Rect(_) | Draw::Ellipse(_) => (vec![], 0.),
    }
}
fn paint_path(mut path: PathBuilder, draw: &Draw, ink: Hsla, window: &mut Window) {
    let (corners, round) = corners(draw);
    let n = corners.len();
    let toward = |a: (f64, f64), b: (f64, f64), by: f64| {
        let long = (b.0 - a.0).hypot(b.1 - a.1).max(1e-9);
        (a.0 + (b.0 - a.0) / long * by, a.1 + (b.1 - a.1) / long * by)
    };
    for (i, &corner) in corners.iter().enumerate() {
        let (before, after) = (corners[(i + n - 1) % n], corners[(i + 1) % n]);
        let (enter, leave) = (toward(corner, before, round), toward(corner, after, round));
        if i == 0 {
            path.move_to(place(enter.0, enter.1));
        } else {
            path.line_to(place(enter.0, enter.1));
        }
        if round > 0. {
            // A quarter circle, as near as a cubic comes to one.
            let (a, b) = (
                toward(corner, before, round * 0.4477),
                toward(corner, after, round * 0.4477),
            );
            path.cubic_bezier_to(place(leave.0, leave.1), place(a.0, a.1), place(b.0, b.1));
        }
    }
    if !matches!(draw, Draw::Line(_)) {
        path.close();
    }
    if let Ok(path) = path.build() {
        window.paint_path(path, ink);
    }
}
/// A soft dark shadow under a shape, or under its stroke when it has no fill.
fn shadow(halo: Halo, draw: &Draw, stroke: Option<f64>, window: &mut Window) {
    let cast = |bounds: Bounds<Pixels>, round: f64, window: &mut Window| {
        window.paint_drop_shadows(
            bounds,
            Corners::all(px(round as f32)),
            0.,
            &[BoxShadow {
                color: shade(halo.opacity).into(),
                offset: point(px(0.), px(halo.offset)),
                blur_radius: px(halo.radius),
                spread_radius: px(0.),
                inset: false,
            }],
        );
    };
    match (draw, stroke) {
        (Draw::Line([x0, y0, x1, y1]), _) if x0 == x1 || y0 == y1 => cast(
            upright((*x0, *y0), (*x1, *y1), stroke.unwrap_or(0.) / 2.),
            0.,
            window,
        ),
        (Draw::Quad(q) | Draw::RoundQuad(q, _), None) => {
            // As large as the turned square: under it, the turn doesn't show.
            let (x, y) = ((q[0] + q[4]) / 2., (q[1] + q[5]) / 2.);
            let half = (q[2] - q[0]).hypot(q[3] - q[1]) / 2.;
            cast(upright((x, y), (x, y), half), half / 2., window)
        }
        _ if let (Some((a, b, round)), None) = (quad_of(draw), stroke) => {
            cast(upright(a, b, 0.), round, window)
        }
        _ => {
            // Strokes one over another, wider and fainter: soft at any turn.
            const STEPS: usize = 4;
            for step in 1..=STEPS {
                let wide =
                    stroke.unwrap_or(0.) + 2. * f64::from(halo.radius) * step as f64 / STEPS as f64;
                let ink = shade(halo.opacity / STEPS as f32);
                stroke_of(draw, wide, ink, window);
            }
        }
    }
}
fn stroke_of(draw: &Draw, width: f64, ink: Hsla, window: &mut Window) {
    match quad_of(draw) {
        Some((a, b, round)) => {
            let round = if round > 0. { round + width / 2. } else { 0. };
            window.paint_quad(
                PaintQuad::new(upright(a, b, width / 2.))
                    .corner_radii(px(round as f32))
                    .border_widths(px(width as f32))
                    .border_color(ink),
            )
        }
        None => paint_path(PathBuilder::stroke(px(width as f32)), draw, ink, window),
    }
}
/// Paints one look's shapes. Level and plumb strokes are whole pixels wide,
/// and as long as makes them meet in a corner.
fn paint(look: &Look, draws: &[Draw], scale: f64, window: &mut Window) {
    let width = stroke_width(f64::from(look.width), scale);
    if let Some(halo) = look.halo {
        for draw in draws {
            shadow(halo, draw, look.fill.is_none().then_some(width), window);
        }
    }
    if let Some(fill) = look.fill.map(colour) {
        for draw in draws {
            match quad_of(draw) {
                Some((a, b, round)) => window.paint_quad(
                    PaintQuad::new(upright(a, b, 0.))
                        .corner_radii(px(round as f32))
                        .background(fill),
                ),
                None if matches!(draw, Draw::Line(_)) => {}
                None => paint_path(PathBuilder::fill(), draw, fill, window),
            }
        }
    }
    let Some(ink) = look.stroke.map(colour) else {
        return;
    };
    // The window can't invert what is under it: a dark edge makes the white
    // stroke show on any picture.
    let edge = look.invert.then(|| (shade(0.5), 2. / scale));
    for (ink, wider) in edge.into_iter().chain([(ink, 0.)]) {
        for draw in draws {
            match *draw {
                Draw::Line([x0, y0, x1, y1]) if x0 == x1 || y0 == y1 => {
                    let whole = (width * scale).round().max(1.) / scale;
                    let on = |v: f64| snap(v, width, scale);
                    let line = upright((on(x0), on(y0)), (on(x1), on(y1)), (whole + wider) / 2.);
                    window.paint_quad(PaintQuad::new(line).background(ink));
                }
                _ => stroke_of(draw, width + wider, ink, window),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// A picture of a drag step the kernel has not answered yet waits for the
    /// answer, so that the box of that step goes on screen with it; an answer
    /// that comes too late still asks for a frame.
    #[test]
    fn a_step_and_its_picture_are_seen_together() {
        let (wake, woken) = async_channel::bounded(1);
        let lock = Lock::default();
        lock.attach(Some(&wake));
        let at = Placement {
            origin: [0.; 2],
            size: [100.; 2],
            view: [100.; 2],
        };
        let draw = |depicts, x| {
            lock.draw(Drawing {
                depicts,
                time: None,
                lines: vec![OverlayLine {
                    ends: [x, 0., x, 1.],
                    color: [1.; 4],
                }],
                marks: vec![],
                at: Some(at),
                scale: 1.,
                since: Instant::now(),
            })
        };
        let takes = |revision, waited| {
            let stamp = pm_engine_service::Stamp {
                generation: 1,
                doc_id: 1,
                revision,
                sequence: revision,
            };
            lock.takes(stamp, 0, Duration::from_millis(waited))
        };
        let x = || lock.0.0.lock().unwrap().layer.as_ref().unwrap().lines[0].ends[0];
        draw(Depicts::Now, 0.);
        assert!(takes(1, 0));
        let _ = woken.try_recv();

        draw(Depicts::Step(1), 0.1);
        lock.sent(1);
        // The pointer runs far ahead of a slow answer.
        (2..40).for_each(|step| draw(Depicts::Step(step), 0.9));
        assert!(!takes(2, 0), "which step is it?");
        assert_eq!(x(), 0.);
        lock.resolve(1, 2);
        assert!(takes(2, 5));
        assert_eq!(x(), 0.1);
        assert!(woken.is_empty(), "the frame is under way");

        draw(Depicts::Step(40), 0.2);
        lock.sent(40);
        assert!(takes(3, 110), "it waits no longer");
        assert_eq!(x(), 0.1);
        lock.resolve(40, 3);
        assert_eq!(x(), 0.2);
        assert!(woken.try_recv().is_ok(), "a frame for the late box");
    }
}
