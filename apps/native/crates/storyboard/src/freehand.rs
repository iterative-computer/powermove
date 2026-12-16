//! Freehand strokes. [`outline`] is a faithful Rust port of perfect-freehand
//! 1.2.3 by Steve Ruiz (github.com/steveruizok/perfect-freehand): it turns a
//! stroke's input points (`[x, y, pressure]`) into the polygon that outlines
//! it, thinning with pressure, tapering and capping its ends.
//!
//! A stored sketch stroke is kept compact: [`bake`] writes the stroke as
//! perfect-freehand sees it (streamlined, with simulated pressure when the
//! input had none), [`compact`] drops points within a quarter unit of the line
//! through their neighbours, counting how far their radius strays as well
//! (Ramer–Douglas–Peucker), and rounds the rest, and [`Options::stored`]
//! outlines the result as the live stroke looked.
//!
//! perfect-freehand is MIT licensed:
//!
//! MIT License
//!
//! Copyright (c) 2021 Stephen Ruiz Ltd
//!
//! Permission is hereby granted, free of charge, to any person obtaining a copy
//! of this software and associated documentation files (the "Software"), to deal
//! in the Software without restriction, including without limitation the rights
//! to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
//! copies of the Software, and to permit persons to whom the Software is
//! furnished to do so, subject to the following conditions:
//!
//! The above copyright notice and this permission notice shall be included in all
//! copies or substantial portions of the Software.
//!
//! THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
//! IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
//! FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
//! AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
//! LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
//! OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
//! SOFTWARE.
use kurbo::Point;

const RATE_OF_PRESSURE_CHANGE: f64 = 0.275;
/// π with a tiny offset, as perfect-freehand has it.
const FIXED_PI: f64 = std::f64::consts::PI + 0.0001;
const START_CAP_SEGMENTS: f64 = 13.;
const END_CAP_SEGMENTS: f64 = 29.;
const CORNER_CAP_SEGMENTS: f64 = 13.;
/// Length at the end of a stroke left out as noise.
const END_NOISE_THRESHOLD: f64 = 3.;
const MIN_STREAMLINE_T: f64 = 0.15;
const STREAMLINE_T_RANGE: f64 = 0.85;
const MIN_RADIUS: f64 = 0.01;
const DEFAULT_FIRST_PRESSURE: f64 = 0.25;
const DEFAULT_PRESSURE: f64 = 0.5;

/// How a stroke is outlined: perfect-freehand's `StrokeOptions`.
#[derive(Clone, Copy, Debug)]
pub struct Options {
    /// The stroke's diameter at half pressure.
    pub size: f64,
    /// How much pressure changes the size (0 none; negative thickens with pressure).
    pub thinning: f64,
    /// How much to soften the outline's edges.
    pub smoothing: f64,
    /// How much to steady the input points.
    pub streamline: f64,
    /// An easing for pressure.
    pub easing: fn(f64) -> f64,
    /// Take pressure from the speed of the input instead of its pressure.
    pub simulate_pressure: bool,
    pub start: End,
    pub end: End,
    /// The stroke is complete: its last point is used as it is.
    pub last: bool,
}

/// How an end of a stroke finishes.
#[derive(Clone, Copy, Debug)]
pub struct End {
    /// A round cap, or a flat one.
    pub cap: bool,
    pub taper: Taper,
    /// The easing of the taper.
    pub easing: fn(f64) -> f64,
}

/// How far an end tapers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Taper {
    None,
    /// The whole stroke (or its size, when longer).
    Full,
    /// This far along the stroke.
    Length(f64),
}

fn linear(t: f64) -> f64 {
    t
}

fn ease_out_quad(t: f64) -> f64 {
    t * (2. - t)
}

fn ease_out_cubic(t: f64) -> f64 {
    let t = t - 1.;
    t * t * t + 1.
}

impl Default for Options {
    /// perfect-freehand's defaults.
    fn default() -> Options {
        Options {
            size: 16.,
            thinning: 0.5,
            smoothing: 0.5,
            streamline: 0.5,
            easing: linear,
            simulate_pressure: true,
            start: End {
                cap: true,
                taper: Taper::None,
                easing: ease_out_quad,
            },
            end: End {
                cap: true,
                taper: Taper::None,
                easing: ease_out_cubic,
            },
            last: false,
        }
    }
}

