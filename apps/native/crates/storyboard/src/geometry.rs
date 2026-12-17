//! Geometry in canvas units (points at zoom 1, y down): element boxes, arrow
//! paths and heads, hit testing, marquee selection and snapping.
//!
//! An arrow end attached to an element sits at the midpoint of one of its
//! sides; `auto` picks the side facing the other end. A curved arrow is a
//! cubic Bézier whose handles leave each attached end perpendicular to its
//! side, as long as half the distance between the ends (capped), so short
//! arrows stay nearly straight and never loop; between two free points it
//! bows gently to the left of its way. A straight arrow is the segment
//! between its ends.
use kurbo::{
    CubicBez, Line, ParamCurve, ParamCurveArclen, ParamCurveExtrema, PathSeg, Point, Rect, Vec2,
};

use crate::model::{Anchor, Arrow, ArrowStyle, Document, Element, End, Kind, Side};

/// The stroke width arrows are drawn and hit with, in canvas units.
pub const ARROW_WIDTH: f64 = 2.;
/// The longest a curved arrow's handle grows, in canvas units.
pub const MAX_REACH: f64 = 280.;
/// How far a curved arrow between two free points bows, as a share of its
/// length: its handles stand off this much (at most half [`MAX_REACH`]) and
/// the arc rises three quarters of that.
const BOW: f64 = 0.2;

/// Where an arrow end sits: its point and, when attached, the side it leaves.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Port {
    pub point: Point,
    /// Never `Side::Auto`; `None` for a free end.
    pub side: Option<Side>,
}

/// An arrow's drawn geometry.
#[derive(Clone, Debug, PartialEq)]
pub struct ArrowPath {
    pub from: Port,
    pub to: Port,
    /// The path from end to tip.
    pub curve: PathSeg,
    /// The path to stroke: `curve` without the part under the head.
    pub shaft: PathSeg,
    /// The head's triangle: tip, then the base's two corners.
    pub head: [Point; 3],
    /// Where a label sits: halfway along the path.
    pub label: Point,
}

/// The outward unit normal of a side.
pub fn normal(side: Side) -> Vec2 {
    match side {
        Side::Top => Vec2::new(0., -1.),
        Side::Right => Vec2::new(1., 0.),
        Side::Bottom => Vec2::new(0., 1.),
        Side::Left => Vec2::new(-1., 0.),
        Side::Auto => Vec2::ZERO,
    }
}

/// The midpoint of a side of `rect` (its centre for `Auto`).
pub fn side_point(rect: Rect, side: Side) -> Point {
    let c = rect.center();
    match side {
        Side::Top => Point::new(c.x, rect.y0),
        Side::Right => Point::new(rect.x1, c.y),
        Side::Bottom => Point::new(c.x, rect.y1),
        Side::Left => Point::new(rect.x0, c.y),
        Side::Auto => c,
    }
}

/// The side of `rect` facing `toward`: the one a ray from its centre leaves through.
pub fn facing(rect: Rect, toward: Point) -> Side {
    let d = toward - rect.center();
    let (hw, hh) = (
        (rect.width() / 2.).max(1e-9),
        (rect.height() / 2.).max(1e-9),
    );
    if d.x.abs() * hh >= d.y.abs() * hw {
        if d.x >= 0. { Side::Right } else { Side::Left }
    } else if d.y >= 0. {
        Side::Bottom
    } else {
        Side::Top
    }
}

/// The side after `side`, counter-clockwise (right → top → left → bottom).
fn turn(side: Side) -> Side {
    match side {
        Side::Right => Side::Top,
        Side::Top => Side::Left,
        Side::Left => Side::Bottom,
        Side::Bottom | Side::Auto => Side::Right,
    }
}

/// The box an attached end refers to: `None` when the element is missing.
fn target(document: &Document, end: &End) -> Option<Option<Rect>> {
    match end {
        End::Element { element, .. } => document.element(*element).map(|e| Some(e.rect())),
        End::Point { .. } => Some(None),
    }
}

/// Both ends' ports, or `None` when an end's element is missing.
pub fn ports(document: &Document, arrow: &Arrow) -> Option<(Port, Port)> {
    Some(resolve_ports(
        &arrow.from,
        target(document, &arrow.from)?,
        &arrow.to,
        target(document, &arrow.to)?,
    ))
}

