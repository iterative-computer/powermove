//! Shape-preserving edits and interpolation for whole-path keyframes.

use kurbo::{BezPath, CubicBez, ParamCurve, ParamCurveArclen, ParamCurveDeriv, Point, Vec2};
use pm_model::{
    JsString,
    schema::{MorphDirection, MorphMatching, PathContour, PathGeometry, PathMorph, PathPoint},
};

const ACCURACY: f64 = 0.001;

pub fn position(point: &PathPoint) -> Point {
    Point::new(point.x.unwrap_or(0.0), point.y.unwrap_or(0.0))
}

pub fn segment_count(contour: &PathContour) -> usize {
    let count = contour.points.as_ref().map_or(0, Vec::len);
    if contour.closed == Some(true) && count > 1 {
        count
    } else {
        count.saturating_sub(1)
    }
}

pub fn segment(contour: &PathContour, index: usize) -> Option<CubicBez> {
    if index >= segment_count(contour) {
        return None;
    }
    let points = contour.points.as_ref()?;
    let a = &points[index];
    let b = &points[(index + 1) % points.len()];
    let start = position(a);
    let end = position(b);
    Some(CubicBez::new(
        start,
        start + Vec2::new(a.out_x.unwrap_or(0.0), a.out_y.unwrap_or(0.0)),
        end + Vec2::new(b.in_x.unwrap_or(0.0), b.in_y.unwrap_or(0.0)),
        end,
    ))
}

pub fn insert_point(contour: &mut PathContour, index: usize, t: f64, id: Option<JsString>) -> bool {
    if !t.is_finite() || t <= 0.0 || t >= 1.0 {
        return false;
    }
    let Some(segment) = segment(contour, index) else {
        return false;
    };
    let before = segment.subsegment(0.0..t);
    let after = segment.subsegment(t..1.0);
    let points = contour.points.as_mut().expect("segment has points");
    let next = (index + 1) % points.len();
    let out = before.p1 - before.p0;
    let incoming = after.p2 - after.p3;
    points[index].out_x = Some(out.x);
    points[index].out_y = Some(out.y);
    points[next].in_x = Some(incoming.x);
    points[next].in_y = Some(incoming.y);
    let mid = before.p3;
    points.insert(
        index + 1,
        PathPoint {
            id,
            x: Some(mid.x),
            y: Some(mid.y),
            in_x: Some(before.p2.x - mid.x),
            in_y: Some(before.p2.y - mid.y),
            out_x: Some(after.p1.x - mid.x),
            out_y: Some(after.p1.y - mid.y),
            ..PathPoint::default()
        },
    );
    true
}

pub fn reverse(contour: &mut PathContour) {
    if let Some(points) = &mut contour.points {
        points.reverse();
        for point in points {
            std::mem::swap(&mut point.in_x, &mut point.out_x);
            std::mem::swap(&mut point.in_y, &mut point.out_y);
        }
    }
}

/// Open a closed contour at the selected point or divide an open contour.
pub fn cut(
    contour: &mut PathContour,
    index: usize,
    duplicate_id: JsString,
) -> Option<Option<PathContour>> {
    let points = contour.points.as_mut()?;
    let mut endpoint = points.get(index)?.clone();
    endpoint.id = Some(duplicate_id);
    if contour.closed == Some(true) {
        points.rotate_left(index);
        points.push(endpoint);
        contour.closed = Some(false);
        return Some(None);
    }
    if index == 0 || index + 1 == points.len() {
        return None;
    }
    let tail = points.split_off(index);
    points.push(endpoint);
    Some(Some(PathContour {
        points: Some(tail),
        closed: Some(false),
        ..PathContour::default()
    }))
}

/// Removing a point reconnects its original neighbors.
pub fn delete_point(contour: &mut PathContour, index: usize) -> bool {
    let Some(points) = contour
        .points
        .as_mut()
        .filter(|points| index < points.len())
    else {
        return false;
    };
    points.remove(index);
    if points.len() < 2 {
        contour.closed = Some(false);
    }
    true
}

