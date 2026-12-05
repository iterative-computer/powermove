//! Move snapping (viewer.ts `snapBox`): the moving selection's box corners
//! and centre align with the composition's and other layers' within 8
//! display points per axis; ties go to the shorter guide. A handle resize
//! snaps the edges it moves to the same targets.
use super::{GizmoSurface, Pose, project_box};
use gpui::*;
use pm_eval::evaluator::outside_layer_span;
use pm_kernel::QueryMirror;

pub const DISTANCE: f64 = 8.;
/// A guide from where a moved point lands to what it met.
pub type Guide = ([f64; 2], [f64; 2]);
/// Layers read for candidates; beyond this a huge composition snaps to its
/// frame and the first layers only.
const MAX_LAYERS: usize = 400;

fn box_of(points: impl Iterator<Item = [f64; 2]>) -> Option<[f64; 4]> {
    points.fold(None, |b, p| {
        Some(match b {
            None => [p[0], p[1], p[0], p[1]],
            Some([x0, y0, x1, y1]) => [x0.min(p[0]), y0.min(p[1]), x1.max(p[0]), y1.max(p[1])],
        })
    })
}
fn corners_and_centre(b: [f64; 4]) -> [[f64; 2]; 5] {
    let [x0, y0, x1, y1] = b;
    [
        [x0, y0],
        [x1, y0],
        [x1, y1],
        [x0, y1],
        [(x0 + x1) / 2., (y0 + y1) / 2.],
    ]
}
/// What a move can snap to: the composition box and the other active layers.
pub fn points(p: &pm_kernel::Published, moving: &[String], time: f64) -> Option<Vec<[f64; 2]>> {
    let root = p.snapshot.root()?;
    // The composition the viewer renders (a root-level project is its own).
    let comp = pm_kernel::model::comp_node(root, Some(&p.snapshot.render_comp())).unwrap_or(root);
    let size = |k: &str| comp.get(k).and_then(crate::node_number).unwrap_or(0.);
    let mut out = corners_and_centre([0., 0., size("w"), size("h")]).to_vec();
    let mut mirror = QueryMirror::new(p);
    for (layer, id) in pm_kernel::model::layers_of(comp)
        .filter_map(|layer| {
            let id = pm_eval::node::string(layer.get("id"))?.as_str()?;
            Some((layer, id))
        })
        .filter(|(layer, id)| {
            !moving.iter().any(|moving| moving == id)
                && !matches!(
                    pm_eval::node::string(layer.get("type")).and_then(pm_model::JsString::as_str),
                    Some("audio" | "camera" | "group")
                )
        })
        .take(MAX_LAYERS)
    {
        if outside_layer_span(layer, time) {
            continue;
        }
        let q = mirror.queries();
        if !q.active(None, id, time).unwrap_or(false) {
            continue;
        }
        let Ok(Some(b)) = crate::text_host::query(p, |q| q.bounds(None, id, time)) else {
            continue;
        };
        let Some((corners, _)) = project_box(mirror.queries(), id, time, b) else {
            continue;
        };
        if let Some(b) = box_of(corners.into_iter()) {
            out.extend(corners_and_centre(b));
        }
    }
    Some(out)
}
/// The selection's box after `delta`, as snap points.
pub fn box_points(poses: &[Pose], delta: [f64; 2]) -> Vec<[f64; 2]> {
    box_of(poses.iter().flat_map(|p| p.corners))
        .map(|b| {
            corners_and_centre([
                b[0] + delta[0],
                b[1] + delta[1],
                b[2] + delta[0],
                b[3] + delta[1],
            ])
            .to_vec()
        })
        .unwrap_or_default()
}
/// The correction on each unlocked axis and the guides it draws, each from
/// where the moved point lands to what it met.
pub fn snap(
    moving: &[[f64; 2]],
    targets: &[[f64; 2]],
    threshold: f64,
    axes: [bool; 2],
) -> ([f64; 2], Vec<Guide>) {
    snap_with_rulers(moving, targets, &[], threshold, axes)
}
/// Ruler guides are targets on their own axis only. Their feedback endpoint
/// stays at the ruler origin so moving along a guide does not repeat haptics.
pub fn snap_with_rulers(
    moving: &[[f64; 2]],
    targets: &[[f64; 2]],
    rulers: &[crate::gizmo::viewer_rulers::RulerGuide],
    threshold: f64,
    axes: [bool; 2],
) -> ([f64; 2], Vec<Guide>) {
    let best = |axis: usize| {
        let mut best: Option<(f64, f64, [f64; 2], [f64; 2])> = None;
        for &m in moving {
            let ruler_targets = rulers.iter().filter_map(|guide| {
                let guide_axis = match guide.axis {
                    crate::gizmo::viewer_rulers::Axis::Vertical => 0,
                    crate::gizmo::viewer_rulers::Axis::Horizontal => 1,
                };
                (guide_axis == axis && guide.at.is_finite()).then(|| {
                    let mut point = [0., 0.];
                    point[axis] = guide.at;
                    point
                })
            });
            for t in targets.iter().copied().chain(ruler_targets) {
                let offset = t[axis] - m[axis];
                let distance = offset.abs();
                let cross = (t[1 - axis] - m[1 - axis]).abs();
                if distance <= threshold
                    && best.is_none_or(|(d, c, _, _)| distance < d || (distance == d && cross < c))
                {
                    best = Some((distance, cross, m, t));
                }
            }
        }
        best.map(|(_, _, m, t)| (t[axis] - m[axis], m, t))
    };
    let x = best(0).filter(|_| axes[0]);
    let y = best(1).filter(|_| axes[1]);
    let offset = [x.map_or(0., |s| s.0), y.map_or(0., |s| s.0)];
    let mut guides = vec![];
    for found in [x, y].into_iter().flatten() {
        let (_, m, t) = found;
        guides.push(([m[0] + offset[0], m[1] + offset[1]], t));
    }
    (offset, guides)
}
/// A handle drag's pointer, corrected so the edges the handle moves land on
/// what they meet (the frame's edges and centre lines, other layers' edges
/// and centres), and the guides it draws. Only an upright, unturned 2D box
/// snaps; a corner that keeps the aspect follows the nearer catch.
#[allow(clippy::too_many_arguments)]
pub(super) fn resize_target(
    pose: &Pose,
    index: usize,
    origin: [f64; 2],
    at: [f64; 2],
    from_centre: bool,
    keeps_aspect: bool,
    targets: &[[f64; 2]],
    rulers: &[crate::gizmo::viewer_rulers::RulerGuide],
    threshold: f64,
) -> ([f64; 2], Vec<Guide>) {
    let c = pose.corners;
    let upright = (c[0][1] - c[1][1]).abs() < 1e-6
        && (c[3][1] - c[2][1]).abs() < 1e-6
        && (c[0][0] - c[3][0]).abs() < 1e-6
        && (c[1][0] - c[2][0]).abs() < 1e-6;
    if pose.locked || pose.screen_box || pose.plane.is_some() || !upright {
        return (at, vec![]);
    }
    let (u, v) = super::HANDLES[index];
    let active = [u != 0.5, v != 0.5];
    let handle = pose.handle(index);
    let point = |u: f64, v: f64| {
        let top = super::lerp(c[0], c[1], u);
        let bottom = super::lerp(c[3], c[2], u);
        super::lerp(top, bottom, v)
    };
    let pivot = if from_centre {
        point(0.5, 0.5)
    } else {
        point(
            if active[0] { 1. - u } else { 0.5 },
            if active[1] { 1. - v } else { 0.5 },
        )
    };
    let moved = [handle[0] + at[0] - origin[0], handle[1] + at[1] - origin[1]];
    let catch = |axis: usize| {
        let mut axes = [false; 2];
        axes[axis] = active[axis];
        let (offset, guides) = snap_with_rulers(&[moved], targets, rulers, threshold, axes);
        guides.into_iter().next().map(|guide| (offset[axis], guide))
    };
    let (x, y) = (catch(0), catch(1));
    if keeps_aspect && active[0] && active[1] {
        // One factor for both axes: the nearer catch decides it, and the
        // corner moves along its diagonal from the fixed point.
        let nearer = match (x, y) {
            (Some(x), Some(y)) if y.0.abs() < x.0.abs() => Some((1, y)),
            (Some(x), _) => Some((0, x)),
            (None, Some(y)) => Some((1, y)),
            (None, None) => None,
        };
        let Some((axis, (offset, guide))) = nearer else {
            return (at, vec![]);
        };
        let span = handle[axis] - pivot[axis];
        if span.abs() < 1e-9 {
            return (at, vec![]);
        }
        let f = (moved[axis] + offset - pivot[axis]) / span;
        let corner = [
            pivot[0] + (handle[0] - pivot[0]) * f,
            pivot[1] + (handle[1] - pivot[1]) * f,
        ];
        let at = [origin[0] + corner[0] - handle[0], origin[1] + corner[1] - handle[1]];
        return (at, vec![(corner, guide.1)]);
    }
    let offset = [x.map_or(0., |s| s.0), y.map_or(0., |s| s.0)];
    let landed = [moved[0] + offset[0], moved[1] + offset[1]];
    let guides = [x, y]
        .into_iter()
        .flatten()
        .map(|(_, guide)| (landed, guide.1))
        .collect();
    ([at[0] + offset[0], at[1] + offset[1]], guides)
}
/// The system's alignment feedback when a move catches a guide.
pub fn haptic() {
    use objc2_app_kit::{
        NSHapticFeedbackManager, NSHapticFeedbackPattern, NSHapticFeedbackPerformanceTime,
        NSHapticFeedbackPerformer,
    };
    let performer = NSHapticFeedbackManager::defaultPerformer();
    performer.performFeedbackPattern_performanceTime(
        NSHapticFeedbackPattern::Alignment,
        NSHapticFeedbackPerformanceTime::Now,
    );
}
impl GizmoSurface {
    /// viewer-chrome.md: 1 pt accent guides.
    pub(super) fn guides_paint(&self, frame: super::ViewFrame, window: &mut Window) {
        let ink = rgb(self.tokens.colors.accent);
        let at = |p: [f64; 2]| {
            frame.origin
                + point(
                    px((p[0] * frame.scale) as f32),
                    px((p[1] * frame.scale) as f32),
                )
        };
        // Each guide runs from the dragged point to its target; both ends get a
        // small cross so the points that caught read at a glance (v1).
        let cross = px(self.tokens.metrics.gap / 2.);
        for &(a, b) in &self.guides {
            let mut line = PathBuilder::stroke(px(1.));
            line.move_to(at(a));
            line.line_to(at(b));
            for end in [at(a), at(b)] {
                line.move_to(end - point(cross, cross));
                line.line_to(end + point(cross, cross));
                line.move_to(end + point(-cross, cross));
                line.line_to(end + point(cross, -cross));
            }
            if let Ok(line) = line.build() {
                window.paint_path(line, ink);
            }
        }
    }
}
#[cfg(test)]
mod tests {
    #[test]
    fn the_nearest_candidate_wins_on_each_unlocked_axis() {
        let moving = [[10., 10.], [20., 20.]];
        let targets = [[13., 50.], [0., 23.], [100., 100.]];
        let (offset, guides) = super::snap(&moving, &targets, 4., [true, true]);
        assert_eq!(offset, [3., 3.]);
        assert_eq!(guides.len(), 2);
        let (offset, _) = super::snap(&moving, &targets, 4., [true, false]);
        assert_eq!(offset, [3., 0.]);
        let (offset, _) = super::snap(&moving, &targets, 2., [true, true]);
        assert_eq!(offset, [0., 0.]);
    }
}