/// The ports of two ends, given the boxes of the elements they attach to.
/// The canvas uses it for an arrow being drawn, before it is in the document.
pub fn resolve_ports(
    from: &End,
    from_box: Option<Rect>,
    to: &End,
    to_box: Option<Rect>,
) -> (Port, Port) {
    let side_of = |end: &End| match end {
        End::Element { side, .. } => Some(*side),
        End::Point { .. } => None,
    };
    let (mut from_side, mut to_side) = (side_of(from), side_of(to));
    // A loop from an element to itself leaves one side and comes back to the next.
    if let (Some(a), Some(b)) = (from.attached(), to.attached())
        && a == b
    {
        match (from_side, to_side) {
            (Some(Side::Auto), Some(Side::Auto)) => {
                (from_side, to_side) = (Some(Side::Right), Some(Side::Top))
            }
            (Some(Side::Auto), Some(s)) => from_side = Some(turn(turn(turn(s)))),
            (Some(s), Some(Side::Auto)) => to_side = Some(turn(s)),
            _ => {}
        }
    }
    let aim = |end: &End, rect: Option<Rect>, side: Option<Side>| match (end, rect, side) {
        (End::Point { x, y, .. }, _, _) => Point::new(*x, *y),
        (_, Some(rect), Some(side)) => side_point(rect, side),
        _ => Point::ZERO,
    };
    let from_aim = aim(from, from_box, from_side);
    let to_aim = aim(to, to_box, to_side);
    let port = |end: &End, rect: Option<Rect>, side: Option<Side>, toward: Point| match (
        end, rect, side,
    ) {
        (End::Element { .. }, Some(rect), Some(side)) => {
            let side = if side == Side::Auto {
                facing(rect, toward)
            } else {
                side
            };
            Port {
                point: side_point(rect, side),
                side: Some(side),
            }
        }
        _ => Port {
            point: aim(end, rect, side),
            side: None,
        },
    };
    (
        port(from, from_box, from_side, to_aim),
        port(to, to_box, to_side, from_aim),
    )
}

/// The path between two ports in a style.
pub fn curve(from: Port, to: Port, style: ArrowStyle) -> PathSeg {
    let line = PathSeg::Line(Line::new(from.point, to.point));
    if style == ArrowStyle::Straight {
        return line;
    }
    let n0 = from.side.map_or(Vec2::ZERO, normal);
    let n1 = to.side.map_or(Vec2::ZERO, normal);
    if n0 == Vec2::ZERO && n1 == Vec2::ZERO {
        let way = to.point - from.point;
        let length = way.hypot();
        if length < 1e-9 {
            return line;
        }
        let bow = Vec2::new(way.y, -way.x) / length * (length * BOW).min(MAX_REACH / 2.);
        return PathSeg::Cubic(CubicBez::new(
            from.point,
            from.point + way / 3. + bow,
            to.point - way / 3. + bow,
            to.point,
        ));
    }
    let reach = (from.point.distance(to.point) / 2.).min(MAX_REACH);
    PathSeg::Cubic(CubicBez::new(
        from.point,
        from.point + n0 * reach,
        to.point + n1 * reach,
        to.point,
    ))
}

/// The length of an arrowhead for a stroke `width`: it grows gently with it.
pub fn head_length(width: f64) -> f64 {
    9. + 1.5 * width
}

/// An arrowhead: the tip, then the base's two corners. `direction` points
/// along the arrow at its tip.
pub fn arrowhead(tip: Point, direction: Vec2, width: f64) -> [Point; 3] {
    triangle(tip, direction, head_length(width))
}

/// An arrowhead `length` long: the tip, then the base's two corners.
fn triangle(tip: Point, direction: Vec2, length: f64) -> [Point; 3] {
    let d = if direction.hypot() > 1e-9 {
        direction.normalize()
    } else {
        Vec2::new(1., 0.)
    };
    let base = tip - d * length;
    let n = Vec2::new(-d.y, d.x) * (length * 0.4);
    [tip, base + n, base - n]
}

