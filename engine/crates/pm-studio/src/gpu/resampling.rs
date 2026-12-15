//! Optional native spatiotemporal ReSTIR DI (direct-light) and ReSTIR GI
//! (indirect-bounce) reservoirs. Separate from the shared portable tracer;
//! Refine/Final (`mode_opt == 0`) keep the unbiased MIS estimator and never
//! allocate, read, or write reservoirs.
use super::{Renderer, storage, uniform};

/// Cap each ping-pong reservoir buffer at 512 MiB so huge stills (e.g. 8K)
/// conservatively fall back to ordinary tracing instead of exhausting memory.
const MAX_RESERVOIR_BUFFER_BYTES: u64 = 512 * 1024 * 1024;
const RESERVOIR_STRIDE_BYTES: u64 = 64;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Params {
    /// x: width, y: height, z: di_history_valid (0/1),
    /// w: flags (bit0=ortho, bit1=di_on, bit2=gi_on, bit3=gi_history_valid)
    dims: [u32; 4],
    /// x/y: GI output/input offsets in reservoirs, z: tile refresh phase.
    layout: [u32; 4],
    camera: [[f32; 4]; 4],
}

/// Settings supplied by set_view / set_camera can change without a scene
/// upload. Compare the finished view, after all per-frame setters have run.
#[derive(Clone, Copy, Debug, PartialEq)]
struct LightingView {
    environment: [[f32; 4]; 4],
    projection_and_near: u32,
    signed_far: u32,
    shadows_disabled: bool,
}

impl LightingView {
    fn new(p: &super::Params) -> Self {
        Self {
            environment: [p.env_zenith, p.env_horizon, p.ambient, p.ground],
            projection_and_near: p.opts[3],
            // A positive far distance enables the shadow catcher. Taking
            // abs() aliases a floor with an empty scene at the same far clip.
            signed_far: p.backdrop[3].to_bits(),
            shadows_disabled: p.opts[1] & 1 != 0,
        }
    }
}

/// Reused indirect radiance already contains the previous path's bounce
/// limit, firefly clamp and caustic lighting. Direct candidates are re-evaluated.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct IndirectTransport {
    pub bounces: u32,
    pub clamp: u32,
    pub photons: bool,
}

pub(super) struct Resampling {
    pub layout: wgpu::BindGroupLayout,
    pub params: wgpu::Buffer,
    pub buffers: [wgpu::Buffer; 2],
    groups: Option<[wgpu::BindGroup; 2]>,
    pub index: usize,
    pub di_valid: bool,
    pub di_dims: (u32, u32),
    pub gi_valid: bool,
    gi_phase: u32,
    pub gi_dims: (u32, u32),
    pub gi_mode: u32,
    gi_transport: Option<IndirectTransport>,
    pub gi_light_count: u32,
    pub gi_scene_caps: u32,
    previous_view: Option<LightingView>,
    pub gi_prev_offset: u32,
    pub reservoir_camera: [[f32; 4]; 4],
    pub gi_prev_instance_worlds: Vec<[f32; 12]>,
}

