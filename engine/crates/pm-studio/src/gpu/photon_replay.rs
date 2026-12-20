//! Reuse only complete precomputed photon paths outside all moving objects.
//! A path has at most one deposit. At capture, record its original
//! seed index *instead* of its deposit if any segment traverses a guarded
//! region. A later pose can first change a path only inside such a region.
//! The renderer always restores the stationary grid before replay, so no old
//! contribution from a moving object can survive.
use super::{PHOTON_GRID_BYTES as GRID_BYTES, Params, Renderer, RtPlacement};
#[cfg(test)]
use super::CELL_BYTES;

pub type Bounds = [[f32; 3]; 2];
const GROUPS: usize = 256;
// 2n - 1 stackless nodes, 8 words each. Keep the counter 16-byte aligned.
// These offsets must match the photon entry point in trace.wgsl.
// Moving lights: one bit per light, then the compact list of their indices.
const LIGHTS: u64 = GRID_BYTES + (2 * GROUPS * 32) as u64;
const MAX_LIGHTS: usize = 1024;
const COUNT: u64 = LIGHTS + ((MAX_LIGHTS / 32 + MAX_LIGHTS + 32) * 4) as u64;
const LIMIT: u32 = 1 << 20;
pub(super) const BYTES: u64 = COUNT + 4 + LIMIT as u64 * 4;
type Branch = [f32; 8];

#[derive(Clone, Copy, Debug, PartialEq)]
struct Stamp {
    bounds: [f32; 4],
    floor: [f32; 4],
    mask: u32,
    bounces: u32,
}

struct Snapshot {
    data: wgpu::Buffer,
    count: u32,
    stamp: Stamp,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum Action {
    #[default]
    Full,
    Capture,
    Replay,
}

// Placement-only uploads can change the referenced mesh or per-instance
// tint without changing its matrix or the pipeline's capabilities. Light
// through glass and reflected off metals depends on the actual tint.
#[derive(Clone, Copy, PartialEq)]
struct Binding {
    geometry: usize,
    triangle_offset: u32,
    tint: [f32; 3],
}

impl Binding {
    fn from_rows(placement: &RtPlacement, rows: &[[f32; 4]]) -> Self {
        let tint = if (rows[4][3] as u32) & 1 != 0 {
            [rows[6][3], rows[7][3], rows[8][3]]
        } else {
            [1.; 3]
        };
        Self {
            geometry: placement.geometry,
            triangle_offset: placement.triangle_offset,
            tint,
        }
    }
}

#[derive(Default)]
struct Window {
    bindings: Vec<Binding>,
    regions: Vec<Option<Bounds>>,
    velocity: Vec<[f32; 3]>,
    tree: Vec<Branch>,
    /// A light started moving, so the stationary grid has to exclude it.
    recapture: bool,
}
#[derive(Default)]
pub(super) struct Replay {
    window: Window,
    /// Lights left out of the stationary grid, in scene order. They stay
    /// out after they stop, so a pause never forces another capture.
    movers: Vec<bool>,
    /// Too many paths cross the moving objects to list them. Trying again
    /// would cost a second full trace on every frame of the same shot.
    crowded: bool,
    saved: Option<Snapshot>,
    pending: Action,
}

fn union(bounds: &mut Bounds, other: Bounds) {
    for j in 0..3 {
        bounds[0][j] = bounds[0][j].min(other[0][j]);
        bounds[1][j] = bounds[1][j].max(other[1][j]);
    }
}

// Preorder. The low corner's fourth word points past the entire subtree.
// Walkers can skip missed branches without a per-ray stack.
fn flatten(items: &mut [Bounds], out: &mut Vec<Branch>) {
    let mut bounds = items[0];
    for &item in &items[1..] {
        union(&mut bounds, item);
    }
    let [lo, hi] = bounds;
    let k = out.len();
    out.push([lo[0], lo[1], lo[2], 0., hi[0], hi[1], hi[2], 0.]);
    if items.len() == 1 {
        out[k][7] = 1.;
    } else {
        let axis = (0..3)
            .max_by(|&i, &j| (hi[i] - lo[i]).total_cmp(&(hi[j] - lo[j])))
            .unwrap();
        let mid = items.len() / 2;
        items.select_nth_unstable_by(mid, |a, b| {
            (a[0][axis] + a[1][axis]).total_cmp(&(b[0][axis] + b[1][axis]))
        });
        let (left, right) = items.split_at_mut(mid);
        flatten(left, out);
        flatten(right, out);
    }
    out[k][3] = out.len() as f32;
}

impl Window {
    // Reserve each moving layer's predicted displacement on the first
    // capture. A wrong prediction can only force an earlier recapture:
    // plan() still checks every subsequently uploaded world-space box.
    fn forecast(
        &mut self,
        current: &[[f32; 12]],
        placements: &[RtPlacement],
        boxes: &[Bounds],
        rows: &[[f32; 4]],
        bounds: [f32; 4],
        travel: &[Option<[f32; 3]>],
    ) -> Action {
        if rows.len() != placements.len() * 9 || !travel.iter().any(Option::is_some) {
            return Action::Full;
        }
        let moving: Vec<_> = travel.iter().map(Option::is_some).collect();
        self.velocity = rows
            .chunks_exact(9)
            .map(|instance| {
                let layer = (instance[4][3] as u32) >> 1;
                layer
                    .checked_sub(1)
                    .and_then(|id| travel.get(id as usize).copied().flatten())
                    .unwrap_or_default()
                    .map(|distance| distance / Self::LOOKAHEAD)
            })
            .collect();
        self.plan(current, placements, boxes, rows, bounds, &moving)
    }

