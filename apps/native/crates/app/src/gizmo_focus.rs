//! Focus belongs to the shot, even when the artist picks through Free View.
use super::*;
use pm_protocol::common::TICKS_PER_SECOND;

fn distance(shot: View, point: Vec3) -> Option<f64> {
    pm_scene3d::service::focus_depth(shot.position, shot.target, point)
        .filter(|d| (0.05..=100_000.).contains(d))
}

fn ticks(time: f64) -> i64 {
    (time * TICKS_PER_SECOND as f64).round() as i64
}

impl GizmoSurface {
    fn selected_focus_camera(&self, scene: &Scene) -> Option<String> {
        let (camera, _) = scene.focus.as_ref()?;
        let p = self.kernel.published(&self.project)?;
        (p.revision() == scene.revision && p.selection.layers() == [camera.as_str()])
            .then(|| camera.clone())
    }

    pub fn toggle_focus_pick(&mut self, layer: &str, cx: &mut Context<Self>) -> &'static str {
        self.studio.focus_sequence = self.studio.focus_sequence.wrapping_add(1);
        let was_active = self.studio.focus_pick.take().as_deref() == Some(layer);
        self.studio.part_pick = None;
        self.studio.hovered_part = None;
        self.studio.hovered_part_seq = self.studio.hovered_part_seq.wrapping_add(1);
        self.cursor = CursorStyle::Arrow;
        self.redraw(cx);
        if was_active {
            return "";
        }
        if self
            .studio
            .scene
            .as_ref()
            .and_then(|sc| self.selected_focus_camera(sc))
            .as_deref()
            != Some(layer)
        {
            return "Select the active shot camera and enable Depth of Field.";
        }
        self.studio.focus_pick = Some(layer.to_owned());
        self.cursor = CursorStyle::Crosshair;
        "Click a surface to set focus. Press Esc to cancel."
    }

    pub(in crate::gizmo) fn pick_focus(
        &mut self,
        at: [f64; 2],
        frame: ViewFrame,
        cx: &mut Context<Self>,
    ) {
        let Some(scene) = self.studio.scene.clone() else {
            return;
        };
        let Some(layer) = self.studio.focus_pick.clone() else {
            return;
        };
        let uv = [
            (at[0] / frame.size[0]) as f32,
            (at[1] / frame.size[1]) as f32,
        ];
        if !uv.iter().all(|x| (0.0..=1.0).contains(x)) {
            self.host
                .report("Click inside the preview to set focus.".into(), cx);
            return;
        }
        self.studio.focus_sequence = self.studio.focus_sequence.wrapping_add(1);
        let sequence = self.studio.focus_sequence;
        let pose = self.studio.view();
        let Some(rx) = self
            .host
            .pick_surface(uv, pm_engine_service::SurfaceQueryKind::Click, cx)
        else {
            self.host
                .report("Wait for the preview, then click again.".into(), cx);
            return;
        };
        cx.spawn(async move |this, cx| {
            let reply = rx.recv().await;
            let _ = this.update(cx, |s, cx| {
                if s.studio.focus_sequence != sequence
                    || s.studio.focus_pick.as_ref() != Some(&layer)
                {
                    return;
                }
                let Ok(Ok(reply)) = reply else {
                    s.host
                        .report("The preview changed. Pick the surface again.".into(), cx);
                    return;
                };
                if s.studio.view() != pose
                    || s.selected_focus_camera(&scene).as_ref() != Some(&layer)
                    || reply.time.get() != ticks(scene.time)
                    || ticks(s.host.time(cx)) != ticks(scene.time)
                    || reply.stamp.revision != scene.revision
                {
                    s.host
                        .report("The shot changed. Pick the surface again.".into(), cx);
                    return;
                }
                let Some(hit) = reply.hit else {
                    s.host.report(
                        "No surface here. Pick another point or press Esc.".into(),
                        cx,
                    );
                    return;
                };
                let point = hit.point.map(f64::from);
                let Some(depth) = distance(scene.shot, point) else {
                    s.host
                        .report("Pick a point in front of the shot camera.".into(), cx);
                    return;
                };
                s.studio.focus_pick = None;
                s.cursor = CursorStyle::Arrow;
                s.queue.push_back(Job::Transact(
                    "Set Focus Distance",
                    vec![set(&layer, "camera.focusDistance", depth, scene.time)],
                    None,
                ));
                s.pump(cx);
                s.flash_focus(depth, Some(point), cx);
                s.host.report(format!("Focus distance {depth:.2}"), cx);
            });
        })
        .detach();
    }
}