impl Options {
    /// A sketch stroke being drawn, `width` wide at half pressure. Pressure is
    /// simulated when the input has none (every point at 0.5).
    pub fn live(width: f64, points: &[[f64; 3]]) -> Options {
        Options {
            size: width,
            simulate_pressure: points.iter().all(|p| p[2] == DEFAULT_PRESSURE),
            ..Options::default()
        }
    }

    /// A stored sketch stroke (one [`bake`] wrote): its points are already
    /// steadied and carry their pressure.
    pub fn stored(width: f64) -> Options {
        Options {
            size: width,
            streamline: 0.,
            simulate_pressure: false,
            last: true,
            ..Options::default()
        }
    }
}

/// A point of a stroke as perfect-freehand reads it (`StrokePoint`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StrokePoint {
    pub point: [f64; 2],
    pub pressure: f64,
    /// The unit vector from this point back to the one before.
    pub vector: [f64; 2],
    /// The distance from the point before.
    pub distance: f64,
    /// The length of the stroke up to this point.
    pub running_length: f64,
}

fn add(a: [f64; 2], b: [f64; 2]) -> [f64; 2] {
    [a[0] + b[0], a[1] + b[1]]
}

fn sub(a: [f64; 2], b: [f64; 2]) -> [f64; 2] {
    [a[0] - b[0], a[1] - b[1]]
}

fn mul(a: [f64; 2], n: f64) -> [f64; 2] {
    [a[0] * n, a[1] * n]
}

fn per(a: [f64; 2]) -> [f64; 2] {
    [a[1], -a[0]]
}

fn neg(a: [f64; 2]) -> [f64; 2] {
    [-a[0], -a[1]]
}

fn dpr(a: [f64; 2], b: [f64; 2]) -> f64 {
    a[0] * b[0] + a[1] * b[1]
}

fn uni(a: [f64; 2]) -> [f64; 2] {
    let length = a[0].hypot(a[1]);
    [a[0] / length, a[1] / length]
}

fn dist(a: [f64; 2], b: [f64; 2]) -> f64 {
    (a[1] - b[1]).hypot(a[0] - b[0])
}

fn dist2(a: [f64; 2], b: [f64; 2]) -> f64 {
    let (dx, dy) = (a[0] - b[0], a[1] - b[1]);
    dx * dx + dy * dy
}

fn lrp(a: [f64; 2], b: [f64; 2], t: f64) -> [f64; 2] {
    add(a, mul(sub(b, a), t))
}

fn prj(a: [f64; 2], b: [f64; 2], c: f64) -> [f64; 2] {
    add(a, mul(b, c))
}

fn rot_around(a: [f64; 2], c: [f64; 2], r: f64) -> [f64; 2] {
    let (s, co) = (r.sin(), r.cos());
    let (px, py) = (a[0] - c[0], a[1] - c[1]);
    [px * co - py * s + c[0], px * s + py * co + c[1]]
}

/// Whether a pressure was given: negative or NaN pressure means none.
fn valid(pressure: f64) -> bool {
    pressure >= 0.
}

fn simulate_pressure(previous: f64, distance: f64, size: f64) -> f64 {
    let sp = (distance / size).min(1.);
    let rp = (1. - sp).min(1.);
    (previous + (rp - previous) * (sp * RATE_OF_PRESSURE_CHANGE)).min(1.)
}

fn stroke_radius(size: f64, thinning: f64, pressure: f64, easing: fn(f64) -> f64) -> f64 {
    size * easing(0.5 - thinning * (0.5 - pressure))
}

/// The outline of a stroke through `points` (`[x, y, pressure]`; a negative
/// pressure means none): perfect-freehand's `getStroke`.
pub fn outline(points: &[[f64; 3]], options: &Options) -> Vec<Point> {
    outline_points(&stroke_points(points, options), options)
}

