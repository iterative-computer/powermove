//! Light on the studio floor, solved once per frame before any pixel is drawn.
//!
//! Every ray that lands on the floor asks how much light arrives there, and
//! answers with a noisy guess of its own. Neighbours ask nearly the same thing.
//! So store the answers in a map instead: a few rays per point, cleaned
//! as a picture of the floor, where nothing but light and shadow has an edge.
//! Then a look at the floor, straight on or in a reflection, is one lookup.
use super::oidn_zero_copy as oidn;
use crate::denoise::{SharedBuffer, create_shared_buffer};
use super::*;
use crate::denoise;
use crate::math::{Vec3, v3};

/// Rays through each point of the map. With fewer, cleaning takes the small
/// dark patch where something stands on the floor for noise.
const RAYS: u32 = 16;
/// How far the maps reach from the middle of the scene, in radii of it. The
/// near ones hold the shadows and lamp images, the far ones what fades out.
const NEAR: f32 = 1.8;
const FAR: f32 = 4.;
/// Points of the shade nearby stand about this many pixels apart at the
/// scene's middle, unless a side would hold more than `MOST` of them.
const SPACING: f32 = 3.;
const MOST: f32 = 1440.;
/// Small pictures get this many all the same: cleaning needs some to go by.
const LEAST: f32 = 450.;
/// The closest floor in view gets them no further apart than this. See
/// `stored_floor` in trace.wgsl, which goes back to tracing where they still are.
const COARSEST: f32 = 10.;
/// Points of the shade stand apart by whole powers of this. A little before the
/// next one is due, both maps are solved and one fades into the other, or a slow
/// move of the camera would redraw what grain is left all at once.
const STEP: f32 = 1.5;
const FADE: f32 = 0.1;
/// The light that only reflections see, and what is far out, is as fine as the
/// scene needs it: about this many points of the light across the near floor.
/// It stays so while things move, until there are far more or fewer of them.
const LIGHT: f32 = 800.;
const LIGHT_KEPT: [f32; 2] = [560., 1280.];
/// Points of the far maps stand this many times further apart.
const COARSER: f32 = 22.;
/// Aimed at what focuses light, this share of the photons draws it finer than
/// all of them do when launched at the whole scene.
pub(super) const PHOTON_SHARE: u32 = 4;
/// Points along a side that room to grow does not go past.
const LARGEST: u32 = 2048;
/// Tiles of 8 x 8 points in one row of the dispatch. Must match solve_floor.
const TILES: u32 = 1024;
/// Shade nearby, one map each for even and odd steps of its fineness, so that a
/// map stays what it is when the other one takes over. Then the shade far away,
/// and the colour of light nearby and far away, which only reflections see.
const MAPS: usize = 5;
/// Rows after the maps that describe them. See `floor_map` in trace.wgsl.
const HEAD: usize = 4 + MAPS;

/// A square map. Its points keep their places on the floor whatever it covers,
/// and it covers whole blocks of what the cleaning network sees as one, so what
/// was drawn and cleaned once comes out the same again.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Map {
    corner: [f32; 2],
    spacing: f32,
    side: u32,
}

impl Map {
    const BLOCK: f32 = 32.;

    /// `spare` blocks more than the width takes. One is for blocks that do not
    /// start at the edge, any others are floor around it for cleaning to look at.
    fn new(middle: [f32; 2], width: f32, spacing: f32, spare: u32) -> Self {
        let side = ((width / spacing / Self::BLOCK).ceil() as u32 + spare).max(8) * Self::BLOCK as u32;
        Self::around(middle, spacing, side)
    }

    fn around(middle: [f32; 2], spacing: f32, side: u32) -> Self {
        let block = Self::BLOCK * spacing;
        let corner = middle.map(|v| ((v / block - side as f32 / Self::BLOCK / 2.).round()) * block);
        Self { corner, spacing, side }
    }
}

