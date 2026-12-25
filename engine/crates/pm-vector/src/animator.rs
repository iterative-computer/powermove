//! Ordered path modifiers operate in layer space.

use kurbo::{Affine, BezPath, ParamCurve, ParamCurveArclen, PathEl, PathSeg, Point, Shape, Vec2};

const ACCURACY: f64 = 0.01;
const MAX_SAMPLES: usize = 8192;

#[derive(Clone, Debug, PartialEq)]
pub enum Animator {
    Trim {
        start: f64,
        end: f64,
        offset: f64,
        individually: bool,
    },
    Offset {
        amount: f64,
        join: kurbo::Join,
        miter_limit: f64,
    },
    Wiggle {
        size: f64,
        detail: f64,
        speed: f64,
        correlation: f64,
        seed: u64,
    },
    RoundCorners {
        radius: f64,
    },
    ZigZag {
        size: f64,
        ridges: usize,
        smooth: bool,
    },
    PuckerBloat {
        amount: f64,
    },
    Twist {
        angle: f64,
        center: Point,
    },
    /// `center`: the point copies turn and scale about.
    Repeater {
        copies: u32,
        center: Point,
        x: f64,
        y: f64,
        rotation: f64,
        scale: f64,
        fade_start: f64,
        fade_end: f64,
        delay_frames: f64,
    },
}

pub fn contours(path: &BezPath) -> impl Iterator<Item = BezPath> + '_ {
    let mut rest = path.elements();
    std::iter::from_fn(move || {
        if rest.is_empty() {
            return None;
        }
        let end = rest
            .iter()
            .enumerate()
            .skip(1)
            .find(|(_, el)| matches!(el, PathEl::MoveTo(_)))
            .map_or(rest.len(), |(i, _)| i);
        let path = rest[..end].iter().copied().collect();
        rest = &rest[end..];
        Some(path)
    })
}

pub fn trim(path: &BezPath, start: f64, end: f64, offset: f64, individually: bool) -> BezPath {
    trim_paths(std::slice::from_ref(path), start, end, offset, individually)
        .pop()
        .unwrap_or_default()
}

/// Trim each path or assign the trim selection across their combined lengths.
pub fn trim_paths(
    paths: &[BezPath],
    start: f64,
    end: f64,
    offset: f64,
    individually: bool,
) -> Vec<BezPath> {
    let start = if start.is_finite() { start } else { 0.0 }.clamp(0.0, 100.0) / 100.0;
    let span = (end.clamp(0.0, 100.0) / 100.0 - start).max(0.0);
    if span >= 0.999999 {
        return paths.to_vec();
    }
    let start = (start
        + if offset.is_finite() {
            offset / 360.0
        } else {
            0.0
        })
    .rem_euclid(1.0);
    let all: Vec<Option<BezPath>> = paths
        .iter()
        .flat_map(|path| contours(path).map(Some).chain(std::iter::once(None)))
        .collect();
    let length = |path: &BezPath| path.segments().map(|s| s.arclen(ACCURACY)).sum::<f64>();
    let total: f64 = all.iter().flatten().map(length).sum();
    let mut results = Vec::with_capacity(paths.len());
    let mut out = BezPath::new();
    let mut base = 0.0;
    for contour in all {
        let Some(contour) = contour else {
            results.push(std::mem::take(&mut out));
            continue;
        };
        let len = length(&contour);
        if len <= 0.0 || span <= 0.0 {
            continue;
        }
        let duration = if individually { len } else { total };
        let elapsed = if individually { 0.0 } else { base };
        let end = start + span;
        for (lo, hi) in [(start, end.min(1.0)), (0.0, (end - 1.0).max(0.0))] {
            let from = (lo * duration - elapsed).max(0.0);
            let to = (hi * duration - elapsed).min(len);
            if from <= 0.0 && to >= len {
                out.extend(contour.iter());
            } else if to > from {
                range(&contour, &mut out, from, to);
            }
        }
        base += len;
    }
    results
}