/// The path's direction where it ends.
fn end_direction(curve: &PathSeg) -> Vec2 {
    match curve {
        PathSeg::Line(l) => l.p1 - l.p0,
        PathSeg::Quad(q) => [q.p2 - q.p1, q.p2 - q.p0]
            .into_iter()
            .find(|v| v.hypot() > 1e-9)
            .unwrap_or(Vec2::ZERO),
        PathSeg::Cubic(c) => [c.p3 - c.p2, c.p3 - c.p1, c.p3 - c.p0]
            .into_iter()
            .find(|v| v.hypot() > 1e-9)
            .unwrap_or(Vec2::ZERO),
    }
}

/// The shaft to stroke and the head of `curve` with a head `length` long
/// on its end: a curve no longer than that is all head.
pub fn shaft_and_head(curve: &PathSeg, length: f64) -> (PathSeg, [Point; 3]) {
    let total = curve.arclen(1e-3);
    let tip = curve.end();
    if total > length {
        let t = curve.inv_arclen(total - length, 1e-3);
        let shaft = curve.subsegment(0. ..t);
        let direction = tip - shaft.end();
        let direction = if direction.hypot() > 1e-9 {
            direction
        } else {
            end_direction(curve)
        };
        (shaft, triangle(tip, direction, length))
    } else {
        (
            curve.subsegment(0. ..0.),
            triangle(tip, end_direction(curve), length),
        )
    }
}

/// An arrow's path, shaft, head and label point for its ports.
pub fn arrow_path_between(from: Port, to: Port, style: ArrowStyle, width: f64) -> ArrowPath {
    let curve = curve(from, to, style);
    let length = curve.arclen(1e-3);
    let (shaft, head) = shaft_and_head(&curve, head_length(width));
    let label = if length > 1e-9 {
        curve.eval(curve.inv_arclen(length / 2., 1e-3))
    } else {
        curve.start()
    };
    ArrowPath {
        from,
        to,
        curve,
        shaft,
        head,
        label,
    }
}

/// An arrow element's geometry, or `None` when it is not an arrow or an
/// end's element is missing.
pub fn arrow_path(document: &Document, element: &Element) -> Option<ArrowPath> {
    let Kind::Arrow(arrow) = &element.kind else {
        return None;
    };
    let (from, to) = ports(document, arrow)?;
    Some(arrow_path_between(from, to, arrow.style, ARROW_WIDTH))
}

/// The box an arrow's path and head cover, with half its stroke round them,
/// rounded out to whole units.
pub fn path_box(path: &ArrowPath, width: f64) -> Rect {
    let mut rect = path.curve.bounding_box();
    for p in path.head {
        rect = rect.union_pt(p);
    }
    rect.inflate(width / 2., width / 2.).expand()
}

/// An element's box: what it covers on the canvas.
pub fn bounds(element: &Element) -> Rect {
    element.rect()
}

/// The union of the boxes of `ids` (missing ids skipped).
pub fn union(document: &Document, ids: impl IntoIterator<Item = crate::Id>) -> Option<Rect> {
    ids.into_iter()
        .filter_map(|id| document.element(id))
        .map(bounds)
        .reduce(|a, b| a.union(b))
}

/// The box round everything on the canvas, for zoom to fit and a picture
/// of the whole board: every element, and the point of every open thread
/// pinned to the canvas (a thread on an element sits inside it; a resolved
/// one is hidden).
pub fn content_bounds(document: &Document) -> Option<Rect> {
    let pins = document
        .comments()
        .iter()
        .filter(|c| !c.resolved)
        .filter_map(|c| match c.on {
            Anchor::Canvas { x, y, .. } => Some(Rect::new(x, y, x, y)),
            Anchor::Element { .. } => None,
        });
    document
        .elements()
        .iter()
        .map(bounds)
        .chain(pins)
        .reduce(|a, b| a.union(b))
}

/// The space [`free_place`] leaves between what it places and what is
/// already on the canvas, as dropped files are spaced.
pub const GUTTER: f64 = 24.;