use pm_render::scene3d::provider::FocusGrid;
use std::time::Duration;

pub(super) struct Guide {
    pose: View,
    distance: f64,
    picked: Option<Vec3>,
    grid: Option<FocusGrid>,
    // Replacing either task cancels it, including replies from an older view.
    _survey: Task<()>,
    clear: Task<()>,
}

// This narrow band locates the focal plane. It does not claim everything
// outside it is blurred, which also depends on the aperture and output size.
fn near_plane(p: [f32; 4], shot: View, depth: f64) -> bool {
    p[3] > 0.
        && distance(shot, [p[0], p[1], p[2]].map(f64::from))
            .is_some_and(|z| (z - depth).abs() <= (depth * 0.02).max(0.005))
}

// One representative point per 4x4 cell. A changing patch of foreground
// must not reshuffle every dot on a stationary wall.
fn plane_points(grid: &FocusGrid, shot: View, depth: f64) -> impl Iterator<Item = u32> + '_ {
    let (w, h) = (grid.width, grid.height);
    (0..h).step_by(4).flat_map(move |y| {
        (0..w).step_by(4).filter_map(move |x| {
            (y..(y + 4).min(h))
                .flat_map(|row| (x..(x + 4).min(w)).map(move |col| row * w + col))
                .find(|&i| near_plane(grid.points[i as usize], shot, depth))
        })
    })
}

impl GizmoSurface {
    pub(in crate::gizmo) fn sync_focus(&mut self, next: Option<&Scene>, cx: &mut Context<Self>) {
        if self.studio.focus_pick.is_none()
            && self.studio.guide.is_none()
            && next.is_none_or(|s| s.focus.is_none())
        {
            return;
        }
        let selected = next.and_then(|sc| self.selected_focus_camera(sc));
        if self.studio.focus_pick.is_some()
            && (self.studio.focus_pick != selected
                || self
                    .studio
                    .scene
                    .as_deref()
                    .zip(next)
                    .is_none_or(|(prev, next)| {
                        prev.time != next.time || prev.revision != next.revision
                    }))
        {
            self.studio.focus_pick = None;
            self.cursor = CursorStyle::Arrow;
        }
        let Some((old, new)) = self.studio.scene.as_deref().zip(next) else {
            self.studio.guide = None;
            return;
        };
        let same_view = selected.is_some()
            && old.focus.as_ref().map(|p| &p.0) == selected.as_ref()
            && old.shot == new.shot
            && old.lens == new.lens
            && old.time == new.time
            && old.width == new.width
            && old.height == new.height;
        if !same_view || self.host.playing(cx) {
            self.studio.guide = None;
            return;
        }
        if old.focus != new.focus {
            let depth = new.focus.as_ref().unwrap().1;
            if depth > 0. {
                self.flash_focus(depth, None, cx);
            } else {
                self.studio.guide = None;
            }
        } else if old.revision != new.revision {
            self.studio.guide = None;
        }
    }