#[cfg(test)]
mod ruler_snap_tests {
    use super::{DISTANCE, snap_with_rulers};
    use crate::gizmo::viewer_rulers::{Axis, RulerGuide};
    #[test]
    fn ruler_guides_snap_only_their_own_axis() {
        let rulers = [RulerGuide {
            axis: Axis::Vertical,
            at: 14.,
        }];
        let (delta, guides) = snap_with_rulers(&[[10., 13.]], &[], &rulers, DISTANCE, [true, true]);
        assert_eq!(delta, [4., 0.]);
        assert_eq!(guides, vec![([14., 13.], [14., 0.])]);
        let (_, moved) = snap_with_rulers(&[[10., 20.]], &[], &rulers, DISTANCE, [true, true]);
        assert_eq!(
            guides[0].1, moved[0].1,
            "staying on a guide keeps its haptic target"
        );
    }
    #[test]
    fn guides_use_eight_screen_points_at_each_zoom() {
        for zoom in [0.25, 1., 4.] {
            let threshold = DISTANCE / zoom;
            let guide = [RulerGuide {
                axis: Axis::Horizontal,
                at: threshold,
            }];
            assert_eq!(
                snap_with_rulers(&[[0., 0.]], &[], &guide, threshold, [true, true]).0,
                [0., threshold]
            );
            let outside = [RulerGuide {
                axis: Axis::Horizontal,
                at: threshold + 0.01,
            }];
            assert_eq!(
                snap_with_rulers(&[[0., 0.]], &[], &outside, threshold, [true, true]).0,
                [0., 0.]
            );
        }
    }
    #[test]
    fn locked_axes_do_not_snap_and_nearest_target_wins() {
        let rulers = [
            RulerGuide {
                axis: Axis::Vertical,
                at: 14.,
            },
            RulerGuide {
                axis: Axis::Horizontal,
                at: 15.,
            },
        ];
        assert_eq!(
            snap_with_rulers(&[[10., 10.]], &[], &rulers, DISTANCE, [false, true]).0,
            [0., 5.]
        );
        assert_eq!(
            snap_with_rulers(
                &[[10., 10.]],
                &[[12., 30.]],
                &rulers,
                DISTANCE,
                [true, true]
            )
            .0,
            [2., 5.]
        );
    }
}

#[cfg(test)]
mod span_tests {
    #[test]
    fn snap_prefilter_preserves_paired_cuts_and_lets_the_evaluator_own_endpoints() {
        let layer = |source| pm_model::Node::from_value(pm_model::json::parse(source).unwrap(), 1);
        let plain = layer(r#"{"from":2,"dur":3}"#);
        assert!(super::outside_layer_span(&plain, 1.));
        assert!(super::outside_layer_span(&plain, 6.));
        assert!(!super::outside_layer_span(&plain, 2.));
        assert!(!super::outside_layer_span(&plain, 5.));
        assert!(!super::outside_layer_span(&plain, 5.0000015));
        let paired = layer(r#"{"from":2,"dur":3,"transitionOut":{"paired":"next"}}"#);
        assert!(!super::outside_layer_span(&paired, 5.1));
        let legacy = layer(r#"{"from":"2","dur":"3"}"#);
        assert!(!super::outside_layer_span(&legacy, 1.));
    }
}