/// The spacings of the even and the odd map, and how much the odd one counts.
fn spacings(wanted: f32) -> ([f32; 2], f32) {
    let steps = wanted.log(STEP);
    let step = steps.floor();
    let late = ((steps - step - (1. - FADE)) / FADE).clamp(0., 1.);
    let late = late * late * (3. - 2. * late);
    let [now, next] = [0, 1].map(|k| STEP.powi(step as i32 + k));
    if step as i32 & 1 == 0 { ([now, next], late) } else { ([next, now], 1. - late) }
}

/// What the camera sees, as in `Params`.
#[derive(Clone, Copy)]
struct View {
    at: Vec3,
    ahead: Vec3,
    /// Sideways and up, with half the size of the picture at unit distance.
    across: [(Vec3, f32); 2],
    lens: f32,
    focus: f32,
    /// Size of a pixel at unit distance.
    pixel: f32,
}

impl View {
    /// The part of a square of floor in view: its bounds and least depth.
    fn sees(&self, middle: [f32; 2], width: f32, ground: f32) -> Option<([f32; 2], [f32; 2], f32)> {
        let mut shape: Vec<Vec3> = [[-1., -1.], [1., -1.], [1., 1.], [-1., 1.]]
            .iter().map(|[x, z]| v3(middle[0] + 0.5 * width * x, ground, middle[1] + 0.5 * width * z)).collect();
        let depth = |p: Vec3| (p - self.at).dot(self.ahead);
        // Through any part of the lens.
        let slack = |p: Vec3| self.lens * (1. + depth(p).max(0.) / self.focus.max(1e-5));
        for side in 0..5 {
            let inside = |p: Vec3| match side {
                0 => depth(p) - 1e-3 * width,
                _ => {
                    let (axis, half) = self.across[(side - 1) / 2];
                    let off = (p - self.at).dot(axis) * if side % 2 == 1 { 1. } else { -1. };
                    depth(p) * half + slack(p) * (1. + half) - off
                }
            };
            let mut kept = Vec::new();
            for (i, &p) in shape.iter().enumerate() {
                let q = shape[(i + 1) % shape.len()];
                let (a, b) = (inside(p), inside(q));
                if a >= 0. { kept.push(p); }
                if (a >= 0.) != (b >= 0.) { kept.push(p + (q - p) * (a / (a - b))); }
            }
            shape = kept;
        }
        let first = *shape.first()?;
        let mut bounds = ([first.x, first.z], [first.x, first.z], depth(first));
        for p in shape {
            for (k, v) in [p.x, p.z].into_iter().enumerate() {
                bounds.0[k] = bounds.0[k].min(v);
                bounds.1[k] = bounds.1[k].max(v);
            }
            bounds.2 = bounds.2.min(depth(p));
        }
        Some(bounds)
    }
}

/// Where a frame's maps lie and how fine they are.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Plan {
    middle: [f32; 2],
    /// Of the floor that near maps must hold.
    width: f32,
    /// Those that are not needed have no points.
    maps: [Map; MAPS],
    /// Points along a side that each has room for.
    room: [u32; MAPS],
    /// How much the odd map of the shade counts.
    fade: f32,
    light: f32,
}

impl Plan {
    fn points(&self) -> u64 {
        self.room.iter().map(|&side| u64::from(side) * u64::from(side)).sum()
    }

    pub fn bytes(&self) -> u64 {
        (self.points() + HEAD as u64) * 16
    }