/// Translate the two controls so the curve at `t` moves by `delta`.
pub fn bend(contour: &mut PathContour, index: usize, t: f64, delta: Vec2) -> bool {
    if !t.is_finite() || !(0.001..=0.999).contains(&t) || !delta.is_finite() {
        return false;
    }
    let Some(cubic) = segment(contour, index) else {
        return false;
    };
    let movement = delta / (3.0 * t * (1.0 - t));
    let points = contour.points.as_mut().expect("segment has points");
    let next = (index + 1) % points.len();
    let out = cubic.p1 - cubic.p0 + movement;
    let incoming = cubic.p2 - cubic.p3 + movement;
    points[index].out_x = Some(out.x);
    points[index].out_y = Some(out.y);
    points[next].in_x = Some(incoming.x);
    points[next].in_y = Some(incoming.y);
    true
}

pub fn trace(geometry: &PathGeometry) -> BezPath {
    let mut path = BezPath::new();
    for contour in geometry.contours.as_deref().unwrap_or_default() {
        trace_contour(contour, &mut path);
    }
    path
}

fn trace_contour(contour: &PathContour, path: &mut BezPath) {
    let points = contour.points.as_deref().unwrap_or_default();
    let Some(first) = points.first() else { return };
    let count = segment_count(contour);
    let closed = contour.closed == Some(true);
    let radii: Vec<_> = points
        .iter()
        .enumerate()
        .map(|(i, p)| {
            if !closed && (i == 0 || i == count) {
                return 0.0;
            }
            // Radius is a circular fillet on a line corner. On a curved
            // segment, cut the same distance along its actual arc.
            let radius = p.corner_radius.unwrap_or(0.0);
            if radius <= 0.0 || !radius.is_finite() || count == 0 {
                return 0.0;
            }
            let prev = segment(contour, (i + count - 1) % count).unwrap();
            let next = segment(contour, i).unwrap();
            let a = tangent(prev, 1.0);
            let b = tangent(next, 0.0);
            let half_turn = libm::atan2(a.cross(b).abs(), a.dot(b)) / 2.0;
            if half_turn >= core::f64::consts::FRAC_PI_2 - 1e-8 {
                return 0.0;
            }
            (radius * libm::tan(half_turn))
                .min(prev.arclen(ACCURACY) / 2.0)
                .min(next.arclen(ACCURACY) / 2.0)
        })
        .collect();
    if count == 0 {
        path.move_to(position(first));
        return;
    }
    let sections: Vec<_> = (0..count)
        .map(|i| {
            let curve = segment(contour, i).unwrap();
            let r0 = radii[i];
            let r1 = radii[(i + 1) % points.len()];
            let from = if r0 > 0.0 {
                curve.inv_arclen(r0, ACCURACY)
            } else {
                0.0
            };
            let to = if r1 > 0.0 {
                curve.inv_arclen(curve.arclen(ACCURACY) - r1, ACCURACY)
            } else {
                1.0
            };
            (
                curve.subsegment(from..to.max(from)),
                tangent(curve, from),
                tangent(curve, to),
            )
        })
        .collect();
    path.move_to(sections[0].0.p0);
    for (i, &(curve, _, incoming)) in sections.iter().enumerate() {
        path.curve_to(curve.p1, curve.p2, curve.p3);
        let next = (i + 1) % count;
        if (next != 0 || closed) && radii[(i + 1) % points.len()] > 0.0 {
            let (after, outgoing, _) = sections[next];
            let angle = libm::atan2(incoming.cross(outgoing).abs(), incoming.dot(outgoing));
            let distance = curve.p3.distance(after.p0);
            let handle = distance / (3.0 * libm::cos(angle / 4.0).powi(2));
            path.curve_to(
                curve.p3 + incoming * handle,
                after.p0 - outgoing * handle,
                after.p0,
            );
        }
    }
    if closed {
        path.close_path();
    }
}

