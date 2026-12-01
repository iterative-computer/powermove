//! The viewer's on-canvas outline and handles as Core Animation shape
//! layers over the picture, set on the main thread whenever the gizmo
//! changes. A drag's box therefore follows the pointer at the pointer's pace
//! however long the engine takes to draw the picture under it (the picture
//! follows on its own frames). Guides and safe areas stay in the engine's
//! overlay.
use objc2::{msg_send, rc::Retained, runtime::AnyObject};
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
                Shape::To(to) => {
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
        let groups = drawing(lines, marks, at, scale);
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
}