    const LOOKAHEAD: f32 = 75.;

    // Translation is only a hint about how much space to reserve. Every
    // actual world AABB, including rotations and scale changes, is checked.
    fn plan(
        &mut self,
        previous: &[[f32; 12]],
        next: &[RtPlacement],
        boxes: &[Bounds],
        rows: &[[f32; 4]],
        bounds: [f32; 4],
        moving: &[bool],
    ) -> Action {
        let recapture = std::mem::take(&mut self.recapture);
        let n = next.len();
        if n == 0
            || n != previous.len()
            || n != boxes.len()
            || rows.len() < n * 9
            || !bounds.iter().all(|v| v.is_finite())
            || bounds[3] <= 0.
        {
            return Action::Full;
        }
        if self.velocity.len() != n {
            *self = Self::default();
            self.velocity.resize(n, [0.; 3]);
        }
        let mut valid = !recapture && self.regions.len() == n;
        let mut changing = Vec::new();
        for (i, (old, new)) in previous.iter().zip(next).enumerate() {
            let b = boxes[i];
            if !(0..3).all(|j| b[0][j].is_finite() && b[1][j].is_finite() && b[0][j] <= b[1][j]) {
                return Action::Full;
            }
            let region = self.regions.get(i).copied().flatten();
            let changed = *old != new.transform
                || (region.is_none()
                    && self.bindings.get(i).is_some_and(|captured| {
                        *captured != Binding::from_rows(new, &rows[i * 9..])
                    }));
            // The packed layer is one-based above the visibility bit. A hint
            // reserves a tight box for sub-ULP motion at capture. It must never
            // relax bounds checks or hide a newly moving, unguarded object.
            let layer = (rows[9 * i + 4][3] as u32) >> 1;
            let hinted = layer
                .checked_sub(1)
                .is_some_and(|id| moving.get(id as usize) == Some(&true));
            if changed || hinted || region.is_some() {
                changing.push(i);
                for j in 0..3 {
                    let delta = new.transform[4 * j + 3] - old[4 * j + 3];
                    let speed = &mut self.velocity[i][j];
                    if delta.abs() > speed.abs() || delta * *speed < 0. {
                        *speed = delta;
                    }
                }
            }
            valid &= match region {
                Some(r) => (0..3).all(|j| r[0][j] <= b[0][j] && r[1][j] >= b[1][j]),
                None => !changed,
            };
        }
        if valid {
            return Action::Replay;
        }
        if (changing.is_empty() && !recapture) || changing.len() > 4096 {
            return Action::Full;
        }
        let mut groups = std::collections::BTreeMap::<u32, Bounds>::new();
        self.regions.clear();
        self.regions.resize(n, None);
        let pad = 1e-5 * bounds.into_iter().map(f32::abs).fold(1., f32::max);
        for &i in &changing {
            let mut region = boxes[i];
            for j in 0..3 {
                let speed = self.velocity[i][j];
                let margin = 0.25 * (region[1][j] - region[0][j]) + pad;
                region[0][j] += (-2. * speed).min(Self::LOOKAHEAD * speed) - margin;
                region[1][j] += (-2. * speed).max(Self::LOOKAHEAD * speed) + margin;
            }
            if !region.iter().flatten().all(|v| v.is_finite()) {
                return Action::Full;
            }
            let id = rows[9 * i + 4][3].to_bits();
            union(groups.entry(id).or_insert(region), region);
            if groups.len() > GROUPS {
                return Action::Full;
            }
        }
        // Capture tests rays against each group's union. A moving part can
        // therefore cross its own box while staying inside the captured union.
        // Only parts actually included in this capture may use that guarantee.
        for i in changing {
            self.regions[i] = Some(groups[&rows[9 * i + 4][3].to_bits()]);
        }
        // Keep the outer numerical safety pad outside the CPU containment test.
        for region in groups.values_mut() {
            for j in 0..3 {
                region[0][j] -= pad;
                region[1][j] += pad;
            }
            if !region.iter().flatten().all(|v| v.is_finite()) {
                return Action::Full;
            }
        }
        self.bindings.clear();
        self.bindings.extend(
            next.iter()
                .zip(rows.chunks_exact(9))
                .map(|(p, rows)| Binding::from_rows(p, rows)),
        );
        self.tree.clear();
        if !groups.is_empty() {
            flatten(
                &mut groups.into_values().collect::<Vec<_>>(),
                &mut self.tree,
            );
        }
        Action::Capture
    }
}

impl Replay {
    /// Forget the stored paths after tracing the complete map instead.
    pub(super) fn fall_back(&mut self) {
        *self = Self {
            crowded: self.crowded,
            ..Self::default()
        };
    }
}

impl Renderer {
    /// Only predict on a cold start. Never displace a valid snapshot or a
    /// pending decision based on the actual positions.
    pub fn needs_photon_forecast(&self) -> bool {
        self.precompute_caustics
            && self.reuse_photon_paths
            && self.uses_photons(false)
            && self.photons_emitted == 0.
            && self.photon_replay.as_ref().is_some_and(|r| {
                r.pending == Action::Full && r.saved.is_none() && r.window.regions.is_empty()
            })
    }