fn range(path: &BezPath, output: &mut BezPath, from: f64, to: f64) {
    let mut offset = 0.0;
    let mut started = false;
    for segment in path.segments() {
        let len = segment.arclen(ACCURACY);
        let lo = from.max(offset);
        let hi = to.min(offset + len);
        if hi > lo {
            let curve = segment.subsegment(
                segment.inv_arclen(lo - offset, ACCURACY)
                    ..segment.inv_arclen(hi - offset, ACCURACY),
            );
            if !started {
                output.move_to(curve.start());
                started = true;
            }
            output.push(curve.as_path_el());
        }
        offset += len;
        if offset >= to {
            break;
        }
    }
}

fn emit_polyline(path: &mut BezPath, points: &[Point], closed: bool, smooth: bool) {
    let n = points.len();
    if n < 2 {
        path.extend(points.iter().map(|p| PathEl::MoveTo(*p)));
        return;
    }
    path.move_to(points[0]);
    for i in 0..(if closed { n } else { n - 1 }) {
        let j = (i + 1) % n;
        let a = points[i];
        let b = points[j];
        if smooth {
            let before = if i == 0 && !closed {
                a
            } else {
                points[(i + n - 1) % n]
            };
            let after = if j == n - 1 && !closed {
                b
            } else {
                points[(j + 1) % n]
            };
            path.curve_to(a + (b - before) / 6.0, b - (after - a) / 6.0, b);
        } else {
            path.line_to(b);
        }
    }
    if closed {
        path.close_path();
    }
}

fn from_segments(path: &BezPath) -> impl Iterator<Item = (BezPath, bool)> + '_ {
    contours(path).map(|c| {
        let closed = matches!(c.elements().last(), Some(PathEl::ClosePath));
        (c, closed)
    })
}

fn remap(path: &BezPath, mut f: impl FnMut(Point) -> Point) -> BezPath {
    path.iter()
        .map(|el| match el {
            PathEl::MoveTo(a) => PathEl::MoveTo(f(a)),
            PathEl::LineTo(a) => PathEl::LineTo(f(a)),
            PathEl::QuadTo(a, b) => PathEl::QuadTo(f(a), f(b)),
            PathEl::CurveTo(a, b, c) => PathEl::CurveTo(f(a), f(b), f(c)),
            PathEl::ClosePath => PathEl::ClosePath,
        })
        .collect()
}

fn flattened(path: &BezPath) -> Vec<Point> {
    let mut result = Vec::new();
    kurbo::flatten(path.iter(), 0.15, |el| match el {
        PathEl::MoveTo(p) | PathEl::LineTo(p) => {
            if result.last() != Some(&p) {
                result.push(p);
            }
        }
        _ => {}
    });
    if result.len() > 1 && result.first() == result.last() {
        result.pop();
    }
    result
}

fn normal(segment: PathSeg, t: f64) -> Vec2 {
    let tangent = segment.eval((t + 0.0001).min(1.0)) - segment.eval((t - 0.0001).max(0.0));
    let length = tangent.hypot();
    if length <= 1e-10 {
        Vec2::ZERO
    } else {
        Vec2::new(-tangent.y, tangent.x) / length
    }
}