fn tangent(curve: CubicBez, t: f64) -> Vec2 {
    let mut tangent = curve.deriv().eval(t).to_vec2();
    if tangent.hypot2() < 1e-16 {
        let dt = 1e-4;
        tangent = curve.eval((t + dt).min(1.0)) - curve.eval((t - dt).max(0.0));
    }
    if tangent.hypot2() < 1e-16 {
        Vec2::ZERO
    } else {
        tangent.normalize()
    }
}

fn contour_area_center(contour: &PathContour) -> (f64, Point) {
    let mut path = BezPath::new();
    trace_contour(contour, &mut path);
    let mut points = Vec::new();
    kurbo::flatten(path.iter(), 0.05, |el| match el {
        kurbo::PathEl::MoveTo(p) | kurbo::PathEl::LineTo(p) => points.push(p),
        _ => {}
    });
    if points.is_empty() {
        return (0.0, Point::ORIGIN);
    }
    let origin = points[0];
    let mut cross_sum = 0.0;
    let mut moment = Vec2::ZERO;
    if contour.closed == Some(true) {
        for pair in points.windows(2) {
            let a = pair[0] - origin;
            let b = pair[1] - origin;
            let cross = a.cross(b);
            cross_sum += cross;
            moment += (a + b) * cross;
        }
    }
    if cross_sum.abs() > 1e-9 {
        (cross_sum / 2.0, origin + moment / (3.0 * cross_sum))
    } else {
        let count = points.len();
        let sum: Vec2 = points.into_iter().map(|p| p - origin).sum();
        (0.0, origin + sum / count as f64)
    }
}

fn add_samples(contour: &mut PathContour, count: usize) {
    let len = contour.points.as_ref().map_or(0, Vec::len);
    if len >= count {
        return;
    }
    if segment_count(contour) == 0 {
        let points = contour.points.get_or_insert_default();
        points.resize(count, points.first().cloned().unwrap_or_default());
        return;
    }
    // Assign additional samples to the longest remaining arc interval.
    // Keep original vertices and split each cubic at equal-length distances.
    let mut arcs: Vec<_> = (0..segment_count(contour))
        .map(|index| {
            let curve = segment(contour, index).unwrap();
            (curve, curve.arclen(ACCURACY), 1usize)
        })
        .collect();
    for _ in len..count {
        let (_, _, pieces) = arcs
            .iter_mut()
            .max_by(|a, b| (a.1 / a.2 as f64).total_cmp(&(b.1 / b.2 as f64)))
            .expect("has segments");
        *pieces += 1;
    }
    for (index, (curve, length, pieces)) in arcs.into_iter().enumerate().rev() {
        let mut to = 1.0;
        for sample in (1..pieces).rev() {
            let frac = sample as f64 / pieces as f64;
            let t = if length > 0.0 {
                curve.inv_arclen(length * frac, (length / 1024.0).min(ACCURACY))
            } else {
                frac
            };
            // Tiny or degenerate intervals can collapse to an endpoint
            // at the inverse-length solver's precision.
            let fraction = if t > 0.0 && t < to {
                t / to
            } else {
                sample as f64 / (sample + 1) as f64
            };
            insert_point(contour, index, fraction, None);
            to *= fraction;
        }
    }
}

fn collapsed(contour: &PathContour) -> PathContour {
    let (_, center) = contour_area_center(contour);
    let mut result = contour.clone();
    for point in result.points.iter_mut().flatten() {
        *point = PathPoint {
            x: Some(center.x),
            y: Some(center.y),
            ..PathPoint::default()
        };
    }
    result
}

fn count(contour: &PathContour) -> usize {
    contour.points.as_ref().map_or(0, Vec::len)
}