    /// Hints only affect the volume tested when sorting stationary paths.
    /// They never replace transforms or change what is traced this frame.
    pub fn forecast_photon_paths(
        &mut self,
        prepared: &crate::scene::Prepared,
        boxes: &[Bounds],
        travel: &[Option<[f32; 3]>],
    ) {
        if !self.needs_photon_forecast() {
            return;
        }
        let Some(instances) = &prepared.instancing else {
            return;
        };
        let start = prepared.lights.len() * 4;
        let end = start + instances.placements.len() * 9;
        let Some(rows) = prepared.sdata.get(start..end) else {
            return;
        };
        let Some(state) = &mut self.photon_replay else {
            return;
        };
        let mut window = Window::default();
        if window.forecast(
            &self.current_instance_worlds,
            &instances.placements,
            boxes,
            rows,
            self.bounds,
            travel,
        ) == Action::Capture
        {
            state.window = window;
            state.pending = Action::Capture;
        }
    }

    pub(super) fn discard_replay(&mut self) {
        if let Some(replay) = &mut self.photon_replay {
            **replay = Replay::default();
        }
    }
    pub(super) fn observe_placements(
        &mut self,
        next: &[RtPlacement],
        boxes: &[Bounds],
        rows: &[[f32; 4]],
        moving: &[bool],
        moving_lights: &[bool],
    ) {
        if !self.reuse_photon_paths {
            return self.discard_replay();
        }
        let Some(replay) = &mut self.photon_replay else {
            return;
        };
        if replay.crowded {
            return;
        }
        // There might have been multiple placement edits with no intervening
        // draw. Never replay a list captured before an unrendered capture.
        if replay.pending != Action::Full {
            **replay = Replay::default();
        }
        if moving_lights.contains(&true) {
            if moving_lights.len() > MAX_LIGHTS {
                **replay = Replay::default();
                return;
            }
            if replay.movers.len() != moving_lights.len() {
                replay.movers = vec![false; moving_lights.len()];
            }
            for (known, &now) in replay.movers.iter_mut().zip(moving_lights) {
                replay.window.recapture |= now && !*known;
                *known |= now;
            }
        }
        let action = replay.window.plan(
            &self.current_instance_worlds,
            next,
            boxes,
            rows,
            self.bounds,
            moving,
        );
        if action == Action::Full {
            **replay = Replay::default();
        }
        replay.pending = action;
    }

    // Called only for specialized, precomputed temporal photons. In this
    // mode the frame seed and total launch count are constant. The lens is
    // unused by light paths, so its lanes can describe the replay dispatch.
    pub(super) fn try_replay(&mut self, mut p: Params, mask: u32) -> bool {
        let Some(state) = self.photon_replay.as_mut() else {
            return false;
        };
        let action = std::mem::take(&mut state.pending);
        if action == Action::Full {
            return false;
        }
        let stamp = Stamp {
            bounds: p.bounds,
            floor: p.ground,
            mask,
            bounces: p.counts[1],
        };
        if p.caustic[1] != 0.
            || p.caustic[2] != 2.
            || p.dims[2] != 1
            || (action == Action::Replay && !state.saved.as_ref().is_some_and(|s| s.stamp == stamp))
        {
            self.discard_replay();
            return false;
        }
        if action == Action::Capture {
            self.queue.write_buffer(
                &self.grid,
                GRID_BYTES,
                bytemuck::cast_slice(&state.window.tree),
            );
        }
        let movers: Vec<u32> = (0u32..)
            .zip(&state.movers)
            .filter_map(|(i, &m)| m.then_some(i))
            .collect();
        if action == Action::Capture && !movers.is_empty() {
            let mut table = vec![0u32; MAX_LIGHTS / 32];
            for &i in &movers {
                table[i as usize / 32] |= 1 << (i % 32);
            }
            table.extend(&movers);
            self.queue
                .write_buffer(&self.grid, LIGHTS, bytemuck::cast_slice(&table));
        }
        let nodes = state.window.tree.len();
        let mut saved = state.saved.take();
        let group = self.trace_group().clone();
        let rt = self.rt.as_ref().unwrap();
        let send = |enc: &mut wgpu::CommandEncoder, count: u32, params: Params| {
            if count == 0 {
                return;
            }
            self.queue
                .write_buffer(&self.params, 0, bytemuck::bytes_of(&params));
            let mut pass = enc.begin_compute_pass(&super::named_pass("studio photon replay"));
            pass.set_pipeline(&rt.photons[&Some(mask)]);
            pass.set_bind_group(0, &group, &[]);
            pass.set_bind_group(1, rt.group.as_ref(), &[]);
            pass.dispatch_workgroups(count.div_ceil(64).min(4096), count.div_ceil(64 * 4096), 1);
        };
        if action == Action::Capture {
            // Keep one copy of the stationary cells. The first word is a
            // bounded queue length read once per capture, never per replay.
            let data = saved.take().map(|s| s.data).unwrap_or_else(|| {
                self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("stationary photon grid"),
                    size: GRID_BYTES + 4,
                    usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC,
                    mapped_at_creation: false,
                })
            });
            let mut enc = self.device.create_command_encoder(&Default::default());
            enc.clear_buffer(&self.grid, 0, Some(GRID_BYTES));
            enc.clear_buffer(&self.grid, COUNT, Some(4));
            p.iris = [nodes as f32, 1., 0., movers.len() as f32];
            send(&mut enc, p.caustic[3] as u32, p);
            enc.copy_buffer_to_buffer(&self.grid, 0, &data, 4, GRID_BYTES);
            enc.copy_buffer_to_buffer(&self.grid, COUNT, &data, 0, 4);
            self.queue.submit([enc.finish()]);
            let count = self.read_f32(&data, 4)[0].to_bits();
            if count > LIMIT {
                // Do not display a partial result. The normal path clears
                // the grid and traces every original launch in this frame.
                self.discard_replay();
                self.photon_replay.as_mut().unwrap().crowded = true;
                return false;
            }
            saved = Some(Snapshot { data, count, stamp });
        }
        let snapshot = saved.unwrap();
        let mut enc = self.device.create_command_encoder(&Default::default());
        if action == Action::Replay {
            enc.copy_buffer_to_buffer(&snapshot.data, 4, &self.grid, 0, GRID_BYTES);
        }
        p.iris = [0., 2., snapshot.count as f32, 0.];
        send(&mut enc, snapshot.count, p);
        self.queue.submit([enc.finish()]);
        self.coarse_photons = false;
        let mut fresh = 0;
        if !movers.is_empty() {
            // Uniforms are written before the next submission, so this
            // dispatch needs its own. Every launch from a moving light is
            // traced against the current pose and needs no guard.
            let lights = p.counts[0];
            let share = p.caustic[3] as u32 / lights;
            // A few lamps in a large rig hold little of the caustic energy.
            // Preview them with a shorter prefix of the same sequence.
            let thin = if self.photon_budget != super::PhotonBudget::Complete && movers.len() * 2 <= lights as usize { 4 } else { 1 };
            self.coarse_photons = thin > 1;
            let launches = (share / thin).max(1);
            fresh = launches * movers.len() as u32;
            p.iris = [share as f32 / launches as f32, 3., fresh as f32, movers.len() as f32];
            let mut enc = self.device.create_command_encoder(&Default::default());
            send(&mut enc, fresh, p);
            self.queue.submit([enc.finish()]);
        }
        if std::env::var_os("STUDIO_TIMINGS").is_some() {
            eprintln!(
                "STUDIO_PHOTON_REPLAY action={action:?} nodes={nodes} count={} moving_lights={} launches={fresh}",
                snapshot.count,
                movers.len()
            );
        }
        self.photon_replay.as_mut().unwrap().saved = Some(snapshot);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn unit(x: f32) -> Bounds {
        [[x, 0., 0.], [x + 1., 1., 1.]]
    }
    fn placement(x: f32) -> RtPlacement {
        RtPlacement {
            geometry: 0,
            triangle_offset: 0,
            transform: [1., 0., 0., x, 0., 1., 0., 0., 0., 0., 1., 0.],
        }
    }
    const SCENE: [f32; 4] = [0., 0., 0., 100.];