/// Where something the size of `want` goes on `document`, nearest to
/// `want`, covering nothing there (arrows pass over) nor any of `taken`
/// (places spoken for that the document doesn't hold), at least a
/// [`GUTTER`] from each: `want` itself when that is clear, else snapped to
/// the gutter beside something, lined up with its edge or with `want`,
/// else past the right of everything.
pub fn free_place(document: &Document, want: Rect, taken: &[Rect]) -> Rect {
    let boxes: Vec<Rect> = document
        .elements()
        .iter()
        .filter(|e| !e.is_arrow())
        .map(bounds)
        .chain(taken.iter().copied())
        .collect();
    // A gutter apart is clear, and rounding to whole units may take half a
    // unit of it.
    let reach = GUTTER - 0.5;
    let clear = |r: &Rect| {
        let room = r.inflate(reach, reach);
        !boxes
            .iter()
            .any(|b| room.x0 < b.x1 && b.x0 < room.x1 && room.y0 < b.y1 && b.y0 < room.y1)
    };
    if clear(&want) {
        return want;
    }
    let size = want.size();
    let at = |x: f64, y: f64| Rect::from_origin_size((x.round(), y.round()), size);
    let mut spots = Vec::with_capacity(boxes.len() * 8 + 1);
    for b in &boxes {
        for y in [want.y0, b.y0] {
            spots.push(at(b.x1 + GUTTER, y));
            spots.push(at(b.x0 - GUTTER - size.width, y));
        }
        for x in [want.x0, b.x0] {
            spots.push(at(x, b.y1 + GUTTER));
            spots.push(at(x, b.y0 - GUTTER - size.height));
        }
    }
    if let Some(all) = boxes.iter().copied().reduce(|a, b| a.union(b)) {
        spots.push(at(all.x1 + GUTTER, want.y0));
    }
    let centre = want.center();
    let far = |r: &Rect| (r.center() - centre).hypot2();
    spots.sort_by(|a, b| far(a).total_cmp(&far(b)));
    spots.into_iter().find(|r| clear(r)).unwrap_or(want)
}

/// Rewrites every arrow's box from its path.
pub(crate) fn refresh_arrows(document: &mut Document) {
    let boxes: Vec<(usize, Rect)> = document
        .elements
        .iter()
        .enumerate()
        .filter_map(|(i, e)| arrow_path(document, e).map(|p| (i, path_box(&p, ARROW_WIDTH))))
        .collect();
    for (i, rect) in boxes {
        set_box(&mut document.elements[i], rect);
    }
}

pub(crate) fn set_box(element: &mut Element, rect: Rect) {
    element.x = rect.x0;
    element.y = rect.y0;
    element.w = rect.width();
    element.h = rect.height();
}

/// A corner of a box: where its resize handles sit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Corner {
    TopLeft,
    TopRight,
    BottomRight,
    BottomLeft,
}

impl Corner {
    pub const ALL: [Corner; 4] = [
        Corner::TopLeft,
        Corner::TopRight,
        Corner::BottomRight,
        Corner::BottomLeft,
    ];

    /// The corner's point on `rect`.
    pub fn of(self, rect: Rect) -> Point {
        match self {
            Corner::TopLeft => Point::new(rect.x0, rect.y0),
            Corner::TopRight => Point::new(rect.x1, rect.y0),
            Corner::BottomRight => Point::new(rect.x1, rect.y1),
            Corner::BottomLeft => Point::new(rect.x0, rect.y1),
        }
    }

    /// The corner across from this one, which stays put while this one drags.
    pub fn opposite(self) -> Corner {
        match self {
            Corner::TopLeft => Corner::BottomRight,
            Corner::TopRight => Corner::BottomLeft,
            Corner::BottomRight => Corner::TopLeft,
            Corner::BottomLeft => Corner::TopRight,
        }
    }
}

/// Which end of an arrow.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ArrowEnd {
    From,
    To,
}

/// The part of an element a point is over, so the canvas can pick a cursor.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Part {
    /// The element itself: a box, an arrow's path or head, a sketch's
    /// strokes, a frame's empty area.
    Body,
    /// A frame's title strip, above its top edge.
    Title,
    /// The resize handle at a corner of a selected element.
    Corner(Corner),
    /// The handle at an end of a selected arrow.
    End(ArrowEnd),
}