    /// `light` and `room` are those of the frame before.
    fn new(bounds: [f32; 4], ground: f32, view: &View, light: f32, room: [u32; MAPS]) -> Option<Self> {
        let [x, _, z, radius] = bounds;
        let away = v3(view.at.x - x, view.at.y - ground, view.at.z - z).length();
        if !(bounds.iter().all(|v| v.is_finite()) && radius > 0. && view.pixel > 0. && away.is_finite() && view.at.y > ground) {
            return None;
        }
        let (middle, width) = ([x, z], 2. * NEAR * radius);
        let keep = (LIGHT_KEPT[0]..LIGHT_KEPT[1]).contains(&(width / light));
        let light = if keep { light } else { STEP.powi((width / LIGHT).log(STEP).round() as i32) };
        let mut maps = [Map::default(); MAPS];
        let mut fade = 0.;
        // The camera sees only part of the shade, and close by it needs more.
        if let Some((low, high, close)) = view.sees(middle, width, ground) {
            let part = (high[0] - low[0]).max(high[1] - low[1]);
            let wanted = (SPACING * away).min(COARSEST * close) * view.pixel;
            let (shade, odd) = spacings(wanted.clamp(part / MOST, part / LEAST));
            fade = odd;
            for (k, counts) in [odd < 1., odd > 0.].into_iter().enumerate() {
                if counts { maps[k] = Map::new([0, 1].map(|a| 0.5 * (low[a] + high[a])), part, shade[k], 3); }
            }
        }
        // The rims of these hardly count, or are far away.
        maps[2] = Map::new(middle, FAR * width, COARSER * light, 1);
        maps[3] = Map::new(middle, width, light, 1);
        maps[4] = maps[2];
        let mut plan = Self { middle, width, maps, room, fade, light };
        plan.settle();
        Some(plan)
    }

    /// Use the room there is. Setting up the cleaning of another size takes
    /// longer than many frames, and sizes change as things move.
    fn settle(&mut self) {
        let fits = |(map, &room): (&Map, &u32)| map.side <= room && (map.side == 0 || room <= 2 * map.side);
        if !self.maps.iter().zip(&self.room).all(fits) {
            for (map, room) in self.maps.iter().zip(&mut self.room) {
                // One that has grown will grow on.
                let more = if (1..map.side).contains(room) { map.side / 4 } else { 0 };
                let more = more.min(LARGEST.saturating_sub(map.side));
                if !fits((map, room)) { *room = (map.side + more).next_multiple_of(Map::BLOCK as u32); }
            }
        }
        for (map, &room) in self.maps.iter_mut().zip(&self.room).filter(|(map, _)| map.side > 0) {
            let middle = map.corner.map(|v| v + 0.5 * map.side as f32 * map.spacing);
            *map = Map::around(middle, map.spacing, room);
        }
    }

    fn head(&self) -> [[f32; 4]; HEAD] {
        let mut rows = [[0.; 4]; HEAD];
        rows[0] = [self.middle[0], self.middle[1], self.width, 0.];
        rows[1] = [self.fade, self.points() as f32, 0., 0.];
        let mut start = 0;
        for (k, map) in self.maps.iter().enumerate() {
            rows[2 + k / 4][k % 4] = start as f32;
            rows[4 + k] = [map.corner[0], map.corner[1], map.spacing, map.side as f32];
            start += u64::from(self.room[k]) * u64::from(self.room[k]);
        }
        rows
    }
}

/// The cleaning of one size of map, on the queue that draws.
pub(super) struct Cleaner {
    device: denoise::Device,
    sides: [u32; MAPS],
    filters: Vec<denoise::Filter>,
    images: [wgpu::Buffer; 2],
    // Keep the storage alive until the filters are done with it.
    _shared: [SharedBuffer; 2],
    buffers: [denoise::Buffer; 2],
}

// SAFETY: Exclusive access through &mut Renderer.
unsafe impl Send for Cleaner {}

impl Drop for Cleaner {
    fn drop(&mut self) {
        unsafe {
            denoise::studioSyncDenoise(self.device);
            for &filter in &self.filters {
                if !filter.is_null() { denoise::studioReleaseDenoiseFilter(filter); }
            }
            for buffer in self.buffers {
                if !buffer.is_null() { denoise::studioReleaseDenoiseBuffer(buffer); }
            }
        }
    }
}