fn interpolate_contour(
    a: &PathContour,
    b: &PathContour,
    amount: f64,
    morph: Option<&PathMorph>,
    indices: (usize, usize),
) -> PathContour {
    let count = count(a).max(count(b));
    let mut from = a.clone();
    let mut to = b.clone();
    let original_to_count = to.points.as_ref().map_or(0, Vec::len);
    if let Some(morph) = morph {
        let start = morph.start_point.unwrap_or(0.0) as usize;
        if to.closed == Some(true) && original_to_count != 0 {
            to.points
                .as_mut()
                .unwrap()
                .rotate_left(start % original_to_count);
        }
        let area = contour_area_center(&to).0;
        let reverse_direction = match morph.direction {
            Some(MorphDirection::Counter) => area >= 0.0,
            Some(MorphDirection::Clockwise) => area < 0.0,
            _ => false,
        };
        if reverse_direction {
            reverse(&mut to);
            if to.closed == Some(true) && original_to_count != 0 {
                to.points.as_mut().unwrap().rotate_right(1);
            }
        }
    }
    if count == 0 {
        return from;
    }
    let original_from = from.points.clone().unwrap_or_default();
    let original_to = b.points.clone().unwrap_or_default();
    add_samples(&mut from, count);
    add_samples(&mut to, count);
    let from_points = from.points.as_mut().unwrap();
    let to_points = to.points.as_mut().unwrap();
    let mut destination: Vec<usize> = (0..count).collect();
    let mut paired = vec![false; count];
    // Resolve the saved original indices to resampled points, using the
    // stable identities where available and coordinates for imported keys.
    let index_of = |points: &[PathPoint], point: &PathPoint| {
        points.iter().position(|candidate| match &point.id {
            Some(id) => candidate.id.as_ref() == Some(id),
            None => position(candidate) == position(point),
        })
    };
    if let Some(morph) = morph.filter(|m| m.matching == Some(MorphMatching::Manual)) {
        for pair in morph.pairs.iter().flatten() {
            if pair.from_contour.unwrap_or(0.0) as usize != indices.0
                || pair.to_contour.unwrap_or(0.0) as usize != indices.1
            {
                continue;
            }
            let (Some(i), Some(j)) = (pair.from_point, pair.to_point) else {
                continue;
            };
            let Some(i) = original_from
                .get(i as usize)
                .and_then(|p| index_of(from_points, p))
            else {
                continue;
            };
            let Some(j) = original_to
                .get(j as usize)
                .and_then(|p| index_of(to_points, p))
            else {
                continue;
            };
            let prev = destination.iter().position(|&n| n == j).unwrap();
            if !paired[i] && !paired[prev] {
                destination.swap(i, prev);
                paired[i] = true;
            }
        }
    }
    for (a, j) in from_points.iter_mut().zip(destination) {
        let b = &to_points[j];
        let mix = |a: Option<f64>, b: Option<f64>| {
            let a = a.unwrap_or(0.0);
            Some(a + (b.unwrap_or(0.0) - a) * amount)
        };
        a.x = mix(a.x, b.x);
        a.y = mix(a.y, b.y);
        a.in_x = mix(a.in_x, b.in_x);
        a.in_y = mix(a.in_y, b.in_y);
        a.out_x = mix(a.out_x, b.out_x);
        a.out_y = mix(a.out_y, b.out_y);
        a.corner_radius = mix(a.corner_radius, b.corner_radius);
    }
    from
}