fn offset(path: &BezPath, amount: f64, join: kurbo::Join, miter_limit: f64) -> BezPath {
    let mut output = BezPath::new();
    for (contour, closed) in from_segments(path) {
        let points = flattened(&contour);
        let n = points.len();
        if n < 2 {
            output.extend(contour.iter());
            continue;
        }
        let signed = if closed && contour.area() > 0.0 {
            -amount
        } else {
            amount
        };
        let unit = |v: Vec2| {
            if v.hypot2() > 1e-16 {
                v.normalize()
            } else {
                Vec2::ZERO
            }
        };
        let normal = |v: Vec2| {
            let v = unit(v);
            Vec2::new(-v.y, v.x)
        };
        let mut next_points = Vec::new();
        for i in 0..n {
            let p = points[i];
            let a = normal(p - points[(i + n - 1) % n]);
            let b = normal(points[(i + 1) % n] - p);
            if !closed && (i == 0 || i == n - 1) {
                next_points.push(p + if i == 0 { b } else { a } * signed);
                continue;
            }
            let dot = a.dot(b);
            let miter = (a + b) / (1.0 + dot).max(1e-9);
            if (join == kurbo::Join::Miter && miter.hypot() <= miter_limit)
                || a.cross(b) * signed > 0.0
            {
                next_points.push(p + miter * signed);
            } else if join == kurbo::Join::Round {
                let angle = libm::atan2(a.cross(b), dot);
                let segments = (angle.abs() * 8.0).ceil().max(1.0) as usize;
                for k in 0..=segments {
                    let r = angle * (k as f64 / segments as f64);
                    next_points.push(
                        p + Vec2::new(
                            a.x * libm::cos(r) - a.y * libm::sin(r),
                            a.x * libm::sin(r) + a.y * libm::cos(r),
                        ) * signed,
                    );
                }
            } else {
                next_points.extend([p + a * signed, p + b * signed]);
            }
        }
        emit_polyline(&mut output, &next_points, closed, false);
    }
    output
}