/// The steadied points of a stroke: perfect-freehand's `getStrokePoints`.
pub fn stroke_points(points: &[[f64; 3]], options: &Options) -> Vec<StrokePoint> {
    if points.is_empty() {
        return Vec::new();
    }
    let t = MIN_STREAMLINE_T + (1. - options.streamline) * STREAMLINE_T_RANGE;
    let mut pts: Vec<[f64; 3]> = points.to_vec();
    // Points between two, so tapered ends do not draw as dashes.
    if pts.len() == 2 {
        let last = pts[1];
        pts.truncate(1);
        for i in 1..5 {
            let p = lrp(
                [pts[0][0], pts[0][1]],
                [last[0], last[1]],
                f64::from(i) / 4.,
            );
            pts.push([p[0], p[1], f64::NAN]);
        }
    }
    // A second point a unit away from a lone one.
    if pts.len() == 1 {
        let p = pts[0];
        pts.push([p[0] + 1., p[1] + 1., p[2]]);
    }
    let mut out = vec![StrokePoint {
        point: [pts[0][0], pts[0][1]],
        pressure: if valid(pts[0][2]) {
            pts[0][2]
        } else {
            DEFAULT_FIRST_PRESSURE
        },
        vector: [1., 1.],
        distance: 0.,
        running_length: 0.,
    }];
    let mut reached_minimum = false;
    let mut running_length = 0.;
    let max = pts.len() - 1;
    for (i, input) in pts.iter().enumerate().skip(1) {
        let previous = out[out.len() - 1];
        let point = if options.last && i == max {
            [input[0], input[1]]
        } else {
            lrp(previous.point, [input[0], input[1]], t)
        };
        if point == previous.point {
            continue;
        }
        let distance = dist(point, previous.point);
        running_length += distance;
        // Wait until the stroke is a size long, to steady its start.
        if i < max && !reached_minimum {
            if running_length < options.size {
                continue;
            }
            reached_minimum = true;
        }
        out.push(StrokePoint {
            point,
            pressure: if valid(input[2]) {
                input[2]
            } else {
                DEFAULT_PRESSURE
            },
            vector: uni(sub(previous.point, point)),
            distance,
            running_length,
        });
    }
    out[0].vector = out.get(1).map_or([0., 0.], |p| p.vector);
    out
}

fn taper_distance(taper: Taper, size: f64, total: f64) -> f64 {
    match taper {
        Taper::None => 0.,
        Taper::Full => size.max(total),
        Taper::Length(length) => length,
    }
}

/// The starting pressure: the first points' average, so strokes do not start fat.
fn initial_pressure(points: &[StrokePoint], simulate: bool, size: f64) -> f64 {
    points.iter().take(10).fold(points[0].pressure, |acc, p| {
        let pressure = if simulate {
            simulate_pressure(acc, p.distance, size)
        } else {
            p.pressure
        };
        (acc + pressure) / 2.
    })
}

/// Steps `t` from `from` by `step` while `keep(t)`, as perfect-freehand's loops do.
fn steps(from: f64, step: f64, keep: impl Fn(f64) -> bool) -> impl Iterator<Item = f64> {
    std::iter::successors(Some(from), move |t| Some(t + step)).take_while(move |t| keep(*t))
}