    fn flash_focus(&mut self, depth: f64, picked: Option<Vec3>, cx: &mut Context<Self>) {
        let Some(pose) = self.studio.view() else {
            return;
        };
        let clear = cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(950))
                .await;
            let _ = this.update(cx, |s, cx| {
                s.studio.guide = None;
                s.redraw(cx);
            });
        });
        if let Some(g) = &mut self.studio.guide
            && g.pose == pose
        {
            if picked.is_some() || (depth - g.distance).abs() > 1e-5 {
                g.picked = picked;
            }
            g.distance = depth;
            g.clear = clear;
        } else {
            // The document may be newer than the displayed frame. Give the
            // viewer a chance to catch up without queueing up GPU requests.
            let survey = cx.spawn(async move |this, cx| {
                for delay in [0, 50, 100, 200, 300] {
                    cx.background_executor()
                        .timer(Duration::from_millis(delay))
                        .await;
                    let Ok(Some(rx)) = this.update(cx, |s, cx| {
                        if s.studio.view() != Some(pose) || s.host.playing(cx) {
                            return None;
                        }
                        s.host.pick_surface(
                            [0.5; 2],
                            pm_engine_service::SurfaceQueryKind::FocusGuide,
                            cx,
                        )
                    }) else {
                        continue;
                    };
                    if let Ok(Ok(reply)) = rx.recv().await
                        && let Some(grid) = reply.grid
                    {
                        let _ = this.update(cx, |s, cx| {
                            if let Some(g) = &mut s.studio.guide
                                && g.pose == pose
                                && ticks(s.host.time(cx)) == reply.time.get()
                            {
                                g.grid = Some(grid);
                                s.redraw(cx);
                            }
                        });
                        break;
                    }
                }
            });
            self.studio.guide = Some(Guide {
                pose,
                distance: depth,
                picked,
                grid: None,
                _survey: survey,
                clear,
            });
        }
        self.redraw(cx);
    }

    pub(super) fn focus_marks(&self, marks: &mut Vec<Mark>) {
        let Some(g) = &self.studio.guide else { return };
        let Some(eye) = self.studio.eye() else { return };
        if g.pose != eye.pose {
            return;
        }
        let shot = self.studio.scene.as_ref().unwrap().shot;
        let mint = [0.12, 1., 0.62, 1.];
        let dot = |at| Mark {
            at,
            shape: Shape::Circle,
            size: 3.,
            fill: Some(mint),
            stroke: Some([0., 0., 0., 0.65]),
            width: 0.75,
            under: false,
            halo: None,
        };
        if let Some(grid) = &g.grid {
            for i in plane_points(grid, shot, g.distance) {
                marks.push(dot([
                    ((i % grid.width) as f32 + 0.5) / grid.width as f32,
                    ((i / grid.width) as f32 + 0.5) / grid.height as f32,
                ]));
            }
        }
        if let Some(point) = g.picked
            && let Some(([x, y], _)) = eye.project(point)
        {
            let center = dot([(x / eye.width) as f32, (y / eye.height) as f32]);
            marks.push(Mark {
                size: 19.,
                fill: None,
                width: 3.5,
                ..center
            });
            marks.push(Mark {
                size: 19.,
                fill: None,
                stroke: Some(mint),
                width: 1.75,
                ..center
            });
            marks.push(center);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[::core::prelude::v1::test]
    fn focus_is_axial_even_for_an_off_axis_pick() {
        let shot = View {
            position: [2., 1., 8.],
            target: [5., 1., 4.],
            ortho: false,
            zoom: 1.,
            roll: 37.,
        };
        for point in [shot.target, [9., 2., 7.]] {
            assert!((distance(shot, point).unwrap() - 5.).abs() < 1e-9);
        }
        for point in [shot.position, [1., 1., 8.], [f64::NAN; 3]] {
            assert_eq!(distance(shot, point), None);
        }
    }

    #[::core::prelude::v1::test]
    fn guide_rejects_misses_and_tracks_the_plane_across_partial_tiles() {
        let shot = View {
            position: [0., 0., 5.],
            target: [0.; 3],
            ortho: false,
            zoom: 1.,
            roll: 0.,
        };
        let mut grid = FocusGrid {
            width: 5,
            height: 3,
            points: vec![[0.; 4]; 15],
        };
        grid.points[1] = [1., 0., 0., 1.];
        grid.points[2] = [2., 0., 0., 1.];
        grid.points[3] = [1., 0., 2., 1.];
        grid.points[14] = [0., 2., 0., 1.];
        assert_eq!(plane_points(&grid, shot, 5.).collect::<Vec<_>>(), [1, 14]);
        assert_eq!(plane_points(&grid, shot, 3.).collect::<Vec<_>>(), [3]);
        assert_eq!(plane_points(&grid, shot, 4.).count(), 0);
    }
}