impl Cleaner {
    fn new(r: &Renderer, plan: &Plan) -> Result<Self, String> {
        let device = r.oidn_zc.as_ref().ok_or("no denoiser")?.device();
        let mut images = Vec::new();
        let mut shared = Vec::new();
        for label in ["floor light", "clean floor light"] {
            let usage = wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST;
            let (image, mtl) = create_shared_buffer(&r.device, &r.queue, label, plan.points() * 16, usage);
            images.push(image);
            shared.push(mtl.ok_or("no shared buffer for the floor")?);
        }
        let mut c = Self {
            device,
            sides: plan.room,
            filters: Vec::new(),
            buffers: [std::ptr::null_mut(); 2],
            images: images.try_into().unwrap(),
            _shared: shared.try_into().unwrap_or_else(|_| unreachable!()),
        };
        // An error drops `c`, which gives back whatever was made until then.
        for k in 0..2 {
            c.buffers[k] = unsafe { denoise::studioNewDenoiseBuffer(device, c._shared[k].as_raw()) };
            if c.buffers[k].is_null() { return Err("no shared denoiser buffer for the floor".into()); }
        }
        let mut offset = 0;
        for side in plan.room {
            let side = side as usize;
            if side == 0 { c.filters.push(std::ptr::null_mut()); continue; }
            unsafe {
                // The filter for pictures darkens an open floor by half a level.
                let filter = denoise::studioNewDenoiseFilter(device, true);
                if filter.is_null() { return Err("no denoiser filter for the floor".into()); }
                c.filters.push(filter);
                for (name, buffer) in [(c"color", c.buffers[0]), (c"output", c.buffers[1])] {
                    denoise::studioSetDenoiseImage(filter, name.as_ptr(), buffer, side, side, offset, 16, side * 16);
                }
                denoise::commit(filter, denoise::Work::Alone, 5, Some(128));
            }
            offset += side * side * 16;
        }
        oidn::ZeroCopyOidn::check_device(device)?;
        Ok(c)
    }
}

#[derive(Default)]
pub(super) struct FloorLight {
    /// The maps the pixels of this frame read, if any.
    plan: Option<Plan>,
    /// How far apart the points of the light stand.
    light: f32,
    solve: Option<((u32, u32), wgpu::ComputePipeline)>,
    cleaner: Option<Cleaner>,
    /// How large its maps are. The next plan keeps to them where it can.
    room: [u32; MAPS],
    failed: bool,
}

impl FloorLight {
    /// Lets go of what the next frame makes again.
    pub(super) fn rest(&mut self) {
        self.cleaner = None;
    }
}

impl Renderer {
    /// Whether to draw this frame from stored light, and with which maps.
    /// Anything the maps cannot hold, or not finely enough, is traced as ever.
    pub(super) fn plan_floor_light(&mut self) {
        self.floor_light.plan = None;
        let suits = self.store_floor_light
            && self.instant_cycles && !self.whole_paths && !self.live && !self.instant_neural
            && self.uses_hardware_rt()
            && self.oidn_zc.is_some()
            && !self.floor_light.failed
            && self.has_shadow_catcher()
            && self.base.opts[3] & 1 == 0
            // Each moment of an exposure would need its own.
            && self.moment.is_none()
            && self.photon_budget == PhotonBudget::Complete
            // Light that glass and polish gather needs the full photon map. It
            // is too rare for the few rays of a point to find by themselves.
            && (!self.focus.found() || (self.caustics_enabled && self.precompute_caustics))
            && (1..=8).contains(&self.light_count)
            && self.effective_scene_caps() & CAP_VOLUMES == 0
            && !self.can_trace_opaque_native();
        if !suits { return; }
        let b = &self.base;
        let v = |r: [f32; 4]| v3(r[0], r[1], r[2]);
        let view = View {
            at: v(b.cam_pos),
            ahead: v(b.cam_fwd),
            across: [b.cam_right, b.cam_up].map(|r| (v(r), r[3])),
            lens: b.cam_pos[3],
            focus: b.cam_fwd[3],
            pixel: 2. * b.cam_up[3] / self.height as f32,
        };
        let room = self.floor_light.room;
        self.floor_light.plan = Plan::new(self.bounds, b.ground[3], &view, self.floor_light.light, room)
            .filter(|plan| self.full_film_bytes() + plan.bytes() <= u64::from(self.device.limits().max_storage_buffer_binding_size));
    }