fn random(seed: u64, i: i64, t: i64) -> f64 {
    let mut h = seed
        ^ (i as u64).wrapping_mul(0x9e3779b97f4a7c15)
        ^ (t as u64).wrapping_mul(0xd1b54a32d192ed03);
    h = (h ^ (h >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    h = (h ^ (h >> 27)).wrapping_mul(0x94d049bb133111eb);
    ((h ^ (h >> 31)) >> 11) as f64 / (1u64 << 52) as f64 - 1.0
}

fn wiggle(
    path: &BezPath,
    time: f64,
    size: f64,
    detail: f64,
    speed: f64,
    correlation: f64,
    seed: u64,
) -> BezPath {
    let t = time * speed;
    let frame = t.floor() as i64;
    let frac = t - t.floor();
    let blend = frac * frac * (3.0 - 2.0 * frac);
    let c = correlation.clamp(0.0, 100.0) / 100.0;
    let noise = |i: i64| {
        random(seed, i, frame) * (1.0 - blend) + random(seed, i, frame.saturating_add(1)) * blend
    };
    let mut output = BezPath::new();
    for (i, (contour, closed)) in from_segments(path).enumerate() {
        let length: f64 = contour.segments().map(|s| s.arclen(ACCURACY)).sum();
        let count = ((length * detail.max(0.0) / 100.0).ceil() as usize).clamp(2, MAX_SAMPLES);
        let points: Vec<_> = distances(&contour, count, closed)
            .enumerate()
            .map(|(index, (p, n))| {
                let s = noise((i as i64).wrapping_mul(0x10000).wrapping_add(index as i64));
                p + n * (size * ((1.0 - c) * s + c * noise(-1)))
            })
            .collect();
        emit_polyline(&mut output, &points, closed, true);
    }
    output
}

fn distances(path: &BezPath, count: usize, closed: bool) -> impl Iterator<Item = (Point, Vec2)> {
    let segs: Vec<_> = path
        .segments()
        .map(|s| (s, s.arclen(ACCURACY)))
        .filter(|(_, len)| *len > 0.0)
        .collect();
    let total: f64 = segs.iter().map(|(_, len)| len).sum();
    let mut cur = 0usize;
    let mut start = 0.0;
    (0..count).map_while(move |i| {
        let distance = total * i as f64 / if closed { count } else { count - 1 } as f64;
        while let Some(&(_, len)) = segs.get(cur) {
            if distance <= start + len || cur + 1 == segs.len() {
                let (s, len) = segs[cur];
                let t = s.inv_arclen((distance - start).clamp(0.0, len), ACCURACY);
                return Some((s.eval(t), normal(s, t)));
            }
            start += len;
            cur += 1;
        }
        None
    })
}

pub fn apply(path: &BezPath, animator: &Animator, time: f64) -> BezPath {
    match *animator {
        Animator::Trim {
            start,
            end,
            offset,
            individually,
        } => trim(path, start, end, offset, individually),
        Animator::Offset {
            amount,
            join,
            miter_limit,
        } if amount != 0.0 => offset(path, amount, join, miter_limit),
        Animator::Wiggle {
            size,
            detail,
            speed,
            correlation,
            seed,
        } if size != 0.0 => wiggle(path, time, size, detail, speed, correlation, seed),
        Animator::RoundCorners { radius } if radius > 0.0 => {
            let mut geometry = crate::edit::from_bez_path(path);
            for contour in geometry.contours.iter_mut().flatten() {
                for point in contour.points.iter_mut().flatten() {
                    point.corner_radius = Some(radius);
                }
            }
            crate::edit::trace(&geometry)
        }
        Animator::ZigZag {
            size,
            ridges,
            smooth,
        } if size != 0.0 && ridges > 0 => {
            let mut out = BezPath::new();
            for (contour, closed) in from_segments(path) {
                let mut points = Vec::new();
                let steps = ridges.min(128) * 2;
                for seg in contour.segments() {
                    for j in 0..steps {
                        let t = j as f64 / steps as f64;
                        let sign = if j % 2 == 0 { -1.0 } else { 1.0 };
                        points.push(seg.eval(t) + normal(seg, t) * (sign * size));
                    }
                }
                if !closed && let Some(s) = contour.segments().last() {
                    points.push(s.end() - normal(s, 1.0) * size);
                }
                emit_polyline(&mut out, &points, closed, smooth);
            }
            out
        }
        Animator::PuckerBloat { amount } if amount != 0.0 => {
            let mut result = BezPath::new();
            for contour in contours(path) {
                let center = contour.bounding_box().center();
                let mut geometry = crate::edit::from_bez_path(&contour);
                let ratio = amount.clamp(-100.0, 100.0) / 100.0;
                for point in geometry
                    .contours
                    .iter_mut()
                    .flatten()
                    .flat_map(|c| c.points.iter_mut().flatten())
                {
                    let p = crate::edit::position(point);
                    let moved = p + (center - p) * ratio;
                    let directional = (p - center) * (ratio * 0.5);
                    point.x = Some(moved.x);
                    point.y = Some(moved.y);
                    point.in_x = Some(point.in_x.unwrap_or(0.0) + directional.x);
                    point.in_y = Some(point.in_y.unwrap_or(0.0) + directional.y);
                    point.out_x = Some(point.out_x.unwrap_or(0.0) + directional.x);
                    point.out_y = Some(point.out_y.unwrap_or(0.0) + directional.y);
                }
                result.extend(crate::edit::trace(&geometry).iter());
            }
            result
        }
        Animator::Twist { angle, center } if angle != 0.0 => {
            let bounds = path.bounding_box();
            let radius = [
                Point::new(bounds.x0, bounds.y0),
                Point::new(bounds.x1, bounds.y0),
                Point::new(bounds.x0, bounds.y1),
                Point::new(bounds.x1, bounds.y1),
            ]
            .iter()
            .map(|p| p.distance(center))
            .fold(0.0, f64::max);
            if radius <= 0.0 {
                return path.clone();
            }
            let mut subdivided = BezPath::new();
            for (contour, closed) in from_segments(path) {
                let length: f64 = contour.segments().map(|s| s.arclen(ACCURACY)).sum();
                let count = ((length / 4.0).ceil() as usize).clamp(2, MAX_SAMPLES);
                let points: Vec<_> = distances(&contour, count, closed).map(|(p, _)| p).collect();
                emit_polyline(&mut subdivided, &points, closed, true);
            }
            remap(&subdivided, |p| {
                let turn = angle.to_radians() * (1.0 - p.distance(center) / radius);
                Affine::rotate_about(turn, center) * p
            })
        }
        _ => path.clone(),
    }
}

pub fn repeat_transform(
    index: u32,
    center: Point,
    x: f64,
    y: f64,
    rotation: f64,
    scale: f64,
) -> Affine {
    let index = f64::from(index);
    let turned = Affine::translate((x * index, y * index))
        * crate::path::rotate((rotation * index).to_radians())
        * Affine::scale(libm::pow(scale / 100.0, index));
    if center == Point::ORIGIN {
        turned
    } else {
        Affine::translate(center.to_vec2()) * turned * Affine::translate(-center.to_vec2())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(y: f64) -> BezPath {
        let mut p = BezPath::new();
        p.move_to((0.0, y));
        p.line_to((100.0, y));
        p
    }

    fn square() -> BezPath {
        let mut p = line(0.0);
        p.line_to((100.0, 100.0));
        p.line_to((0.0, 100.0));
        p.close_path();
        p
    }

    #[test]
    fn trim_together_spends_the_range_across_contours() {
        let paths = [line(0.0), line(10.0)];
        let together = trim_paths(&paths, 0.0, 50.0, 0.0, false);
        assert_eq!(together[0], paths[0]);
        assert!(together[1].elements().is_empty());
        let separate = trim_paths(&paths, 0.0, 50.0, 0.0, true);
        for p in separate {
            assert!((p.bounding_box().width() - 50.0).abs() < 0.01);
        }
        let wrapped = trim(&paths[0], 0.0, 50.0, 270.0, true);
        assert_eq!(contours(&wrapped).count(), 2);
    }

    #[test]
    fn wiggle_replays_by_seed_and_time() {
        let p = line(0.0);
        let make = |seed| Animator::Wiggle {
            seed,
            size: 8.0,
            detail: 10.0,
            speed: 2.0,
            correlation: 60.0,
        };
        let a = apply(&p, &make(7), 0.2);
        assert_eq!(a, apply(&p, &make(7), 0.2));
        assert_ne!(a, apply(&p, &make(8), 0.2));
        assert_ne!(a, apply(&p, &make(7), 0.3));
    }

    #[test]
    fn offset_join_round_zigzag_pucker_and_twist_have_distinct_effects() {
        let p = square();
        let miter = apply(
            &p,
            &Animator::Offset {
                amount: 5.0,
                join: kurbo::Join::Miter,
                miter_limit: 4.0,
            },
            0.0,
        );
        let bevel = apply(
            &p,
            &Animator::Offset {
                amount: 5.0,
                join: kurbo::Join::Bevel,
                miter_limit: 4.0,
            },
            0.0,
        );
        assert!((miter.bounding_box().width() - 110.0).abs() < 0.001);
        assert!(miter.area().abs() > bevel.area().abs());
        let round = apply(&p, &Animator::RoundCorners { radius: 10.0 }, 0.0);
        assert!(round.area().abs() < p.area().abs());
        let zig = apply(
            &line(0.0),
            &Animator::ZigZag {
                size: 5.0,
                ridges: 3,
                smooth: false,
            },
            0.0,
        );
        assert_eq!(zig.elements().len(), 7);
        assert!((zig.bounding_box().height() - 10.0).abs() < 0.01);
        let pucker = apply(&p, &Animator::PuckerBloat { amount: 50.0 }, 0.0);
        assert!(pucker.bounding_box().width() < 100.0);
        let twist = apply(
            &p,
            &Animator::Twist {
                angle: 60.0,
                center: Point::ORIGIN,
            },
            0.0,
        );
        assert_ne!(twist.bounding_box(), p.bounding_box());
    }

    #[test]
    fn repeater_offsets_accumulate_with_scale_and_rotation() {
        let transformed =
            repeat_transform(2, Point::ORIGIN, 10.0, 5.0, 45.0, 50.0) * Point::new(20.0, 0.0);
        assert!(transformed.distance(Point::new(20.0, 15.0)) < 1e-6);
    }
}