impl Resampling {
    pub fn new(device: &wgpu::Device, width: u32, height: u32) -> Self {
        let _ = (width, height);
        let rw = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST;
        let make = |name| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(name),
                size: RESERVOIR_STRIDE_BYTES,
                usage: rw,
                mapped_at_creation: false,
            })
        };
        Self {
            layout: device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("studio reservoirs"),
                entries: &[uniform(0), storage(1, true), storage(2, false)],
            }),
            params: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("reservoir params"),
                size: std::mem::size_of::<Params>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            buffers: [make("reservoir a"), make("reservoir b")],
            groups: None,
            index: 0,
            di_valid: false,
            di_dims: (0, 0),
            gi_valid: false,
            gi_phase: 0,
            gi_dims: (0, 0),
            gi_mode: 0,
            gi_transport: None,
            gi_light_count: 0,
            gi_scene_caps: 0,
            previous_view: None,
            gi_prev_offset: 0,
            reservoir_camera: [[0.0; 4]; 4],
            gi_prev_instance_worlds: Vec::new(),
        }
    }

    pub fn invalidate(&mut self) {
        self.di_valid = false;
        self.gi_valid = false;
        self.gi_phase = 0;
        self.gi_prev_instance_worlds.clear();
    }

    pub fn shrink(&mut self, device: &wgpu::Device) {
        if self.buffers[0].size() <= RESERVOIR_STRIDE_BYTES {
            return;
        }
        let rw = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST;
        self.groups = None;
        self.buffers = std::array::from_fn(|i| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(if i == 0 { "reservoir a" } else { "reservoir b" }),
                size: RESERVOIR_STRIDE_BYTES,
                usage: rw,
                mapped_at_creation: false,
            })
        });
        self.index = 0;
        self.invalidate();
    }

    pub fn can_allocate(device: &wgpu::Device, width: u32, height: u32, slots: u32) -> bool {
        let Some(pixels) = u64::from(width).checked_mul(u64::from(height)) else {
            return false;
        };
        let Some(elems) = pixels.checked_mul(u64::from(slots.max(1))) else {
            return false;
        };
        let Some(bytes) = elems.checked_mul(RESERVOIR_STRIDE_BYTES) else {
            return false;
        };
        let max_binding = u64::from(device.limits().max_storage_buffer_binding_size);
        bytes > 0 && bytes <= MAX_RESERVOIR_BUFFER_BYTES.min(max_binding)
    }

    pub fn ensure(&mut self, device: &wgpu::Device, width: u32, height: u32, slots: u32) -> bool {
        let size = u64::from(width) * u64::from(height) * u64::from(slots.max(1)) * RESERVOIR_STRIDE_BYTES;
        if self.buffers[0].size() >= size {
            return false;
        }
        self.buffers = std::array::from_fn(|_| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("live reservoirs"),
                size,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        });
        self.groups = None;
        self.index = 0;
        self.di_valid = false;
        self.gi_valid = false;
        true
    }

    pub fn group(&mut self, device: &wgpu::Device) -> wgpu::BindGroup {
        let groups = self.groups.get_or_insert_with(|| {
            std::array::from_fn(|idx| {
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("reservoirs"),
                    layout: &self.layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: self.params.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: self.buffers[idx].as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: self.buffers[1 - idx].as_entire_binding(),
                        },
                    ],
                })
            })
        });
        groups[self.index].clone()
    }
}

fn camera_continuous(cur: &[[f32; 4]; 4], prev: &[[f32; 4]; 4], scene_radius: f32) -> bool {
    let dot_fwd = cur[1][0] * prev[1][0] + cur[1][1] * prev[1][1] + cur[1][2] * prev[1][2];
    if !(dot_fwd > 0.70) {
        return false;
    }
    let dx = cur[0][0] - prev[0][0];
    let dy = cur[0][1] - prev[0][1];
    let dz = cur[0][2] - prev[0][2];
    let max_step = (scene_radius * 1.5).max(10.0);
    if !(dx * dx + dy * dy + dz * dz <= max_step * max_step) {
        return false;
    }
    let cur_tan = cur[3][3].abs();
    let prev_tan = prev[3][3].abs();
    if !(cur_tan > 1e-6 && prev_tan > 1e-6) {
        return false;
    }
    let ratio = cur_tan / prev_tan;
    (0.5..=2.0).contains(&ratio)
}

pub(super) fn source(base: &str) -> String {
    let mut out = base.to_string();
    let hooks = [
        ("fn sample_lights(", "fn sample_lights_uniform("),
        ("fn resampling_begin_pixel(", "fn resampling_begin_pixel_noop("),
        ("fn gi_active(", "fn gi_active_noop("),
        ("fn gi_single_indirect_light(", "fn gi_single_indirect_light_noop("),
        ("fn gi_fast_rr(", "fn gi_fast_rr_noop("),
        ("fn gi_covers_rough(", "fn gi_covers_rough_noop("),
        ("fn gi_try_reuse_diffuse(", "fn gi_try_reuse_diffuse_noop("),
        ("fn gi_begin_candidate(", "fn gi_begin_candidate_noop("),
        ("fn gi_record_direct_hit(", "fn gi_record_direct_hit_noop("),
        ("fn gi_record_miss(", "fn gi_record_miss_noop("),
        ("fn gi_record_surface_hit(", "fn gi_record_surface_hit_noop("),
        ("fn gi_finalize(", "fn gi_finalize_noop("),
    ];
    for (needle, replacement) in hooks {
        let next = out.replacen(needle, replacement, 1);
        debug_assert_ne!(next.len(), out.len(), "missing resampling hook: {needle}");
        out = next;
    }
    format!("{out}\n{}", include_str!("../shaders/resampled.wgsl"))
}