    /// Forget what the last video looked like.
    pub(super) fn reset_floor_light(&mut self) {
        self.floor_light.light = 0.;
    }

    pub(super) fn stores_floor_light(&self) -> bool {
        self.floor_light.plan.is_some()
    }

    /// Make room behind the film, and everything that may fail.
    pub(super) fn ensure_floor_light(&mut self) {
        let Some(plan) = self.floor_light.plan else { return };
        self.floor_light.light = plan.light;
        if self.floor_light.cleaner.as_ref().is_none_or(|c| c.sides != plan.room) {
            self.floor_light.cleaner = None;
            self.floor_light.room = [0; MAPS];
            match Cleaner::new(self, &plan) {
                Ok(cleaner) => {
                    self.floor_light.room = plan.room;
                    self.floor_light.cleaner = Some(cleaner);
                }
                Err(error) => {
                    eprintln!("Studio traces the floor's light: {error}");
                    self.floor_light.failed = true;
                    self.floor_light.plan = None;
                    return;
                }
            }
        }
        self.ensure_film_storage(plan.bytes());
    }

    /// Fill and clean the maps. `p` describes the frame, photons included.
    pub(super) fn solve_floor_light(&mut self, mut p: Params, photons: bool) {
        let Some(plan) = self.floor_light.plan else { return };
        // The solver follows the paths of a finished picture, not of a quick one.
        let key = (self.trace_mask(photons, 0).unwrap_or(u32::MAX), self.effective_scene_caps2(0));
        if self.floor_light.solve.as_ref().is_none_or(|(k, _)| *k != key) {
            let rt = self.rt.as_ref().unwrap();
            let pipe = self.device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("studio floor light"),
                layout: Some(&rt.pl),
                module: &rt.module,
                entry_point: Some("solve_floor"),
                compilation_options: wgpu::PipelineCompilationOptions {
                    constants: &[
                        ("cap_mask", f64::from(key.0)),
                        ("cap_mask2", f64::from(key.1)),
                        ("trace_mode", 0.),
                        ("floor_solve", 1.),
                    ],
                    ..Default::default()
                },
                cache: None,
            });
            self.floor_light.solve = Some((key, pipe));
        }
        p.opts[0] = 0;
        p.opts[1] = (self.base.opts[1] & 1) | self.effective_scene_caps();
        // Not the frame, so that no grain moves: see solve_floor. A frame that is
        // averaged with those around it has grain of its own, or it would stay.
        p.dims[2] = if self.centred { 1 + (self.frame & 0xffff) } else { 1 };
        p.dims[3] = RAYS;
        p.caustic[3] = 0.;
        let maps = self.ebuf.size() - plan.bytes();
        self.queue.write_buffer(&self.ebuf, self.ebuf.size() - HEAD as u64 * 16, bytemuck::cast_slice(&plan.head()));
        self.queue.write_buffer(&self.params, 0, bytemuck::bytes_of(&p));
        let group = self.trace_group().clone();
        let cleaner = self.floor_light.cleaner.as_ref().unwrap();
        let bytes = plan.points() * 16;
        let mut enc = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_compute_pass(&named_pass("studio floor light"));
            pass.set_pipeline(&self.floor_light.solve.as_ref().unwrap().1);
            pass.set_bind_group(0, &group, &[]);
            pass.set_bind_group(1, self.rt.as_ref().unwrap().group.as_ref(), &[]);
            let used: u32 = plan.maps.iter().map(|map| map.side * map.side).sum();
            pass.dispatch_workgroups(TILES, (used / 64).div_ceil(TILES), 1);
        }
        enc.copy_buffer_to_buffer(&self.ebuf, maps, &cleaner.images[0], 0, bytes);
        self.queue.submit([enc.finish()]);
        // Both sides commit to one Metal queue, which keeps them in order.
        for (&filter, map) in cleaner.filters.iter().zip(&plan.maps) {
            if map.side > 0 { unsafe { denoise::studioExecuteDenoise(filter) }; }
        }
        let mut enc = self.device.create_command_encoder(&Default::default());
        enc.copy_buffer_to_buffer(&cleaner.images[1], 0, &self.ebuf, maps, bytes);
        self.queue.submit([enc.finish()]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Looks at the floor under the scene's middle from `away`, a third as high.
    fn after(last: Option<Plan>, scene: [f32; 4], away: f32, height: f32) -> Plan {
        let aim = v3(scene[0], 0., scene[2]);
        let from = v3(scene[0], away / 3., scene[2] + away);
        let ahead = (aim - from).normalize();
        let right = ahead.cross(v3(0., 1., 0.)).normalize();
        let view = View {
            at: from, ahead, across: [(right, 0.35 * 16. / 9.), (right.cross(ahead), 0.35)],
            lens: 0., focus: away, pixel: 0.7 / height,
        };
        let (light, room) = last.map_or((0., [0; MAPS]), |p| (p.light, p.room));
        Plan::new(scene, 0., &view, light, room).unwrap()
    }

    #[test]
    fn maps_hold_what_they_must() {
        let scene = [12., 40., -5., 100.];
        let mut last = None;
        for away in [60., 110., 140., 200., 350., 900., 5000., 70.] {
            for height in [270., 540., 1080., 2160.] {
                for before in [None, last] {
                    let plan = after(before, scene, away, height);
                    last = Some(plan);
                    assert!(plan.points() < 8_000_000, "{} points at {away}", plan.points());
                    for (k, map) in plan.maps.iter().enumerate().filter(|(_, m)| m.side > 0) {
                        assert!(map.side % 32 == 0 && map.side == plan.room[k] && map.side <= LARGEST, "{map:?}");
                        // Of the shade nearby what is in view will do, the middle at least.
                        let half = match k { 0 | 1 => 32. * map.spacing, 3 => 0.4999 * plan.width, _ => 1.9999 * plan.width };
                        for a in 0..2 {
                            let end = map.corner[a] + map.side as f32 * map.spacing;
                            assert!(map.corner[a] < plan.middle[a] - half && end > plan.middle[a] + half, "{k}: {map:?}");
                        }
                    }
                    assert!(plan.maps[0].side.max(plan.maps[1].side) >= 256 && plan.maps[2..].iter().all(|m| m.side > 0));
                }
            }
        }
        // Closer, the camera sees less of the floor and needs it finer.
        let finest = |away| after(None, scene, away, 1080.).maps[..2].iter().filter(|m| m.side > 0).map(|m| m.spacing).fold(f32::MAX, f32::min);
        assert!(finest(140.) < finest(350.));
    }

    #[test]
    fn points_stay_where_they_are() {
        let mut last = after(None, [12., 40., -5., 100.], 900., 1080.);
        let mut sizes = 0;
        for i in 1..4000 {
            let t = i as f32 * 5e-4;
            // Things turn while the camera comes closer.
            let size = 100. + 10. * (40. * t).sin();
            let plan = after(Some(last), [12. + 60. * t, 40., -5. - 30. * t, size], 900. - 400. * t, 1080.);
            sizes += u32::from(plan.room != last.room);
            for (k, map) in last.maps.iter().enumerate().filter(|(_, m)| m.side > 0) {
                // Whatever counted for much must still be there, in its place.
                let share = match k { 0 => 1. - last.fade, 1 => last.fade, _ => 1. };
                assert!(share < 0.05 || plan.maps[k].spacing == map.spacing, "map {k} counted for {share} and is gone at {t}");
                for v in map.corner {
                    let blocks = v / (Map::BLOCK * map.spacing);
                    assert!((blocks - blocks.round()).abs() < 1e-2, "off its blocks at {t}: {blocks}");
                }
            }
            last = plan;
        }
        assert!(sizes < 12, "the maps changed size {sizes} times");
    }
}
