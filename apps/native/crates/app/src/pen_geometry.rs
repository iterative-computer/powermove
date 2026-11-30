//! Vector pointer geometry in composition space. Hit radii are screen points,
//! and drag writes are converted back through the target's affine transform.
use super::{Hit, REACH, Side, Target, Vertex};
use crate::gizmo::{inverse_point, transform};

pub(super) type Point = [f64; 2];

pub(super) fn add(a: Point, b: Point) -> Point {
    [a[0] + b[0], a[1] + b[1]]
}

pub(super) fn sub(a: Point, b: Point) -> Point {
    [a[0] - b[0], a[1] - b[1]]
}

fn times(a: Point, n: f64) -> Point {
    [a[0] * n, a[1] * n]
}

pub(super) fn length(a: Point) -> f64 {
    a[0].hypot(a[1])
}

pub(super) fn angle_snap(origin: Point, at: Point) -> Point {
    let delta = sub(at, origin);
    let step = std::f64::consts::FRAC_PI_4;
    let angle = (delta[1].atan2(delta[0]) / step).round() * step;
    add(origin, times([angle.cos(), angle.sin()], length(delta)))
}

pub(super) fn local_delta(matrix: &[f64; 6], delta: Point) -> Option<Point> {
    let mut linear = *matrix;
    linear[4..].fill(0.);
    inverse_point(&linear, delta)
}

impl Vertex {
    pub(super) fn at(&self) -> Point {
        [self.x, self.y]
    }

    pub(super) fn tangent(&self, side: Side) -> Point {
        match side {
            Side::In => [self.in_x, self.in_y],
            _ => [self.out_x, self.out_y],
        }
    }

    pub(super) fn end(&self, side: Side) -> Point {
        add(self.at(), self.tangent(side))
    }

    pub(super) fn move_by(&mut self, [dx, dy]: Point) {
        self.x += dx;
        self.y += dy;
    }

    pub(super) fn moved_tangent(&mut self, side: Side, delta: Point, split: bool) {
        let (mine, other) = if side == Side::In {
            (Side::In, Side::Out)
        } else {
            (Side::Out, Side::In)
        };
        let handle = add(self.tangent(mine), delta);
        if split {
            self.mirroring = Mirroring::None;
        }
        match self.mirroring {
            Mirroring::None => {}
            Mirroring::AngleAndLength => self.set_tangent(other, times(handle, -1.)),
            Mirroring::Angle if length(handle) > 0. => {
                self.set_tangent(
                    other,
                    times(handle, -length(self.tangent(other)) / length(handle)),
                );
            }
            Mirroring::Angle => {}
        }
        self.set_tangent(mine, handle);
    }