impl Renderer {
    pub(super) fn can_allocate_reservoirs(&self, di_on: bool, gi_on: bool) -> bool {
        let slots = u32::from(di_on) + u32::from(gi_on);
        slots > 0 && Resampling::can_allocate(&self.device, self.width, self.height, slots)
    }

    pub(super) fn invalidate_resampling(&mut self) {
        if let Some(r) = self.resampling.as_mut() {
            r.invalidate();
        }
    }

    pub(super) fn reservoir_group(
        &mut self,
        mode_opt: u32,
        di_on: bool,
        gi_on: bool,
        transport: IndirectTransport,
    ) -> wgpu::BindGroup {
        let slots = (u32::from(di_on) + u32::from(gi_on)).max(1);
        let cur_cam = [
            self.base.cam_pos,
            self.base.cam_fwd,
            self.base.cam_right,
            self.base.cam_up,
        ];
        let view = LightingView::new(&self.base);
        let ortho = (self.base.opts[3] & 1) != 0;
        let caps = self.effective_scene_caps();
        let pixels = self.width * self.height;
        let gi_out_offset = if di_on && gi_on { pixels } else { 0 };

        let r = self.resampling.as_mut().unwrap();
        r.ensure(&self.device, self.width, self.height, slots);

        // A multi-dispatch exposure can have a newer reservoir than the
        // last presented frame. Reproject from the camera that wrote it.
        let prev_cam = r.reservoir_camera;
        let compatible = r.previous_view == Some(view)
            && camera_continuous(&cur_cam, &prev_cam, self.bounds[3]);
        let host_history_ok = !(self.live || self.instant_neural) || self.history_valid;
        let di_history_ok = di_on
            && self.history_valid
            && r.di_valid
            && r.di_dims == (self.width, self.height)
            && compatible;
        let gi_history_ok = gi_on
            && r.gi_valid
            && host_history_ok
            && r.gi_dims == (self.width, self.height)
            && r.gi_mode == mode_opt
            && r.gi_transport == Some(transport)
            && r.gi_light_count == self.light_count
            && r.gi_scene_caps == caps
            && compatible
            && r.gi_prev_instance_worlds == self.current_instance_worlds;

        // Only finish_reservoir_step can mark the pending history valid.
        r.gi_valid = false;
        r.gi_transport = gi_on.then_some(transport);
        self.timings.gi_history_available = gi_history_ok;
        // Native exports reset the film seed on every frame. Keep the GI
        // refresh schedule independent so no tile can reuse history forever.
        r.gi_phase = if gi_history_ok { (r.gi_phase + 1) & 3 } else { 0 };
        let flags = u32::from(ortho)
            | (u32::from(di_on) << 1)
            | (u32::from(gi_on) << 2)
            | (u32::from(gi_history_ok) << 3);

        let p = Params {
            dims: [self.width, self.height, u32::from(di_history_ok), flags],
            layout: [gi_out_offset, r.gi_prev_offset, r.gi_phase, 0],
            camera: prev_cam,
        };
        self.queue
            .write_buffer(&r.params, 0, bytemuck::bytes_of(&p));
        r.group(&self.device)
    }