/// What is under a point: the element and the part of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Hit {
    pub id: crate::Id,
    pub part: Part,
}

/// How hit testing reads the pointer. Distances are screen points; they are
/// divided by `zoom`, so targets keep their size on screen at any zoom.
#[derive(Clone, Copy, Debug)]
pub struct HitTest<'a> {
    pub zoom: f64,
    /// How far from an edge, a path or a stroke the pointer still hits it.
    pub tolerance: f64,
    /// The radius round a handle that hits it.
    pub handle: f64,
    /// The height of a frame's title strip.
    pub title: f64,
    /// The elements showing handles, front-most handles winning.
    pub selected: &'a [crate::Id],
}

impl<'a> HitTest<'a> {
    /// The canvas's defaults at `zoom`, with no handles showing.
    pub fn new(zoom: f64) -> HitTest<'a> {
        HitTest {
            zoom,
            tolerance: 4.,
            handle: 7.,
            title: 24.,
            selected: &[],
        }
    }

    pub fn with_selection(self, selected: &'a [crate::Id]) -> HitTest<'a> {
        HitTest { selected, ..self }
    }

    fn scale(&self) -> f64 {
        1. / self.zoom.max(1e-6)
    }
}

/// The front-most thing under `point`: a handle of a selected element first,
/// then elements front to back. An element in a frame wins over the frame
/// (it is in front of it); locked elements hit like any other.
pub fn hit_test(document: &Document, point: Point, test: &HitTest<'_>) -> Option<Hit> {
    handle_at(document, point, test).or_else(|| hits(document, point, test).into_iter().next())
}

/// Every element under `point`, front to back, without handles: for picking
/// what lies beneath, and for drop targets.
pub fn hits(document: &Document, point: Point, test: &HitTest<'_>) -> Vec<Hit> {
    let s = test.scale();
    let tolerance = test.tolerance * s;
    document
        .elements()
        .iter()
        .rev()
        .filter_map(|element| {
            if element.is_frame() {
                let strip = Rect::new(
                    element.x,
                    element.y - test.title * s,
                    element.x + element.w,
                    element.y,
                );
                if strip.contains(point) {
                    return Some(Hit {
                        id: element.id,
                        part: Part::Title,
                    });
                }
            }
            body_hit(document, element, point, tolerance).then_some(Hit {
                id: element.id,
                part: Part::Body,
            })
        })
        .collect()
}

/// The handle of a selected element under `point`.
fn handle_at(document: &Document, point: Point, test: &HitTest<'_>) -> Option<Hit> {
    let radius = test.handle * test.scale();
    let mut selected: Vec<(usize, &Element)> = test
        .selected
        .iter()
        .filter_map(|id| document.position(*id).map(|p| (p, &document.elements()[p])))
        .collect();
    selected.sort_by_key(|(position, _)| std::cmp::Reverse(*position));
    for (_, element) in selected {
        if let Some(path) = arrow_path(document, element) {
            for (end, at) in [
                (ArrowEnd::To, path.to.point),
                (ArrowEnd::From, path.from.point),
            ] {
                if at.distance(point) <= radius {
                    return Some(Hit {
                        id: element.id,
                        part: Part::End(end),
                    });
                }
            }
        } else if !element.is_arrow()
            && let Some(corner) = corner_at(element.rect(), point, radius)
        {
            return Some(Hit {
                id: element.id,
                part: Part::Corner(corner),
            });
        }
    }
    None
}

/// The corner of `rect` within `radius` of `point`, the nearest when several are.
pub fn corner_at(rect: Rect, point: Point, radius: f64) -> Option<Corner> {
    Corner::ALL
        .into_iter()
        .map(|corner| (corner, corner.of(rect).distance(point)))
        .filter(|(_, distance)| *distance <= radius)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(corner, _)| corner)
}