    #[test]
    fn empty_or_unusable_bounds_fall_back() {
        let mut w = Window::default();
        let prev = [placement(1.).transform];
        let pose = [placement(2.)];
        let rows = [[0.; 4]; 9];
        for boxes in [vec![], vec![unit(f32::NAN)], vec![[[1.; 3], [0.; 3]]]] {
            assert_eq!(
                w.plan(&prev, &pose, &boxes, &rows, SCENE, &[]),
                Action::Full
            );
        }
        assert_eq!(
            w.plan(&prev, &pose, &[unit(2.)], &[], SCENE, &[]),
            Action::Full
        );
        assert_eq!(
            w.plan(&prev, &pose, &[unit(2.)], &rows, [0.; 4], &[]),
            Action::Full
        );
    }

    #[test]
    fn forecast_uses_real_bounds_and_rejects_unpredicted_motion() {
        let mut rows = [[0.; 4]; 18];
        rows[4][3] = 2.;
        rows[13][3] = 4.;
        let pose = [placement(0.), placement(0.)];
        let start = [pose[0].transform, pose[1].transform];
        let mut w = Window::default();
        let travel = [Some([-4., 0., 0.]), None];
        assert_eq!(
            w.forecast(&start, &pose, &[unit(0.); 2], &rows, SCENE, &travel),
            Action::Capture
        );
        let mut follow = |x, y| {
            w.plan(
                &start,
                &[placement(x), placement(y)],
                &[unit(x), unit(y)],
                &rows,
                SCENE,
                &[],
            )
        };
        assert_eq!(follow(-3., 0.), Action::Replay);
        assert_eq!(follow(-4., 0.), Action::Replay);
        assert_eq!(follow(-4., 0.001), Action::Capture);
        assert_eq!(follow(50., 0.), Action::Capture);
    }

    #[test]
    fn moving_receiver_must_stay_inside_the_guarded_volume() {
        let mut w = Window::default();
        let rows = [[0.; 4]; 18];
        let mut step = |x: f32, y: f32, boxes: [Bounds; 2]| {
            w.plan(
                &[placement(x - 1.).transform, placement(0.).transform],
                &[placement(x), placement(y)],
                &boxes,
                &rows,
                SCENE,
                &[],
            )
        };
        assert_eq!(step(1., 0., [unit(1.), unit(0.)]), Action::Capture);
        assert_eq!(step(2., 0., [unit(2.), unit(0.)]), Action::Replay);
        // A stationary part starts moving, even though it shares a layer.
        assert_eq!(step(3., 1., [unit(3.), unit(1.)]), Action::Capture);
        // Out-of-window seek.
        assert_eq!(step(120., 1., [unit(120.), unit(1.)]), Action::Capture);
        // A changed scale extends outside the world-space guard.
        let mut large = unit(121.);
        large[1][1] = 2.;
        assert_eq!(step(121., 1., [large, unit(1.)]), Action::Capture);
    }