    pub(super) fn finish_reservoir_step(&mut self, mode_opt: u32, di_on: bool, gi_on: bool) {
        let caps = self.effective_scene_caps();
        let pixels = self.width * self.height;
        let gi_out_offset = if di_on && gi_on { pixels } else { 0 };
        let cur_cam = [
            self.base.cam_pos,
            self.base.cam_fwd,
            self.base.cam_right,
            self.base.cam_up,
        ];
        let view = LightingView::new(&self.base);

        if let Some(r) = self.resampling.as_mut() {
            r.index = 1 - r.index;
            r.previous_view = Some(view);
            r.reservoir_camera = cur_cam;
            if di_on {
                r.di_valid = true;
                r.di_dims = (self.width, self.height);
            } else {
                r.di_valid = false;
            }
            if gi_on {
                r.gi_valid = true;
                r.gi_dims = (self.width, self.height);
                r.gi_mode = mode_opt;
                r.gi_light_count = self.light_count;
                r.gi_scene_caps = caps;
                r.gi_prev_offset = gi_out_offset;
                r.gi_prev_instance_worlds.clone_from(&self.current_instance_worlds);
            } else {
                r.gi_valid = false;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        math::{Vec3, v3},
        mesh::Mesh,
        scene::{Camera, Material, Object, Scene, Softbox},
    };

    fn quad(a: Vec3, b: Vec3, c: Vec3, d: Vec3, n: Vec3) -> Mesh {
        Mesh {
            positions: vec![a, b, c, d],
            normals: vec![n; 4],
            uvs: vec![[0., 0.], [1., 0.], [1., 1.], [0., 1.]],
            indices: vec![[0, 1, 2], [0, 2, 3]],
            ..Default::default()
        }
    }

    #[test]
    fn light_reuse_excludes_sampled_skies_and_short_diffuse_paths() {
        for (name, expected) in [
            ("interior", false),
            ("interior-night", false),
            ("interior-white", true),
        ] {
            let scene = crate::corpus::scene(name).unwrap();
            assert_eq!(super::super::compute_gi_eligible(&scene, &scene.prepare_for_rt()), expected, "{name}");
        }
    }

    /// Enclosed matte room with a ceiling light shining onto a bright red floor
    /// and a matte white back wall shaded from direct light by a baffle so the
    /// back wall receives pure multi-bounce indirect illumination.
    fn indirect_box_scene() -> Scene {
        let floor = Object {
            mesh: quad(v3(-2., 0., -2.), v3(2., 0., -2.), v3(2., 0., 2.), v3(-2., 0., 2.), v3(0., 1., 0.)),
            material: 1, // warm red diffuse
        };
        let back = Object {
            mesh: quad(v3(-2., 0., -2.), v3(-2., 4., -2.), v3(2., 4., -2.), v3(2., 0., -2.), v3(0., 0., 1.)),
            material: 0, // matte white
        };
        let left = Object {
            mesh: quad(v3(-2., 0., 2.), v3(-2., 4., 2.), v3(-2., 4., -2.), v3(-2., 0., -2.), v3(1., 0., 0.)),
            material: 2, // matte green
        };
        let right = Object {
            mesh: quad(v3(2., 0., -2.), v3(2., 4., -2.), v3(2., 4., 2.), v3(2., 0., 2.), v3(-1., 0., 0.)),
            material: 1, // matte red
        };
        let ceiling = Object {
            mesh: quad(v3(-2., 4., 2.), v3(2., 4., 2.), v3(2., 4., -2.), v3(-2., 4., -2.), v3(0., -1., 0.)),
            material: 0,
        };
        // Small baffle blocking direct light from reaching the lower half of the back wall.
        let baffle = Object {
            mesh: quad(v3(-2., 2.6, -2.0), v3(2., 2.6, -2.0), v3(2., 2.6, -0.4), v3(-2., 2.6, -0.4), v3(0., -1., 0.)),
            material: 0,
        };
        let materials = vec![
            Material::dielectric(v3(0.75, 0.75, 0.75), 0.9),
            Material::dielectric(v3(0.85, 0.15, 0.10), 0.9),
            Material::dielectric(v3(0.12, 0.75, 0.18), 0.9),
        ];
        let light = Softbox::aimed(v3(0., 0., 0.8), 0.0, 89.0, 3.6, 1.2, 1.2, v3(18., 18., 18.));
        Scene {
            meters_per_unit: 1.0,
            instances: vec![],
            scatters: vec![],
            terrains: vec![],
            displacements: vec![],
            world: Default::default(),
            objects: vec![floor, back, left, right, ceiling, baffle],
            materials,
            lights: vec![light],
            camera: Camera {
                position: v3(0.0, 1.3, 1.9),
                target: v3(0.0, 1.1, -2.0),
                fov: 45.0,
                f_stop: 0.0,
                focus: None,
                focal_mm: 35.0,
            },
            backdrop: Vec3::ZERO,
            environment: (Vec3::ZERO, Vec3::ZERO),
            exposure: 1.0,
            shadow_catcher: false,
            extra_lights: vec![],
            layers: None,
        }
    }

    fn patch_stats(rgba_f32: &[f32], w: usize, x0: usize, x1: usize, y0: usize, y1: usize) -> ([f64; 3], f64) {
        let mut sum = [0.0f64; 3];
        let mut lums = Vec::new();
        for y in y0..y1 {
            for x in x0..x1 {
                let p = &rgba_f32[(y * w + x) * 4..];
                assert!(p[0].is_finite() && p[1].is_finite() && p[2].is_finite(), "non-finite radiance: {p:?}");
                for c in 0..3 {
                    sum[c] += f64::from(p[c]);
                }
                lums.push(0.2126 * f64::from(p[0]) + 0.7152 * f64::from(p[1]) + 0.0722 * f64::from(p[2]));
            }
        }
        let n = lums.len() as f64;
        let mean = sum.map(|s| s / n);
        let lmean = lums.iter().sum::<f64>() / n;
        let lvar = lums.iter().map(|&l| (l - lmean).powi(2)).sum::<f64>() / n;
        (mean, lvar.sqrt())
    }

    #[test]
    fn reservoir_view_rejects_floor_and_shadow_edits_but_accepts_motion() {
        use bytemuck::Zeroable;
        let mut p = super::super::Params::zeroed();
        p.backdrop[3] = 100.;
        let original = LightingView::new(&p);
        p.cam_pos[0] += 0.01;
        p.cam_fwd[3] += 0.01;
        p.dims[2] += 1;
        assert_eq!(original, LightingView::new(&p));
        for i in 0..4 {
            let mut changed = p;
            changed.ground[i] = 1.;
            assert_ne!(original, LightingView::new(&changed));
        }
        p.opts[1] ^= 1;
        assert_ne!(original, LightingView::new(&p));
        p.opts[1] ^= 1;
        p.backdrop[3] = -100.;
        assert_ne!(original, LightingView::new(&p));
        p.backdrop[3] = 100.;
        p.opts[3] ^= 1;
        assert_ne!(original, LightingView::new(&p));
    }

    #[test]
    fn indirect_transport_edits_match_fresh_frame_and_resume_reuse() {
        let Ok(mut r) = Renderer::new(96, 96) else { return; };
        let scene = indirect_box_scene();
        r.set_scene(&scene, &scene.prepare());
        if !r.uses_hardware_rt() { return; }
        r.instant_neural = true;
        r.resampled_gi = true;
        for (bounces, clamp) in [(6, 64), (1, 64), (1, 1), (6, 1), (6, 64)] {
            let before = r.frame;
            r.trace(1, bounces, true, clamp);
            let reused = r.timings.gi_history_available;
            let edited = r.linear_beauty();
            r.invalidate_history();
            r.frame = before;
            r.trace(1, bounces, true, clamp);
            let fresh = r.linear_beauty();
            assert!(!reused, "stale lighting after bounces={bounces}, clamp={clamp}");
            assert!(edited == fresh, "edit diverged from a fresh frame");
            r.advance_history();
            for _ in 0..3 {
                r.trace(1, bounces, true, clamp);
                assert!(r.timings.gi_history_available);
                r.advance_history();
            }
        }
    }

    #[test]
    fn restir_restarts_once_after_lighting_view_changes() {
        let Ok(mut r) = Renderer::new(64, 64) else { return; };
        let scene = indirect_box_scene();
        r.set_scene(&scene, &scene.prepare());
        if !r.uses_hardware_rt() { return; }
        r.instant_neural = true;
        r.resampled_gi = true;
        let mut ground = r.base.ground;
        let camera = [r.base.cam_pos, r.base.cam_fwd, r.base.cam_right, r.base.cam_up];
        for (shadows, floor, expected) in [
            (true, 0., false), (true, 0., true),
            (true, 0.1, false), (true, 0.1, true),
            (false, 0.1, false), (false, 0.1, true),
        ] {
            r.set_camera(&scene);
            ground[3] = floor;
            r.set_view(camera, ground, shadows, r.bounds);
            r.trace(1, 4, true, 64);
            assert_eq!(r.timings.gi_history_available, expected);
            r.advance_history();
        }
    }

    #[test]
    fn reference_output_is_bit_identical_with_restir_gi_enabled() {
        let Ok(mut r) = Renderer::new(64, 64) else { return; };
        let scene = indirect_box_scene();
        r.set_scene(&scene, &scene.prepare());
        r.live = false;
        r.instant_neural = false;
        r.instant_cycles = false;

        r.resampled_gi = false;
        r.set_time_seed(7);
        r.trace(8, 4, true, 64);
        let baseline = r.radiance();

        r.resampled_gi = true;
        r.set_time_seed(7);
        r.trace(8, 4, true, 64);
        let with_gi_flag = r.radiance();

        assert_eq!(baseline, with_gi_flag, "Reference (mode_opt == 0) must be bit-identical");
    }

    #[test]
    fn restir_gi_matches_indirect_energy_and_reduces_variance() {
        let Ok(mut r) = Renderer::new(96, 96) else { return; };
        if !r.uses_hardware_rt() {
            // Check after set_scene below.
        }
        let scene = indirect_box_scene();
        r.set_scene(&scene, &scene.prepare());
        if !r.uses_hardware_rt() {
            return;
        }

        // Ground truth reference (128 spp unbiased path tracer).
        r.live = false;
        r.instant_neural = false;
        r.instant_cycles = false;
        r.trace(128, 5, true, 64);
        let ref_rad = r.radiance();
        // Lower-center patch on the indirect-only white back wall (lit by red floor/wall bounce).
        let (ref_mean, _) = patch_stats(&ref_rad, 96, 32, 64, 48, 76);
        assert!(ref_mean[0] > 0.05 && ref_mean[0] > ref_mean[2] * 1.3, "expected warm indirect bleed in reference: {ref_mean:?}");

        // Compare 1-spp Instant Neural steady-state WITHOUT ReSTIR GI vs WITH ReSTIR GI.
        let run_seq = |r: &mut Renderer, gi_on: bool| -> ([f64; 3], f64) {
            r.invalidate_history();
            r.resampled_gi = gi_on;
            r.live = false;
            r.instant_neural = true;
            r.instant_cycles = false;
            for f in 0..10u32 {
                let mut s = scene.clone();
                // Gentle horizontal camera pan to exercise temporal reprojection.
                s.camera.position.x = (f as f32 - 9.0) * 0.02;
                r.set_camera(&s);
                r.trace(1, 5, true, 64);
                r.advance_history();
            }
            let rad = r.radiance();
            patch_stats(&rad, 96, 32, 64, 48, 76)
        };

        let (no_gi_mean, no_gi_std) = run_seq(&mut r, false);
        let (gi_mean, gi_std) = run_seq(&mut r, true);

        let ref_lum = 0.2126 * ref_mean[0] + 0.7152 * ref_mean[1] + 0.0722 * ref_mean[2];
        let gi_lum = 0.2126 * gi_mean[0] + 0.7152 * gi_mean[1] + 0.0722 * gi_mean[2];
        let rel_err = (gi_lum - ref_lum).abs() / ref_lum.max(1e-4);
        assert!(
            rel_err < 0.25,
            "ReSTIR GI indirect energy drifted from reference: ref={ref_mean:?} gi={gi_mean:?} no_gi={no_gi_mean:?} rel_err={rel_err:.3}"
        );
        assert!(
            gi_mean[0] > gi_mean[2] * 1.25,
            "ReSTIR GI must preserve colored indirect bleed: gi={gi_mean:?}"
        );
        assert!(
            gi_std < no_gi_std * 0.75,
            "ReSTIR GI must significantly reduce indirect noise: gi_std={gi_std:.4} no_gi_std={no_gi_std:.4}"
        );
    }

    #[test]
    fn native_gi_rotates_refresh_tiles_with_a_fixed_film_seed() {
        let Ok(mut r) = Renderer::new(64, 64) else { return };
        let scene = indirect_box_scene();
        r.set_scene(&scene, &scene.prepare());
        if !r.uses_hardware_rt() { return; }
        r.instant_cycles = true;
        r.resampled_gi = true;
        for phase in [0, 1, 2, 3, 0, 1] {
            r.set_camera(&scene);
            r.trace(1, 4, true, 64);
            assert_eq!(r.resampling.as_ref().unwrap().gi_phase, phase);
        }
        r.invalidate_history();
        r.trace(1, 4, true, 64);
        assert_eq!(r.resampling.as_ref().unwrap().gi_phase, 0);
    }

    #[test]
    fn restir_gi_conservatively_invalidates_on_camera_cut_and_software_fallback() {
        let Ok(mut r) = Renderer::new(64, 64) else { return; };
        let scene = indirect_box_scene();
        r.set_scene(&scene, &scene.prepare());
        if !r.uses_hardware_rt() {
            return;
        }
        r.instant_neural = true;
        r.resampled_gi = true;
        r.trace(1, 4, true, 64);
        r.advance_history();
        assert!(r.resampling.as_ref().unwrap().gi_valid);

        // Camera flip (>90 deg) must fail camera_continuous -> conservative fallback.
        let mut flipped = scene.clone();
        flipped.camera.target = v3(0.0, 1.3, 6.0);
        r.set_camera(&flipped);
        let cur_cam = [r.base.cam_pos, r.base.cam_fwd, r.base.cam_right, r.base.cam_up];
        assert!(
            !camera_continuous(&cur_cam, &r.previous_camera, r.bounds[3]),
            "camera flip must invalidate temporal GI reprojection"
        );
        r.trace(1, 4, true, 64);
        let rad = r.radiance();
        assert!(rad.iter().all(|v| v.is_finite()));

        // Explicit invalidate_history clears GI validity.
        r.invalidate_history();
        assert!(!r.resampling.as_ref().unwrap().gi_valid);

        // Software RT fallback renders cleanly without reservoirs.
        r.hardware_rt = false;
        r.set_camera(&scene);
        r.trace(1, 4, true, 64);
        let sw_rad = r.radiance();
        assert!(sw_rad.iter().all(|v| v.is_finite()));
    }

    #[test]
    fn restir_gi_accelerates_interior_multi_bounce_and_preserves_energy() {
        let Ok(mut r) = Renderer::new(640, 360) else { return; };
        let mut scene = indirect_box_scene();
        // Add realistic interior lighting rig (6 ceiling fixtures) + matte partitions
        // so indirect bounces dominate GPU trace time, like an office shot.
        scene.lights = vec![
            Softbox::aimed(v3(-1.0, 0., 0.8), 0.0, 89.0, 3.6, 0.8, 0.8, v3(8., 8., 8.)),
            Softbox::aimed(v3(1.0, 0., 0.8), 0.0, 89.0, 3.6, 0.8, 0.8, v3(8., 8., 8.)),
            Softbox::aimed(v3(-1.0, 0., -0.6), 0.0, 89.0, 3.6, 0.8, 0.8, v3(6., 6., 6.)),
            Softbox::aimed(v3(1.0, 0., -0.6), 0.0, 89.0, 3.6, 0.8, 0.8, v3(6., 6., 6.)),
            Softbox::aimed(v3(0.0, 0., 0.2), 0.0, 89.0, 3.6, 1.0, 0.6, v3(7., 7., 7.)),
            Softbox::aimed(v3(0.0, 0., -1.2), 0.0, 89.0, 3.6, 0.9, 0.5, v3(5., 5., 5.)),
        ];
        r.set_scene(&scene, &scene.prepare());
        if !r.uses_hardware_rt() {
            return;
        }
        assert!(r.has_gi_surfaces);

        // Measure steady-state GPU trace time in Instant Cycles (opts.x == 3, 8 bounces)
        // and Instant Neural (opts.x == 2, 8 bounces) with vs without ReSTIR GI.
        let bench = |r: &mut Renderer, instant_cycles: bool, gi_on: bool| -> (f64, [f64; 3], f64) {
            r.invalidate_history();
            r.resampled_gi = gi_on;
            r.live = false;
            r.instant_neural = !instant_cycles;
            r.instant_cycles = instant_cycles;
            // Warm up pipeline & history (2 frames)
            for f in 0..2u32 {
                let mut s = scene.clone();
                s.camera.position.x = f as f32 * 0.01;
                r.set_camera(&s);
                r.trace(1, 8, true, 64);
                if !instant_cycles {
                    r.advance_history();
                }
            }
            let mut total_ms = 0.0;
            let frames = 8u32;
            for f in 2..(2 + frames) {
                let mut s = scene.clone();
                s.camera.position.x = f as f32 * 0.01;
                r.set_camera(&s);
                total_ms += r.trace(1, 8, true, 64);
                if !instant_cycles {
                    r.advance_history();
                }
            }
            let rad = if instant_cycles {
                // instant_cycles writes linear HDR directly into accum
                r.read_f32(&r.accum, u64::from(r.width) * u64::from(r.height) * 16)
            } else {
                r.radiance()
            };
            let (mean, std) = patch_stats(&rad, 640, 200, 440, 180, 290);
            (total_ms / f64::from(frames), mean, std)
        };

        let (ic_base_ms, ic_base_mean, ic_base_std) = bench(&mut r, true, false);
        let (ic_gi_ms, ic_gi_mean, ic_gi_std) = bench(&mut r, true, true);
        let (in_base_ms, in_base_mean, in_base_std) = bench(&mut r, false, false);
        let (in_gi_ms, in_gi_mean, in_gi_std) = bench(&mut r, false, true);

        eprintln!(
            "[ReSTIR GI interior 640x360 8-bounce 6-light]\n  \
             instant_cycles: base={ic_base_ms:.2}ms (mean={ic_base_mean:.3?}, std={ic_base_std:.4}) -> \
             gi={ic_gi_ms:.2}ms (mean={ic_gi_mean:.3?}, std={ic_gi_std:.4}) speedup={:.2}x\n  \
             instant_neural: base={in_base_ms:.2}ms (mean={in_base_mean:.3?}, std={in_base_std:.4}) -> \
             gi={in_gi_ms:.2}ms (mean={in_gi_mean:.3?}, std={in_gi_std:.4}) speedup={:.2}x",
            ic_base_ms / ic_gi_ms.max(0.01),
            in_base_ms / in_gi_ms.max(0.01),
        );

        assert!(
            ic_gi_ms < ic_base_ms,
            "ReSTIR GI should speed up multi-bounce interior instant_cycles: base={ic_base_ms:.2}ms gi={ic_gi_ms:.2}ms"
        );
        // One path per pixel costs about the same either way. Reuse has to
        // pay for itself in noise, within the jitter of a 4 ms measurement.
        // Neural paths already stop early, so reuse costs a little time here. It
        // must still remove noise faster than tracing more paths would.
        let spent = |ms: f64, std: f64| ms * std * std;
        assert!(
            in_gi_std < in_base_std * 0.85 && spent(in_gi_ms, in_gi_std) < spent(in_base_ms, in_base_std) * 0.75,
            "ReSTIR GI should clean up a multi-bounce interior instant_neural more cheaply than extra paths: base={in_base_ms:.2}ms std={in_base_std:.4} gi={in_gi_ms:.2}ms std={in_gi_std:.4}"
        );
        let ic_base_lum = 0.2126 * ic_base_mean[0] + 0.7152 * ic_base_mean[1] + 0.0722 * ic_base_mean[2];
        let ic_gi_lum = 0.2126 * ic_gi_mean[0] + 0.7152 * ic_gi_mean[1] + 0.0722 * ic_gi_mean[2];
        assert!(
            (ic_gi_lum - ic_base_lum).abs() / ic_base_lum.max(1e-4) < 0.25,
            "instant_cycles GI energy drifted: base={ic_base_mean:?} gi={ic_gi_mean:?}"
        );
        assert!(
            in_gi_std < in_base_std * 0.75,
            "instant_neural GI variance should drop: base_std={in_base_std:.4} gi_std={in_gi_std:.4}"
        );
    }
}