/// The outline of steadied points: perfect-freehand's `getStrokeOutlinePoints`.
pub fn outline_points(points: &[StrokePoint], options: &Options) -> Vec<Point> {
    let Options {
        size,
        smoothing,
        thinning,
        simulate_pressure: simulate,
        easing,
        start,
        end,
        last,
        ..
    } = *options;
    if points.is_empty() || size <= 0. {
        return Vec::new();
    }
    let total = points[points.len() - 1].running_length;
    let taper_start = taper_distance(start.taper, size, total);
    let taper_end = taper_distance(end.taper, size, total);
    let min_distance = (size * smoothing) * (size * smoothing);
    let mut left: Vec<[f64; 2]> = Vec::new();
    let mut right: Vec<[f64; 2]> = Vec::new();
    let mut previous_pressure = initial_pressure(points, simulate, size);
    let mut radius = stroke_radius(size, thinning, points[points.len() - 1].pressure, easing);
    let mut first_radius: Option<f64> = None;
    let mut previous_vector = points[0].vector;
    let mut previous_left = points[0].point;
    let mut previous_right = previous_left;
    let mut temp_left = previous_left;
    let mut temp_right = previous_right;
    let mut previous_sharp = false;
    for (i, p) in points.iter().enumerate() {
        let StrokePoint {
            point,
            vector,
            distance,
            running_length,
            mut pressure,
        } = *p;
        let is_last = i == points.len() - 1;
        if !is_last && total - running_length < END_NOISE_THRESHOLD {
            continue;
        }
        if thinning != 0. && !thinning.is_nan() {
            if simulate {
                pressure = simulate_pressure(previous_pressure, distance, size);
            }
            radius = stroke_radius(size, thinning, pressure, easing);
        } else {
            radius = size / 2.;
        }
        if first_radius.is_none() {
            first_radius = Some(radius);
        }
        let taper_start_strength = if running_length < taper_start {
            (start.easing)(running_length / taper_start)
        } else {
            1.
        };
        let taper_end_strength = if total - running_length < taper_end {
            (end.easing)((total - running_length) / taper_end)
        } else {
            1.
        };
        radius = MIN_RADIUS.max(radius * taper_start_strength.min(taper_end_strength));
        let next_vector = if is_last {
            vector
        } else {
            points[i + 1].vector
        };
        let next_dpr = if is_last {
            1.
        } else {
            dpr(vector, next_vector)
        };
        let previous_dpr = dpr(vector, previous_vector);
        let sharp = previous_dpr < 0. && !previous_sharp;
        let next_sharp = next_dpr < 0.;
        if sharp || next_sharp {
            // A sharp corner: a round cap at the point.
            let offset = mul(per(previous_vector), radius);
            for t in steps(0., 1. / CORNER_CAP_SEGMENTS, |t| t <= 1.) {
                temp_left = rot_around(sub(point, offset), point, FIXED_PI * t);
                left.push(temp_left);
                temp_right = rot_around(add(point, offset), point, FIXED_PI * -t);
                right.push(temp_right);
            }
            previous_left = temp_left;
            previous_right = temp_right;
            if next_sharp {
                previous_sharp = true;
            }
            continue;
        }
        previous_sharp = false;
        if is_last {
            let offset = mul(per(vector), radius);
            left.push(sub(point, offset));
            right.push(add(point, offset));
            continue;
        }
        let offset = mul(per(lrp(next_vector, vector, next_dpr)), radius);
        temp_left = sub(point, offset);
        if i <= 1 || dist2(previous_left, temp_left) > min_distance {
            left.push(temp_left);
            previous_left = temp_left;
        }
        temp_right = add(point, offset);
        if i <= 1 || dist2(previous_right, temp_right) > min_distance {
            right.push(temp_right);
            previous_right = temp_right;
        }
        previous_pressure = pressure;
        previous_vector = vector;
    }
    let first_point = points[0].point;
    let last_point = if points.len() > 1 {
        points[points.len() - 1].point
    } else {
        add(points[0].point, [1., 1.])
    };
    let mut start_cap: Vec<[f64; 2]> = Vec::new();
    let mut end_cap: Vec<[f64; 2]> = Vec::new();
    if points.len() == 1 {
        if !(taper_start != 0. || taper_end != 0.) || last {
            let dot_radius = first_radius.filter(|r| *r != 0.).unwrap_or(radius);
            return dot(first_point, dot_radius)
                .into_iter()
                .map(|p| Point::new(p[0], p[1]))
                .collect();
        }
    } else {
        if taper_start != 0. {
            // A tapered start has no cap.
        } else if start.cap {
            let right_point = right[0];
            start_cap.extend(
                steps(1. / START_CAP_SEGMENTS, 1. / START_CAP_SEGMENTS, |t| {
                    t <= 1.
                })
                .map(|t| rot_around(right_point, first_point, FIXED_PI * t)),
            );
        } else {
            let corners = sub(left[0], right[0]);
            let (a, b) = (mul(corners, 0.5), mul(corners, 0.51));
            start_cap.extend([
                sub(first_point, a),
                sub(first_point, b),
                add(first_point, b),
                add(first_point, a),
            ]);
        }
        let direction = per(neg(points[points.len() - 1].vector));
        if taper_end != 0. {
            end_cap.push(last_point);
        } else if end.cap {
            let from = prj(last_point, direction, radius);
            end_cap.extend(
                steps(1. / END_CAP_SEGMENTS, 1. / END_CAP_SEGMENTS, |t| t < 1.)
                    .map(|t| rot_around(from, last_point, FIXED_PI * 3. * t)),
            );
        } else {
            end_cap.extend([
                add(last_point, mul(direction, radius)),
                add(last_point, mul(direction, radius * 0.99)),
                sub(last_point, mul(direction, radius * 0.99)),
                sub(last_point, mul(direction, radius)),
            ]);
        }
    }
    left.into_iter()
        .chain(end_cap)
        .chain(right.into_iter().rev())
        .chain(start_cap)
        .map(|p| Point::new(p[0], p[1]))
        .collect()
}