/// Whether `point` is on the element's body, within `tolerance`.
fn body_hit(document: &Document, element: &Element, point: Point, tolerance: f64) -> bool {
    match &element.kind {
        Kind::Arrow(_) => {
            let Some(path) = arrow_path(document, element) else {
                return false;
            };
            let reach = tolerance + ARROW_WIDTH / 2.;
            if !element.rect().inflate(reach, reach).contains(point) {
                return false;
            }
            use kurbo::ParamCurveNearest;
            path.curve.nearest(point, 1e-3).distance_sq <= reach * reach
                || in_triangle(path.head, point, tolerance)
        }
        Kind::Sketch(sketch) => {
            if !element.rect().inflate(tolerance, tolerance).contains(point) {
                return false;
            }
            let local = point - Vec2::new(element.x, element.y);
            sketch.strokes.iter().any(|stroke| {
                let reach = tolerance + stroke.width / 2.;
                match stroke.points.as_slice() {
                    [] => false,
                    [only] => Point::new(only[0], only[1]).distance(local) <= reach,
                    points => points.windows(2).any(|pair| {
                        let line = Line::new((pair[0][0], pair[0][1]), (pair[1][0], pair[1][1]));
                        segment_distance(line, local) <= reach
                    }),
                }
            })
        }
        Kind::Shape(shape) => {
            let rect = element.rect();
            let c = rect.center();
            let (rx, ry) = (
                rect.width() / 2. + tolerance,
                rect.height() / 2. + tolerance,
            );
            let (dx, dy) = ((point.x - c.x).abs(), (point.y - c.y).abs());
            match shape.shape {
                crate::ShapeKind::Rectangle => rect.inflate(tolerance, tolerance).contains(point),
                crate::ShapeKind::Ellipse => (dx / rx).powi(2) + (dy / ry).powi(2) <= 1.,
                crate::ShapeKind::Diamond => dx / rx + dy / ry <= 1.,
            }
        }
        _ => element.rect().inflate(tolerance, tolerance).contains(point),
    }
}

fn segment_distance(line: Line, point: Point) -> f64 {
    let d = line.p1 - line.p0;
    let length = d.hypot2();
    if length == 0. {
        return line.p0.distance(point);
    }
    let t = ((point - line.p0).dot(d) / length).clamp(0., 1.);
    (line.p0 + d * t).distance(point)
}

fn in_triangle(triangle: [Point; 3], point: Point, tolerance: f64) -> bool {
    let [a, b, c] = triangle;
    let side = |p: Point, q: Point| (q - p).cross(point - p);
    let (d1, d2, d3) = (side(a, b), side(b, c), side(c, a));
    let inside = !((d1 < 0. || d2 < 0. || d3 < 0.) && (d1 > 0. || d2 > 0. || d3 > 0.));
    inside
        || [(a, b), (b, c), (c, a)]
            .iter()
            .any(|(p, q)| segment_distance(Line::new(*p, *q), point) <= tolerance)
}

/// The elements a marquee `rect` fully contains, back to front (as Figma
/// selects). A frame stands for its elements, and locked elements are left out.
pub fn elements_in(document: &Document, rect: Rect) -> Vec<crate::Id> {
    let inside = |e: &Element| !e.locked && rect.contains_rect(e.rect());
    let frames: std::collections::HashSet<crate::Id> = document
        .elements()
        .iter()
        .filter(|e| e.is_frame() && inside(e))
        .map(|e| e.id)
        .collect();
    document
        .elements()
        .iter()
        .filter(|e| inside(e) && !e.frame.is_some_and(|f| frames.contains(&f)))
        .map(|e| e.id)
        .collect()
}

/// An axis a guide runs along.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Axis {
    /// A vertical guide at `x = at`.
    X,
    /// A horizontal guide at `y = at`.
    Y,
}

/// A snapping guide: the line the snapped edges or centres share, from one
/// end of the boxes that share it to the other.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Guide {
    pub axis: Axis,
    pub at: f64,
    pub from: f64,
    pub to: f64,
}

/// How far to shift a moving box so it snaps, and the guides to draw.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snap {
    pub offset: Vec2,
    pub guides: Vec<Guide>,
}