pub fn interpolate(
    a: &PathGeometry,
    b: &PathGeometry,
    amount: f64,
    morph: Option<&PathMorph>,
) -> PathGeometry {
    let left = a.contours.as_deref().unwrap_or_default();
    let right = b.contours.as_deref().unwrap_or_default();
    let by_area = |contours: &[PathContour]| {
        let mut indices: Vec<_> = contours
            .iter()
            .enumerate()
            .map(|(i, c)| (i, contour_area_center(c).0.abs()))
            .collect();
        indices.sort_by(|a, b| b.1.total_cmp(&a.1));
        indices.into_iter().map(|(i, _)| i).collect::<Vec<_>>()
    };
    // Ordinary point animation retains matching contour identities and order.
    let same_topology = morph.is_none()
        && left.len() == right.len()
        && left.iter().zip(right).all(|(a, b)| {
            count(a) == count(b)
                && a.points
                    .iter()
                    .flatten()
                    .zip(b.points.iter().flatten())
                    .all(|(a, b)| a.id.is_some() && a.id == b.id)
        });
    let mut a_order: Vec<_> = if same_topology {
        (0..left.len()).collect()
    } else {
        by_area(left)
    };
    let mut b_order: Vec<_> = if same_topology {
        (0..right.len()).collect()
    } else {
        by_area(right)
    };
    if let Some(morph) = morph.filter(|m| m.matching == Some(MorphMatching::Manual)) {
        let mut matches = Vec::new();
        for pair in morph.pairs.iter().flatten() {
            let (i, j) = (
                pair.from_contour.unwrap_or(0.0) as usize,
                pair.to_contour.unwrap_or(0.0) as usize,
            );
            if i < left.len() && j < right.len() && !matches.iter().any(|&(a, b)| a == i || b == j)
            {
                matches.push((i, j));
                a_order.retain(|&a| a != i);
                b_order.retain(|&b| b != j);
            }
        }
        a_order.splice(..0, matches.iter().map(|&(i, _)| i));
        b_order.splice(..0, matches.iter().map(|&(_, j)| j));
    }
    let mut contours = Vec::with_capacity(left.len().max(right.len()));
    for n in 0..left.len().max(right.len()) {
        let i = a_order.get(n).copied();
        let j = b_order.get(n).copied();
        let contour = match (i, j) {
            (Some(i), Some(j)) => interpolate_contour(&left[i], &right[j], amount, morph, (i, j)),
            (Some(i), None) => {
                interpolate_contour(&left[i], &collapsed(&left[i]), amount, None, (i, i))
            }
            (None, Some(j)) => {
                interpolate_contour(&collapsed(&right[j]), &right[j], amount, None, (j, j))
            }
            (None, None) => unreachable!(),
        };
        contours.push((i.unwrap_or(left.len() + n), contour));
    }
    contours.sort_by_key(|(i, _)| *i);
    for (i, (_, contour)) in contours.iter_mut().enumerate() {
        if let Some(points) = &mut contour.points {
            let mut ids: std::collections::HashSet<_> =
                points.iter().filter_map(|p| p.id.clone()).collect();
            for (j, point) in points.iter_mut().enumerate() {
                if point.id.is_none() {
                    let mut id = JsString::from(format!("morph-{i}-{j}").as_str());
                    while !ids.insert(id.clone()) {
                        id = JsString::from(format!("{}-", id.to_string_lossy()).as_str());
                    }
                    point.id = Some(id);
                }
            }
        }
    }

    let mut geometry = a.clone();
    geometry.contours = Some(contours.into_iter().map(|(_, c)| c).collect());
    geometry
}

/// Position and tangent along a path, measured by total arc length.
pub fn point_at(path: &BezPath, progress: f64) -> Option<(Point, Vec2)> {
    let segments: Vec<_> = path
        .segments()
        .map(|s| (s, s.arclen(ACCURACY)))
        .filter(|(_, n)| *n > 0.0)
        .collect();
    let total: f64 = segments.iter().map(|(_, n)| n).sum();
    let mut remaining = progress.clamp(0.0, 1.0) * total;
    for (i, &(seg, length)) in segments.iter().enumerate() {
        if remaining <= length || i + 1 == segments.len() {
            let u = seg.inv_arclen(remaining.min(length), ACCURACY);
            return Some((
                seg.eval(u),
                seg.eval((u + 1e-4).min(1.0)) - seg.eval((u - 1e-4).max(0.0)),
            ));
        }
        remaining -= length;
    }
    None
}