/// A round dot for a stroke too short to have a direction.
fn dot(center: [f64; 2], radius: f64) -> Vec<[f64; 2]> {
    let start = prj(
        center,
        uni(per(sub(center, add(center, [1., 1.])))),
        -radius,
    );
    steps(1. / START_CAP_SEGMENTS, 1. / START_CAP_SEGMENTS, |t| {
        t <= 1.
    })
    .map(|t| rot_around(start, center, FIXED_PI * 2. * t))
    .collect()
}

/// The stroke as perfect-freehand sees it: steadied points, each with the
/// pressure its outline uses (simulated from speed when `options` simulate
/// it). Outlined with [`Options::stored`], it draws as the input did.
pub fn bake(points: &[[f64; 3]], options: &Options) -> Vec<[f64; 3]> {
    let steadied = stroke_points(
        points,
        &Options {
            last: true,
            ..*options
        },
    );
    if steadied.is_empty() {
        return Vec::new();
    }
    let mut previous = initial_pressure(&steadied, options.simulate_pressure, options.size);
    steadied
        .iter()
        .map(|p| {
            let pressure = if options.simulate_pressure {
                simulate_pressure(previous, p.distance, options.size)
            } else {
                p.pressure
            };
            previous = pressure;
            [p.point[0], p.point[1], pressure]
        })
        .collect()
}

/// `points` without those the outline of a stroke `width` wide does not
/// need (Ramer–Douglas–Peucker): a point goes when its distance from the
/// line through the points kept round it, plus how far its radius is from
/// the one between theirs, is within `tolerance`. The first and last points
/// always stay.
pub fn simplify(points: &[[f64; 3]], width: f64, tolerance: f64) -> Vec<[f64; 3]> {
    if points.len() < 3 {
        return points.to_vec();
    }
    let stored = Options::stored(width);
    let radius = |p: &[f64; 3]| {
        let pressure = if valid(p[2]) { p[2] } else { DEFAULT_PRESSURE };
        stroke_radius(stored.size, stored.thinning, pressure, stored.easing)
    };
    let mut keep = vec![false; points.len()];
    keep[0] = true;
    keep[points.len() - 1] = true;
    let mut spans = vec![(0, points.len() - 1)];
    while let Some((first, last)) = spans.pop() {
        let (a, b) = (
            [points[first][0], points[first][1]],
            [points[last][0], points[last][1]],
        );
        let (from, to) = (radius(&points[first]), radius(&points[last]));
        let mut farthest = (0., first);
        for (i, p) in points.iter().enumerate().take(last).skip(first + 1) {
            let (d, t) = segment_distance([p[0], p[1]], a, b);
            let d = d + (radius(p) - (from + (to - from) * t)).abs();
            if d > farthest.0 {
                farthest = (d, i);
            }
        }
        if farthest.0 > tolerance {
            keep[farthest.1] = true;
            spans.push((first, farthest.1));
            spans.push((farthest.1, last));
        }
    }
    points
        .iter()
        .zip(keep)
        .filter_map(|(p, k)| k.then_some(*p))
        .collect()
}

/// How far `p` is from the segment from `a` to `b`, and how far along it the
/// nearest point is (0 at `a`, 1 at `b`).
fn segment_distance(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> (f64, f64) {
    let ab = sub(b, a);
    let length = dpr(ab, ab);
    if length == 0. {
        return (dist(p, a), 0.);
    }
    let t = (dpr(sub(p, a), ab) / length).clamp(0., 1.);
    (dist(p, add(a, mul(ab, t))), t)
}

/// A stroke `width` wide ready to store: [`simplify`] at a quarter unit, then
/// positions rounded to hundredths and pressure to thousandths. A stroke left
/// with two points gets a third midway between them, since perfect-freehand
/// draws two points at its default pressure past the first.
pub fn compact(points: &[[f64; 3]], width: f64) -> Vec<[f64; 3]> {
    let round = |v: f64, scale: f64| (v * scale).round() / scale;
    let mut kept = simplify(points, width, 0.25);
    if let [a, b] = kept[..] {
        kept.insert(
            1,
            [(a[0] + b[0]) / 2., (a[1] + b[1]) / 2., (a[2] + b[2]) / 2.],
        );
    }
    kept.into_iter()
        .map(|p| [round(p[0], 100.), round(p[1], 100.), round(p[2], 1000.)])
        .collect()
}