    pub(super) fn set_tangent(&mut self, side: Side, [x, y]: Point) {
        if side == Side::In {
            self.in_x = x;
            self.in_y = y;
        } else {
            self.out_x = x;
            self.out_y = y;
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Mirroring {
    #[default]
    None,
    Angle,
    AngleAndLength,
}

impl Mirroring {
    pub(super) fn from_value(value: &pm_model::Value) -> Self {
        match value.get("mirroring").and_then(pm_model::Value::as_str) {
            Some("angle") => Self::Angle,
            Some("angleAndLength") => Self::AngleAndLength,
            _ => Self::None,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Cubic(pub(super) [Point; 4]);

impl Cubic {
    pub(super) fn at(self, t: f64) -> Point {
        let [a, b, c, d] = self.0;
        let u = 1. - t;
        add(
            add(times(a, u * u * u), times(b, 3. * u * u * t)),
            add(times(c, 3. * u * t * t), times(d, t * t * t)),
        )
    }

    pub(super) fn project(self, matrix: &[f64; 6]) -> Self {
        Self(self.0.map(|p| transform(matrix, p)))
    }

    // Find the closest portion by sampling, then refine it on the same
    // cubic. The result is the parameter to pass to the topology command.
    fn closest(self, at: Point) -> (f64, f64) {
        let distance = |t| length(sub(self.at(t), at));
        const SAMPLES: usize = 32;
        let best = (0..=SAMPLES)
            .map(|i| (i, distance(i as f64 / SAMPLES as f64)))
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map_or(0, |(index, _)| index);
        let mut low = best.saturating_sub(1) as f64 / SAMPLES as f64;
        let mut high = (best + 1).min(SAMPLES) as f64 / SAMPLES as f64;
        for _ in 0..16 {
            let a = (2. * low + high) / 3.;
            let b = (low + 2. * high) / 3.;
            if distance(a) < distance(b) {
                high = b;
            } else {
                low = a;
            }
        }
        let t = (low + high) * 0.5;
        (t, distance(t))
    }
}

impl Target {
    pub(super) fn segments(&self) -> usize {
        let count = self.vertices.len();
        if self.closed && count > 1 {
            count
        } else {
            count.saturating_sub(1)
        }
    }

    pub(super) fn cubic(&self, index: usize) -> Cubic {
        let a = &self.vertices[index];
        let b = &self.vertices[(index + 1) % self.vertices.len()];
        Cubic([a.at(), a.end(Side::Out), b.end(Side::In), b.at()])
    }

    pub(super) fn neighbour(&self, index: usize, direction: i32) -> Option<usize> {
        let count = self.vertices.len() as i32;
        let next = index as i32 + direction;
        if count == 0 || !self.closed && !(0..count).contains(&next) {
            return None;
        }
        Some(next.rem_euclid(count) as usize)
    }

    pub(super) fn handle_visibility(
        &self,
        index: usize,
        side: Side,
        selected: &std::collections::HashSet<&str>,
    ) -> f32 {
        let is_selected = |i: usize| selected.contains(self.vertices[i].id.as_str());
        if is_selected(index) {
            return 1.;
        }
        let toward = if side == Side::In { -1 } else { 1 };
        if self.neighbour(index, toward).is_some_and(is_selected) {
            0.5
        } else {
            0.
        }
    }

    pub(super) fn toggled_point(&self, index: usize) -> Vertex {
        let mut point = self.vertices[index].clone();
        if length(point.tangent(Side::In)) > 0. || length(point.tangent(Side::Out)) > 0. {
            point.set_tangent(Side::In, [0.; 2]);
            point.set_tangent(Side::Out, [0.; 2]);
            point.mirroring = Mirroring::None;
            return point;
        }

        let current = point.at();
        let prev = self.neighbour(index, -1).map(|i| self.vertices[i].at());
        let next = self.neighbour(index, 1).map(|i| self.vertices[i].at());
        let direction = match (prev, next) {
            (Some(prev), Some(next)) => times(sub(next, prev), 1. / 6.),
            (Some(prev), None) => times(sub(current, prev), 1. / 3.),
            (None, Some(next)) => times(sub(next, current), 1. / 3.),
            _ => [0.; 2],
        };
        point.set_tangent(Side::In, times(direction, -1.));
        point.set_tangent(Side::Out, direction);
        point.mirroring = Mirroring::AngleAndLength;
        point
    }

    pub(super) fn bent_points(&self, index: usize, t: f64, delta: Point) -> [Vertex; 2] {
        let mut a = self.vertices[index].clone();
        let mut b = self.vertices[(index + 1) % self.vertices.len()].clone();
        let u = 1. - t;
        // Translating both control points by delta/(3tu) moves the grabbed
        // curve position by delta while the endpoints stay in place.
        let d = times(delta, 1. / (3. * t * u));
        a.set_tangent(Side::Out, add(a.tangent(Side::Out), d));
        b.set_tangent(Side::In, add(b.tangent(Side::In), d));
        [a, b]
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct SegmentHit {
    pub(super) target: usize,
    pub(super) index: usize,
    pub(super) t: f64,
}

pub(super) fn segment_hit(targets: &[Target], at: Point, scale: f64) -> Option<SegmentHit> {
    let mut best = REACH / scale.max(0.02);
    let mut result = None;
    for (index, target) in targets.iter().enumerate() {
        for i in 0..target.segments() {
            let curve = target.cubic(i).project(&target.matrix);
            // The control hull bounds the curve, so nearby hit tests never
            // sample segments well away from the pointer.
            if (0..2).any(|axis| {
                curve.0.iter().all(|p| p[axis] < at[axis] - best)
                    || curve.0.iter().all(|p| p[axis] > at[axis] + best)
            }) {
                continue;
            }
            let (t, distance) = curve.closest(at);
            if distance < best && (0.005..0.995).contains(&t) {
                best = distance;
                result = Some(SegmentHit {
                    target: index,
                    index: i,
                    t,
                });
            }
        }
    }
    result
}

pub(super) fn point_hit(
    targets: &[Target],
    at: Point,
    scale: f64,
    visible: impl Fn(usize, usize, Side) -> bool,
) -> Option<Hit> {
    let mut best = REACH / scale.max(0.02);
    let mut result = None;
    for (t, target) in targets.iter().enumerate() {
        for (index, vertex) in target.vertices.iter().enumerate() {
            if vertex.generated {
                continue;
            }
            for side in [Side::Point, Side::In, Side::Out] {
                if side != Side::Point
                    && (length(vertex.tangent(side)) == 0. || !visible(t, index, side))
                {
                    continue;
                }
                let local = if side == Side::Point {
                    vertex.at()
                } else {
                    vertex.end(side)
                };
                let distance = length(sub(transform(&target.matrix, local), at));
                if distance < best {
                    best = distance;
                    result = Some(Hit {
                        target: t,
                        index,
                        side,
                    });
                }
            }
        }
    }
    result
}

impl Target {
    pub(super) fn bounds(&self) -> Option<pm_vector::kurbo::Rect> {
        use pm_vector::kurbo::{CubicBez, ParamCurveExtrema, Rect};
        let first = self.vertices.first()?;
        let mut rect = Rect::from_points((first.x, first.y), (first.x, first.y));
        for i in 0..self.segments() {
            let [a, b, c, d] = self.cubic(i).0.map(|[x, y]| (x, y));
            rect = rect.union(CubicBez::new(a, b, c, d).bounding_box());
        }
        Some(rect)
    }

    pub(super) fn area(&self) -> f64 {
        use pm_vector::kurbo::{CubicBez, ParamCurveArea};
        if !self.closed {
            return 0.;
        }
        (0..self.segments())
            .map(|i| {
                let [a, b, c, d] = self.cubic(i).0.map(|[x, y]| (x, y));
                CubicBez::new(a, b, c, d).signed_area()
            })
            .sum()
    }

    pub(super) fn bounds_center(&self) -> Point {
        self.bounds().map_or([0.; 2], |bounds| {
            let center = bounds.center();
            [center.x, center.y]
        })
    }
}

pub(super) fn distance_to_line(at: Point, a: Point, b: Point) -> f64 {
    let delta = sub(b, a);
    let relative = sub(at, a);
    let span = delta[0] * delta[0] + delta[1] * delta[1];
    if span == 0. {
        return length(relative);
    }
    let t = ((relative[0] * delta[0] + relative[1] * delta[1]) / span).clamp(0., 1.);
    length(sub(at, add(a, times(delta, t))))
}