    #[test]
    fn stationary_instance_edits_invalidate_unprotected_light_paths() {
        // One moving part triggers the initial capture. A second part is
        // outside that region. Its transform and scene capability bits stay
        // unchanged when its glass tint or mesh binding changes.
        for edit in 0..3 {
            let mut w = Window::default();
            let mut rows = [[0.; 4]; 18];
            rows[4][3] = 2.;
            rows[13][3] = 5.;
            rows[15][3] = 0.25;
            let mut pose = [placement(1.), placement(-20.)];
            let boxes = [unit(1.), unit(-20.)];
            let before = [placement(0.).transform, pose[1].transform];
            assert_eq!(
                w.plan(&before, &pose, &boxes, &rows, SCENE, &[]),
                Action::Capture
            );
            let current = [pose[0].transform, pose[1].transform];
            assert_eq!(
                w.plan(&current, &pose, &boxes, &rows, SCENE, &[]),
                Action::Replay
            );
            match edit {
                0 => rows[15][3] = 0.75,
                1 => pose[1].geometry = 1,
                _ => pose[1].triangle_offset = 42,
            }
            assert_eq!(
                w.plan(&current, &pose, &boxes, &rows, SCENE, &[]),
                Action::Capture
            );
            // Once guarded, a further tint edit can use the same path list.
            rows[15][3] = 0.5;
            assert_eq!(
                w.plan(&current, &pose, &boxes, &rows, SCENE, &[]),
                Action::Replay
            );
        }
    }

    #[test]
    fn only_captured_parts_share_the_guarded_union() {
        for same_layer in [false, true] {
            let mut w = Window::default();
            let mut rows = [[0.; 4]; 18];
            rows[4][3] = 2.;
            rows[13][3] = if same_layer { 2. } else { 4. };
            let mut step = |old: f32, x: f32| {
                w.plan(
                    &[placement(old).transform, placement(4.).transform],
                    &[placement(x), placement(4.)],
                    &[unit(x), unit(4.)],
                    &rows,
                    SCENE,
                    &[true, true],
                )
            };
            assert_eq!(step(0., 0.), Action::Capture);
            let expected = if same_layer {
                Action::Replay
            } else {
                Action::Capture
            };
            assert_eq!(step(0., 2.), expected);
            if same_layer {
                assert_eq!(step(2., 4.3), Action::Capture);
            }
        }
    }

    #[test]
    fn subpixel_motion_hints_only_expand_new_captures() {
        let mut rows = [[0.; 4]; 18];
        rows[4][3] = 2.;
        rows[13][3] = 4.;
        let next = f32::from_bits(1f32.to_bits() + 1);
        for hinted in [false, true] {
            let mut w = Window::default();
            let mut previous = [placement(0.).transform, placement(1.).transform];
            for (x, y, expected) in [
                (1., 1., Action::Capture),
                (
                    2.,
                    next,
                    if hinted {
                        Action::Replay
                    } else {
                        Action::Capture
                    },
                ),
                (3., 10., Action::Capture),
            ] {
                let pose = [placement(x), placement(y)];
                let hints = [false, hinted || x > 1.];
                assert_eq!(
                    w.plan(&previous, &pose, &[unit(x), unit(y)], &rows, SCENE, &hints),
                    expected
                );
                previous = pose.map(|p| p.transform);
            }
        }
    }

    #[test]
    fn stopped_parts_stay_guarded_when_other_parts_start() {
        let mut w = Window::default();
        let mut rows = [[0.; 4]; 18];
        rows[13][3] = 2.;
        let mut prev = [placement(0.).transform; 2];
        for (x, y, want) in [
            (1., 0., Action::Capture),
            (1., 1., Action::Capture),
            (2., 2., Action::Replay),
        ] {
            let pose = [placement(x), placement(y)];
            assert_eq!(
                w.plan(&prev, &pose, &[unit(x), unit(y)], &rows, SCENE, &[]),
                want
            );
            prev = pose.map(|p| p.transform);
        }
        assert_eq!(w.tree.len(), 3);
        assert_eq!(w.tree[0][3], 3.);
        assert_eq!(w.tree[1][3], 2.);
        assert_eq!(w.tree[2][3], 3.);
    }

    #[test]
    fn more_groups_than_the_tree_can_hold_is_a_full_dispatch() {
        let n = GROUPS + 1;
        let mut rows = vec![[0.; 4]; 9 * n];
        for i in 0..n {
            rows[9 * i + 4][3] = i as f32;
        }
        let mut w = Window::default();
        let next = (0..n).map(|_| placement(1.)).collect::<Vec<_>>();
        assert_eq!(
            w.plan(
                &vec![placement(0.).transform; n],
                &next,
                &vec![unit(1.); n],
                &rows,
                SCENE,
                &[],
            ),
            Action::Full
        );
    }

