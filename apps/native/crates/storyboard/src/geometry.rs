//! Geometry in canvas units (points at zoom 1, y down): element boxes, arrow
//! paths and heads, hit testing, marquee selection and snapping.
//!
//! An arrow end attached to an element sits at the midpoint of one of its
//! sides; `auto` picks the side facing the other end. A curved arrow is a
//! cubic Bézier whose handles leave each attached end perpendicular to its
//! side, as long as half the distance between the ends (capped), so short
//! arrows stay nearly straight and never loop. A straight arrow is the
//! segment between its ends.
use kurbo::{
    CubicBez, Line, ParamCurve, ParamCurveArclen, ParamCurveExtrema, PathSeg, Point, Rect, Vec2,
};

use crate::model::{Arrow, ArrowStyle, Document, Element, End, Kind, Side};

/// The stroke width arrows are drawn and hit with, in canvas units.
pub const ARROW_WIDTH: f64 = 2.;
/// The longest a curved arrow's handle grows, in canvas units.
pub const MAX_REACH: f64 = 280.;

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
    let n0 = from.side.map_or(Vec2::ZERO, normal);
    let n1 = to.side.map_or(Vec2::ZERO, normal);
    if style == ArrowStyle::Straight || (n0 == Vec2::ZERO && n1 == Vec2::ZERO) {
        return PathSeg::Line(Line::new(from.point, to.point));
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
    let length = head_length(width);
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

/// An arrow's path, shaft, head and label point for its ports.
pub fn arrow_path_between(from: Port, to: Port, style: ArrowStyle, width: f64) -> ArrowPath {
    let curve = curve(from, to, style);
    let length = curve.arclen(1e-3);
    let head = head_length(width);
    let (shaft, head) = if length > head {
        let t = curve.inv_arclen(length - head, 1e-3);
        let shaft = curve.subsegment(0. ..t);
        let base = shaft.end();
        let direction = to.point - base;
        let direction = if direction.hypot() > 1e-9 {
            direction
        } else {
            end_direction(&curve)
        };
        (shaft, arrowhead(to.point, direction, width))
    } else {
        (
            curve.subsegment(0. ..0.),
            arrowhead(to.point, end_direction(&curve), width),
        )
    };
    let label = curve.eval(curve.inv_arclen(length / 2., 1e-3));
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

/// The box round everything on the canvas, for zoom to fit.
pub fn content_bounds(document: &Document) -> Option<Rect> {
    document
        .elements()
        .iter()
        .map(bounds)
        .reduce(|a, b| a.union(b))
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