/// Convert traced geometry back to editable contours, retaining cubic controls.
pub fn from_bez_path(path: &BezPath) -> PathGeometry {
    use kurbo::PathEl;
    let mut contours = Vec::new();
    for contour in crate::animator::contours(path) {
        let closed = matches!(contour.elements().last(), Some(PathEl::ClosePath));
        let Some(PathEl::MoveTo(start)) = contour.elements().first().copied() else {
            continue;
        };
        let point = |p: Point| PathPoint {
            x: Some(p.x),
            y: Some(p.y),
            ..PathPoint::default()
        };
        let mut points = vec![point(start)];
        for segment in contour.segments() {
            let curve = match segment {
                kurbo::PathSeg::Line(line) => CubicBez::new(line.p0, line.p0, line.p1, line.p1),
                kurbo::PathSeg::Quad(quad) => quad.raise(),
                kurbo::PathSeg::Cubic(cubic) => cubic,
            };
            let out = curve.p1 - curve.p0;
            let incoming = curve.p2 - curve.p3;
            if let Some(last) = points.last_mut() {
                last.out_x = Some(out.x);
                last.out_y = Some(out.y);
            }
            let mut next = point(curve.p3);
            next.in_x = Some(incoming.x);
            next.in_y = Some(incoming.y);
            points.push(next);
        }
        if closed && points.len() > 1 && position(points.last().unwrap()) == start {
            let last = points.pop().unwrap();
            points[0].in_x = last.in_x;
            points[0].in_y = last.in_y;
        }
        contours.push(PathContour {
            closed: Some(closed),
            points: Some(points),
            ..PathContour::default()
        });
    }
    PathGeometry {
        contours: Some(contours),
        ..PathGeometry::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kurbo::Shape;

    fn contour(closed: bool, points: &[(f64, f64)]) -> PathContour {
        PathContour {
            closed: Some(closed),
            points: Some(
                points
                    .iter()
                    .enumerate()
                    .map(|(i, &(x, y))| PathPoint {
                        id: Some(JsString::from(i.to_string().as_str())),
                        x: Some(x),
                        y: Some(y),
                        ..PathPoint::default()
                    })
                    .collect(),
            ),
            ..PathContour::default()
        }
    }

    fn shape(contours: Vec<PathContour>) -> PathGeometry {
        PathGeometry {
            contours: Some(contours),
            ..PathGeometry::default()
        }
    }

    fn close(a: Point, b: Point) {
        assert!(a.distance(b) < 1e-6, "{a:?} vs {b:?}");
    }

    #[test]
    fn insert_preserves_the_cubic_and_bend_moves_the_requested_sample() {
        let mut c = contour(false, &[(0.0, 0.0), (100.0, 20.0)]);
        c.points.as_mut().unwrap()[0].out_y = Some(70.0);
        c.points.as_mut().unwrap()[1].in_y = Some(-60.0);
        let before = segment(&c, 0).unwrap();
        assert!(insert_point(&mut c, 0, 0.25, Some(JsString::from("new"))));
        let left = segment(&c, 0).unwrap();
        let right = segment(&c, 1).unwrap();
        for k in 0..=16 {
            let u = f64::from(k) / 16.0;
            close(before.eval(u * 0.25), left.eval(u));
            close(before.eval(0.25 + u * 0.75), right.eval(u));
        }
        let delta = Vec2::new(8.0, -4.0);
        assert!(bend(&mut c, 1, 0.7, delta));
        close(segment(&c, 1).unwrap().eval(0.7), right.eval(0.7) + delta);
        assert!(delete_point(&mut c, 1));
        assert_eq!(segment_count(&c), 1);
    }

    #[test]
    fn reversing_and_cutting_keep_curves_and_endpoint_identity() {
        let mut c = contour(true, &[(0.0, 0.0), (10.0, 0.0), (10.0, 10.0)]);
        c.points.as_mut().unwrap()[0].out_y = Some(2.0);
        let before = segment(&c, 0).unwrap();
        reverse(&mut c);
        close(segment(&c, 1).unwrap().eval(0.6), before.eval(0.4));
        let area = trace(&shape(vec![c.clone()])).area();
        assert!(area < 0.0);
        assert!(cut(&mut c, 1, JsString::from("closing")).unwrap().is_none());
        assert_eq!(c.closed, Some(false));
        let points = c.points.as_ref().unwrap();
        close(position(&points[0]), position(&points[3]));
        assert_ne!(points[0].id, points[3].id);
        let tail = cut(&mut c, 1, JsString::from("split")).unwrap().unwrap();
        assert_eq!(segment_count(&c), 1);
        assert_eq!(segment_count(&tail), 2);
    }

    #[test]
    fn a_corner_radius_replaces_only_that_corner_with_a_fillet() {
        let mut c = contour(
            true,
            &[(0.0, 0.0), (100.0, 0.0), (100.0, 100.0), (0.0, 100.0)],
        );
        c.points.as_mut().unwrap()[1].corner_radius = Some(20.0);
        let path = trace(&shape(vec![c]));
        let expected = 10000.0 - 400.0 * (1.0 - core::f64::consts::FRAC_PI_4);
        assert!((path.area() - expected).abs() < 1.0, "{}", path.area());
        assert_eq!(
            path.bounding_box(),
            kurbo::Rect::new(0.0, 0.0, 100.0, 100.0)
        );
    }

    #[test]
    fn morph_resamples_and_adds_an_unmatched_contour_at_its_center() {
        let from = shape(vec![contour(true, &[(0.0, 0.0), (10.0, 0.0), (0.0, 10.0)])]);
        let to = shape(vec![
            contour(true, &[(6.0, 6.0), (6.0, 8.0), (8.0, 8.0), (8.0, 6.0)]),
            contour(true, &[(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0)]),
        ]);
        let middle = interpolate(&from, &to, 0.5, None).contours.unwrap();
        assert_eq!(middle.len(), 2);
        assert_eq!(count(&middle[0]), 4);
        close(
            position(&middle[1].points.as_ref().unwrap()[0]),
            Point::new(6.5, 6.5),
        );
    }

    #[test]
    fn morph_start_direction_and_manual_pairs_move_the_selected_points() {
        let from = shape(vec![contour(true, &[(0.0, 0.0), (10.0, 0.0), (0.0, 10.0)])]);
        let to = shape(vec![contour(
            true,
            &[(10.0, 10.0), (20.0, 10.0), (20.0, 20.0)],
        )]);
        let mut settings = PathMorph {
            start_point: Some(2.0),
            direction: Some(MorphDirection::Counter),
            ..PathMorph::default()
        };
        let positions = |settings: &PathMorph| {
            interpolate(&from, &to, 0.5, Some(settings))
                .contours
                .unwrap()[0]
                .points
                .as_ref()
                .unwrap()
                .iter()
                .map(position)
                .collect::<Vec<_>>()
        };
        let mapped = positions(&settings);
        close(mapped[0], Point::new(10.0, 10.0));
        close(mapped[1], Point::new(15.0, 5.0));
        settings.matching = Some(MorphMatching::Manual);
        settings.pairs = Some(vec![pm_model::schema::MorphPointPair {
            from_point: Some(0.0),
            to_point: Some(0.0),
            ..Default::default()
        }]);
        close(positions(&settings)[0], Point::new(5.0, 5.0));
    }

    #[test]
    fn follow_samples_the_path_by_length_and_returns_tangent() {
        let path = trace(&shape(vec![contour(
            false,
            &[(0.0, 0.0), (10.0, 0.0), (10.0, 90.0)],
        )]));
        let (point, tangent) = point_at(&path, 0.5).unwrap();
        assert!(point.distance(Point::new(10.0, 40.0)) < 0.01, "{point:?}");
        assert_eq!(tangent.x, 0.0);
        assert!(tangent.y > 0.0);
    }
}