    #[test]
    fn distant_light_cannot_miss_a_thin_guard_due_to_slab_rounding() {
        let Ok(mut r) = Renderer::new(4, 4) else {
            return;
        };
        r.photon_replay = Some(Box::default());
        r.ensure_photon_grid();
        // At this distance f32(ro + t * rd) loses more than the guard's
        // entire width. Build a leaf around a point on the exact input ray.
        let mut p = r.base;
        p.iris[0] = 1.;
        p.cam_pos = [423.83636, 140.95409, -782.27466, 0.];
        p.cam_right = [-0.47050574, -0.1564748, 0.8684123, 0.];
        let mut node = [0f32; 8];
        for i in 0..3 {
            let point = f64::from(p.cam_pos[i]) + 900.8101934486846 * f64::from(p.cam_right[i]);
            node[i] = (point - 1.5e-5) as f32;
            node[4 + i] = (point + 1.5e-5) as f32;
        }
        node[3] = 1.;
        node[7] = 1.;
        r.queue
            .write_buffer(&r.grid, GRID_BYTES, bytemuck::bytes_of(&node));
        r.queue.write_buffer(&r.params, 0, bytemuck::bytes_of(&p));
        let source = r#"
@compute @workgroup_size(1)
fn test_guard() {
  let ro = P.cam_pos.xyz;
  let rd = P.cam_right.xyz;
  accum[0] = vec4f(select(0., 1., swept_hit(ro, rd, BIG)),
                    select(0., 1., swept_hit(ro, rd, 900.)),
                    select(0., 1., swept_hit(ro + vec3f(0., 1., 0.), rd, BIG)), 1.);
}
"#;
        let module = r.device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("photon replay slab test"),
            source: wgpu::ShaderSource::Wgsl(
                format!("{}\n{source}", super::super::TRACE_WGSL).into(),
            ),
        });
        let pipeline = r
            .device
            .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("photon replay slab test"),
                layout: None,
                module: &module,
                entry_point: Some("test_guard"),
                compilation_options: Default::default(),
                cache: None,
            });
        let group = r.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[(0, &r.params), (7, &r.accum), (12, &r.grid)].map(|(binding, buf)| {
                wgpu::BindGroupEntry {
                    binding,
                    resource: buf.as_entire_binding(),
                }
            }),
        });
        let mut encoder = r.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(1, 1, 1);
        }
        r.queue.submit([encoder.finish()]);
        assert_eq!(&r.read_f32(&r.accum, 16), &[1., 0., 0., 1.]);
    }

    #[test]
    fn occluder_crosses_the_light_and_reveals_the_original_caustic() {
        use crate::math::{Vec3, v3};
        use crate::mesh::sphere;
        use crate::scatter::Instance;
        use crate::scene::{GpuLight, Material, Object};
        let Ok(mut r) = Renderer::new(24, 16) else {
            return;
        };
        if !r.hardware_rt {
            return;
        }
        r.photon_replay = Some(Box::default());
        r.set_precomputed_caustics(true);
        let mut scene = crate::scene::preset("caustics", "blue", 0.).unwrap();
        scene.shadow_catcher = true;
        scene.lights.clear();
        scene.extra_lights = vec![GpuLight::sphere(v3(0., 60., 0.), 0.4, Vec3::splat(300.))];
        scene.objects = vec![
            Object {
                mesh: sphere(v3(0., 7., 0.), 6., 20, 40),
                material: 0,
            },
            Object {
                mesh: sphere(v3(0., 30., 0.), 3., 12, 24),
                material: 1,
            },
        ];
        scene.materials = vec![
            Material::glass(Vec3::splat(1.), 0.),
            Material::dielectric(Vec3::splat(0.3), 1.),
        ];
        scene.instances = vec![
            Instance::default(),
            Instance {
                object: 1,
                layer: Some(1),
                ..Default::default()
            },
        ];
        const TARGET: [f32; 4] = [0., 15., 0., 55.];
        // Compare by cell rather than slot, since concurrent launches can
        // claim slots in different orders. Test RGB separately so equal and
        // opposite errors (for example through tinted glass) cannot cancel.
        #[derive(Default)]
        struct Cell {
            count: u64,
            rgb: [f64; 3],
        }
        type Flux = std::collections::BTreeMap<u32, Cell>;
        let energy = |r: &Renderer, grid: &wgpu::Buffer| {
            let data = r.read_f32(grid, CELL_BYTES);
            let mut result = Flux::default();
            for c in data.chunks_exact(8).filter(|c| c[4].to_bits() > 0) {
                let cell = result.entry(c[3].to_bits()).or_default();
                cell.count += u64::from(c[4].to_bits());
                for (sum, value) in cell.rgb.iter_mut().zip(c) {
                    *sum += f64::from(*value);
                }
            }
            assert!(!result.is_empty());
            result
        };
        let light = |f: &Flux| f.values().flat_map(|c| c.rgb).sum::<f64>();
        let check = |reference: &Flux, actual: &Flux| {
            assert_eq!(reference.len(), actual.len());
            let mut error = 0.;
            for (&key, expected) in reference {
                let observed = &actual[&key];
                assert_eq!(expected.count, observed.count, "cell {key:#x}");
                for (a, b) in expected.rgb.iter().zip(observed.rgb) {
                    error += (a - b).abs();
                }
            }
            let relative = error / light(reference);
            assert!(relative < 0.001, "relative RGB flux error {relative}");
        };
        #[derive(Clone, Copy)]
        enum Strategy {
            Full,
            OnMotion,
            Forecast,
        }
        let evaluate = |r: &mut Renderer,
                        scene: &mut crate::scene::Scene,
                        strategy: Strategy,
                        tints: Option<[[f32; 3]; 3]>| {
            let replay = !matches!(strategy, Strategy::Full);
            scene.instances[1].position.x = 0.;
            r.set_scene(scene, &scene.prepare());
            let mut pending = Vec::new();
            for x in [0.15, 8., 0.15] {
                scene.instances[1].position.x = x;
                let mut prepared = scene.prepare();
                if let Some(colors) = tints {
                    let glass = prepared
                        .instancing
                        .as_ref()
                        .unwrap()
                        .placements
                        .iter()
                        .position(|p| p.geometry == 0)
                        .unwrap();
                    let base = prepared.lights.len() * 4 + 9 * glass;
                    prepared.sdata[base + 4][3] = ((prepared.sdata[base + 4][3] as u32) | 1) as f32;
                    for (k, channel) in colors[pending.len()].iter().enumerate() {
                        prepared.sdata[base + 6 + k][3] = *channel;
                    }
                }
                let boxes = prepared
                    .instancing
                    .as_ref()
                    .unwrap()
                    .placements
                    .iter()
                    .map(|p| {
                        if p.geometry == 0 {
                            [[-6., 1., -6.], [6., 13., 6.]]
                        } else {
                            [[x - 3., 27., -3.], [x + 3., 33., 3.]]
                        }
                    })
                    .collect::<Vec<_>>();
                if replay {
                    if pending.is_empty() && matches!(strategy, Strategy::Forecast) {
                        r.set_scene(scene, &prepared);
                        r.set_scene_bounds(TARGET);
                        assert!(r.needs_photon_forecast());
                        r.forecast_photon_paths(&prepared, &boxes, &[None, Some([8., 0., 0.])]);
                        assert!(!r.needs_photon_forecast());
                    } else {
                        r.update_bounded_placements(scene, &prepared, &boxes);
                    }
                    let expected = if pending.is_empty() || (tints.is_some() && pending.len() == 1)
                    {
                        Action::Capture
                    } else {
                        Action::Replay
                    };
                    assert_eq!(r.photon_replay.as_ref().unwrap().pending, expected);
                } else {
                    r.update_instance_placements(scene, &prepared);
                }
                r.set_scene_bounds(TARGET);
                r.trace_instant_neural(1, 6, 64, !replay);
                // Snapshot on the same queue. Submit the next placement before
                // mapping any frame, so a readback cannot hide a missing barrier.
                let snapshot = r.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("queued photon test"),
                    size: GRID_BYTES,
                    usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC,
                    mapped_at_creation: false,
                });
                let mut encoder = r.device.create_command_encoder(&Default::default());
                encoder.copy_buffer_to_buffer(&r.grid, 0, &snapshot, 0, GRID_BYTES);
                r.queue.submit([encoder.finish()]);
                pending.push(snapshot);
                if replay {
                    let snap = r
                        .photon_replay
                        .as_ref()
                        .unwrap()
                        .saved
                        .as_ref()
                        .expect("must reuse");
                    assert!(snap.count > 0 && snap.count <= LIMIT);
                }
            }
            pending
                .iter()
                .map(|grid| energy(r, grid))
                .collect::<Vec<_>>()
        };
        let expected = evaluate(&mut r, &mut scene, Strategy::Full, None);
        let actual = evaluate(&mut r, &mut scene, Strategy::OnMotion, None);
        assert!(light(&expected[1]) > 1.5 * light(&expected[0]));
        for (a, b) in expected.iter().zip(&actual) {
            check(a, b);
        }

        // Force every launch into the list. A truncated list must be
        // abandoned, with a full replacement in the very same frame.
        scene.instances[1].position.x = 8.;
        let next = scene.prepare();
        r.update_bounded_placements(&scene, &next, &[[[-100.; 3], [100.; 3]]; 2]);
        assert_eq!(r.photon_replay.as_ref().unwrap().pending, Action::Capture);
        r.set_scene_bounds(TARGET);
        r.trace_instant_neural(1, 6, 64, false);
        check(&expected[1], &energy(&r, &r.grid));
        assert!(r.photon_replay.as_ref().unwrap().saved.is_none());

        // The moving object now casts caustics itself.
        scene.materials[1] = Material::glass(v3(0.5, 0.7, 1.), 0.);
        let glass = evaluate(&mut r, &mut scene, Strategy::Full, None);
        let predicted = evaluate(&mut r, &mut scene, Strategy::Forecast, None);
        for (a, b) in glass.iter().zip(&predicted) {
            check(a, b);
        }
        let cached = evaluate(&mut r, &mut scene, Strategy::OnMotion, None);
        for (a, b) in glass.iter().zip(&cached) {
            check(a, b);
        }
        // Change the tint of the *stationary* lens, leaving instance
        // coloration enabled throughout. The first change needs a new
        // capture, the next must retrace its already-guarded light paths.
        let tints = Some([[1., 1., 1.], [0.2, 1., 1.], [1., 0.25, 1.]]);
        let tinted = evaluate(&mut r, &mut scene, Strategy::Full, tints);
        let replayed = evaluate(&mut r, &mut scene, Strategy::Forecast, tints);
        assert!(light(&tinted[1]) < 0.95 * light(&glass[1]));
        for (a, b) in tinted.iter().zip(&replayed) {
            check(a, b);
        }
        r.set_precomputed_caustics(false);
        assert!(r.photon_replay.as_ref().unwrap().saved.is_none());
    }

    /// An adaptive still clears the whole grid, which holds the stored paths
    /// as well. The next moving frame must not replay what is left of them.
    #[cfg(all(feature = "oidn", target_os = "macos"))]
    #[test]
    fn an_adaptive_still_between_moving_frames_drops_the_stored_paths() {
        use crate::math::{Vec3, v3};
        use crate::mesh::sphere;
        use crate::scatter::Instance;
        use crate::scene::{GpuLight, Material, Object};
        let Ok(mut r) = Renderer::new(24, 16) else {
            return;
        };
        if !r.hardware_rt {
            return;
        }
        r.photon_replay = Some(Box::default());
        r.set_precomputed_caustics(true);
        let mut scene = crate::scene::preset("caustics", "blue", 0.).unwrap();
        scene.shadow_catcher = true;
        scene.lights.clear();
        scene.extra_lights = vec![GpuLight::sphere(v3(0., 60., 0.), 0.4, Vec3::splat(300.))];
        scene.objects = vec![
            Object { mesh: sphere(v3(0., 7., 0.), 6., 20, 40), material: 0 },
            Object { mesh: sphere(v3(0., 30., 0.), 3., 12, 24), material: 1 },
        ];
        scene.materials = vec![
            Material::glass(Vec3::splat(1.), 0.),
            Material::dielectric(Vec3::splat(0.3), 1.),
        ];
        scene.instances = vec![
            Instance::default(),
            Instance { object: 1, layer: Some(1), ..Default::default() },
        ];
        let mut flux = |replay: bool| {
            r.discard_replay();
            scene.instances[1].position.x = 0.;
            r.set_scene(&scene, &scene.prepare());
            for x in [0.15, 8.] {
                scene.instances[1].position.x = x;
                let prepared = scene.prepare();
                let boxes = prepared
                    .instancing
                    .as_ref()
                    .unwrap()
                    .placements
                    .iter()
                    .map(|p| match p.geometry {
                        0 => [[-6., 1., -6.], [6., 13., 6.]],
                        _ => [[x - 3., 27., -3.], [x + 3., 33., 3.]],
                    })
                    .collect::<Vec<_>>();
                if replay {
                    r.update_bounded_placements(&scene, &prepared, &boxes);
                } else {
                    r.update_instance_placements(&scene, &prepared);
                }
                r.set_scene_bounds([0., 15., 0., 55.]);
                r.trace_instant_neural(1, 6, 64, true);
                if x < 1. {
                    assert_eq!(r.photon_replay.as_ref().unwrap().saved.is_some(), replay);
                    r.trace_adaptive_variable(crate::gpu::AdaptiveConfig {
                        min_samples: 4, max_samples: 4, relative_error: 0., absolute_error: 0.,
                        budget_ms: 0, fast_adaptive: false,
                    }, 8, 64, false, &|| false).unwrap();
                }
            }
            r.read_f32(&r.grid, CELL_BYTES)
                .chunks_exact(8)
                .filter(|c| c[4].to_bits() > 0)
                .flat_map(|c| c[..3].to_vec())
                .map(f64::from)
                .sum::<f64>()
        };
        let full = flux(false);
        let reused = flux(true);
        assert!(full > 0. && (full - reused).abs() < 1e-3 * full, "{full} {reused}");
    }

    /// Two lamps around a glass ball, one of them moving. The moving share
    /// must match a full trace, and a stop must not disturb the rest.
    #[test]
    fn a_moving_lamp_is_traced_again_beside_the_stored_one() {
        use crate::math::{Vec3, v3};
        use crate::mesh::sphere;
        use crate::scatter::Instance;
        use crate::scene::{GpuLight, Material, Object};
        let Ok(mut r) = Renderer::new(24, 16) else {
            return;
        };
        if !r.hardware_rt {
            return;
        }
        r.set_precomputed_caustics(true);
        let mut scene = crate::scene::preset("caustics", "blue", 0.).unwrap();
        scene.shadow_catcher = true;
        scene.lights.clear();
        scene.objects = vec![Object {
            mesh: sphere(v3(0., 7., 0.), 6., 20, 40),
            material: 0,
        }];
        scene.materials = vec![Material::glass(Vec3::splat(1.), 0.)];
        scene.instances = vec![Instance {
            layer: Some(1),
            ..Default::default()
        }];
        let lamps = |x: f32| {
            vec![
                GpuLight::sphere(v3(0., 60., 0.), 0.4, Vec3::splat(300.)),
                GpuLight::sphere(v3(x, 50., 10.), 0.4, v3(300., 120., 60.)),
            ]
        };
        const TARGET: [f32; 4] = [0., 10., 0., 70.];
        let boxes = [[[-6., 1., -6.], [6., 13., 6.]]];
        let mut run = |replay: bool, budget: super::super::PhotonBudget| {
            // The pipeline is compiled for replay once, so keep the state and
            // request a full map by not announcing the motion.
            r.photon_replay = Some(Box::default());
            scene.extra_lights = lamps(0.);
            r.set_scene(&scene, &scene.prepare());
            let generation = r.uploaded_world_generation.unwrap_or_default();
            let mut sums = Vec::new();
            for (x, moves) in [(4., true), (8., true), (8., false), (12., true)] {
                scene.extra_lights = lamps(x);
                let prepared = scene.prepare();
                let i = prepared.instancing.as_ref().unwrap();
                if replay {
                    r.expect_light_motion(&boxes, vec![false], vec![false, moves]);
                }
                r.set_instanced_scene_streamed(
                    &scene,
                    &prepared,
                    &i.geometries,
                    &i.placements,
                    i.top_nodes,
                    false,
                    prepared.tris.len(),
                    prepared.positions.len(),
                    None,
                    generation,
                    None,
                    None,
                    |_, _, _| unreachable!("geometry stays resident"),
                );
                r.set_scene_bounds(TARGET);
                r.photons_emitted = 0.;
                r.set_photon_budget(budget);
                r.trace_instant_neural(1, 6, 64, true);
                if replay {
                    let state = r.photon_replay.as_ref().unwrap();
                    assert_eq!(state.movers, [false, true]);
                    assert!(state.saved.is_some());
                }
                let data = r.read_f32(&r.grid, CELL_BYTES);
                let mut rgb = [0f64; 3];
                for c in data.chunks_exact(8).filter(|c| c[4].to_bits() > 0) {
                    for (sum, v) in rgb.iter_mut().zip(c) {
                        *sum += f64::from(*v);
                    }
                }
                let scale = 1. / f64::from(r.photons_emitted);
                sums.push(rgb.map(|v| v * scale));
            }
            sums
        };
        use super::super::PhotonBudget::{Complete, Preview};
        let full = run(false, Complete);
        let close = |other: &[[f64; 3]], limit: f64| {
            for (a, b) in full.iter().flatten().zip(other.iter().flatten()) {
                assert!((a - b).abs() < limit * a, "{full:?} {other:?}");
            }
        };
        assert!((full[0][0] - full[3][0]).abs() > 0.01 * full[0][0]);
        close(&run(true, Complete), 1e-3);
        // A shorter prefix keeps the energy and changes only its grain.
        close(&run(false, Preview), 0.01);
        close(&run(true, Preview), 0.01);
    }
}