/// Snaps a moving box's edges and centre to other boxes' edges and centres
/// within `threshold` canvas units (pass the screen threshold divided by the
/// zoom), each axis on its own.
pub fn snap(moving: Rect, others: &[Rect], threshold: f64) -> Snap {
    let xs = |r: &Rect| [r.x0, r.center().x, r.x1];
    let ys = |r: &Rect| [r.y0, r.center().y, r.y1];
    let dx = nearest(&xs(&moving), others.iter().map(xs), threshold);
    let dy = nearest(&ys(&moving), others.iter().map(ys), threshold);
    let snapped = moving + Vec2::new(dx.unwrap_or(0.), dy.unwrap_or(0.));
    let mut guides = Vec::new();
    if dx.is_some() {
        guides.extend(shared_lines(Axis::X, snapped, others));
    }
    if dy.is_some() {
        guides.extend(shared_lines(Axis::Y, snapped, others));
    }
    Snap {
        offset: Vec2::new(dx.unwrap_or(0.), dy.unwrap_or(0.)),
        guides,
    }
}

/// Snaps the dragged corner of a box being resized (the opposite corner
/// stays) to other boxes' edges and centres; returns the new box and guides.
pub fn snap_resize(
    rect: Rect,
    corner: Corner,
    others: &[Rect],
    threshold: f64,
) -> (Rect, Vec<Guide>) {
    let point = corner.of(rect);
    let dx = nearest(
        &[point.x],
        others.iter().map(|r| [r.x0, r.center().x, r.x1]),
        threshold,
    );
    let dy = nearest(
        &[point.y],
        others.iter().map(|r| [r.y0, r.center().y, r.y1]),
        threshold,
    );
    let moved = point + Vec2::new(dx.unwrap_or(0.), dy.unwrap_or(0.));
    let snapped = Rect::from_points(corner.opposite().of(rect), moved);
    let mut guides = Vec::new();
    for (axis, snapped_axis, at) in [
        (Axis::X, dx.is_some(), moved.x),
        (Axis::Y, dy.is_some(), moved.y),
    ] {
        if snapped_axis {
            guides.extend(
                shared_lines(axis, snapped, others)
                    .into_iter()
                    .filter(|g| (g.at - at).abs() < 1e-6),
            );
        }
    }
    (snapped, guides)
}

/// The smallest shift (within `threshold`) that lines one of `lines` up with
/// one of the others'.
fn nearest(lines: &[f64], others: impl Iterator<Item = [f64; 3]>, threshold: f64) -> Option<f64> {
    let mut best: Option<f64> = None;
    for other in others {
        for o in other {
            for m in lines {
                let d = o - m;
                if d.abs() <= threshold && best.is_none_or(|b| d.abs() < b.abs()) {
                    best = Some(d);
                }
            }
        }
    }
    best
}

/// The guides along `axis` that `rect` shares with `others`, one per line.
fn shared_lines(axis: Axis, rect: Rect, others: &[Rect]) -> Vec<Guide> {
    let lines = |r: &Rect| match axis {
        Axis::X => [r.x0, r.center().x, r.x1],
        Axis::Y => [r.y0, r.center().y, r.y1],
    };
    let span = |r: &Rect| match axis {
        Axis::X => (r.y0, r.y1),
        Axis::Y => (r.x0, r.x1),
    };
    let mut guides: Vec<Guide> = Vec::new();
    for other in others {
        for o in lines(other) {
            if lines(&rect).iter().any(|m| (m - o).abs() < 1e-6) {
                let (a0, a1) = span(&rect);
                let (b0, b1) = span(other);
                let (from, to) = (a0.min(b0), a1.max(b1));
                match guides.iter_mut().find(|g| (g.at - o).abs() < 1e-6) {
                    Some(guide) => {
                        (guide.from, guide.to) = (guide.from.min(from), guide.to.max(to))
                    }
                    None => guides.push(Guide {
                        axis,
                        at: o,
                        from,
                        to,
                    }),
                }
            }
        }
    }
    guides
}

/// The boxes moving elements snap to: every other element except arrows,
/// and except the elements of moving frames.
pub fn snap_targets(document: &Document, moving: &[crate::Id]) -> Vec<Rect> {
    let moving: std::collections::HashSet<crate::Id> = moving.iter().copied().collect();
    document
        .elements()
        .iter()
        .filter(|e| {
            !e.is_arrow()
                && !moving.contains(&e.id)
                && !e.frame.is_some_and(|f| moving.contains(&f))
        })
        .map(|e| e.rect())
        .collect()
}
