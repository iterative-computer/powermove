//! Aim at glowing meshes only where it calms a moving shot.
//!
//! Aiming pays off beside a headlamp or a neon tube, which a bounce seldom
//! finds. Elsewhere it is most of the cost of a frame and changes nothing: a
//! bounce finds a screen that fills half the view by itself, and never needs to
//! find a dim lettering. So every frame measures, for each 16 × 16 block it
//! aimed in, how much noise that spared. The next frame aims where it is worth
//! its cost and close by, and in one block of sixteen in turn, to notice what
//! has changed. Where it would spare a little, a few more samples do as much.
//!
//! Bounces find every glowing mesh either way, so a wrong guess costs noise for
//! a few frames, never light. The guess comes from the frame before and not from
//! the samples it decides about, which would favour the lucky ones.
use super::{Cadence, Renderer};
use wgpu::util::DeviceExt;

/// `P.caustic.w` in trace.wgsl: measure, and split the frame.
const MEASURE: u32 = 2;
const SPLIT: u32 = 4;
/// In High: measure, for [`Renderer::still_aim`].
pub(super) const MEASURE_STILL: u32 = 8;
/// What aiming really spares, for each unit that note_glow_odds() expects.
const SPARED: f32 = 0.5;
/// Aiming makes a sample of a High frame cost two to five times as much. Where it
/// spares less than this share of the variance left, more samples without it are
/// cheaper. Well on the safe side: light that few samples find by chance is missing
/// from the noise they show, and leaves dark blotches. A classroom under large lamps
/// has 0.2, a corridor of bare tubes 0.5 and glass before small bulbs 0.95.
const WORTH: f32 = 0.3;

#[derive(Default)]
pub(super) struct Aim {
    pass: Option<([wgpu::ComputePipeline; 2], wgpu::BindGroupLayout, wgpu::Buffer)>,
    /// Between begin and finish, so stills never inherit a guess.
    active: bool,
    /// Frames measured since the shot began, and at which size.
    age: u32,
    size: (u32, u32),
    still: Option<(wgpu::ComputePipeline, wgpu::BindGroupLayout)>,
    /// Whether the High frame being traced aims, once it knows.
    pub(super) still_aims: Option<bool>,
}

impl Aim {
    /// Whether this frame knows where to aim.
    pub(super) fn splits(&self) -> bool {
        self.active && self.age > 0
    }
    pub(super) fn flags(&self, split: bool) -> u32 {
        if !self.active { 0 } else if split { MEASURE | SPLIT } else { MEASURE }
    }
}

impl Renderer {
    /// A video's native frame. Its later moments and second look follow suit.
    pub(super) fn begin_glow_aim(&mut self, cut: bool) {
        let active = self.watch_caustics == Some(Cadence::Export) && self.trace_mode() == 3
            && self.samples_glow_inline(3)
            // Both use the plane that the measurements go to.
            && !self.has_shadow_catcher() && !self.can_trace_opaque_native();
        let size = (self.width, self.height);
        let aim = &mut self.glow_aim;
        if cut || !active || aim.size != size {
            aim.age = 0;
        }
        aim.active = active;
        aim.size = size;
    }

    pub(super) fn finish_glow_aim(&mut self) {
        if !std::mem::take(&mut self.glow_aim.active) {
            return;
        }
        let device = &self.device;
        let (pipelines, layout, params) = self.glow_aim.pass.get_or_insert_with(|| {
            let module = super::own_kernel(device, wgpu::ShaderModuleDescriptor {
                label: Some("glow-aim.wgsl"),
                source: wgpu::ShaderSource::Wgsl(include_str!("../shaders/glow-aim.wgsl").into()),
            });
            let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("glow aim"),
                entries: &[super::uniform(0), super::storage(1, false)],
            });
            let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("glow aim"), bind_group_layouts: &[Some(&layout)], immediate_size: 0,
            });
            let pipelines = ["measure", "spread"].map(|entry| {
                device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some("glow aim"), layout: Some(&pl), module: &module, entry_point: Some(entry),
                    compilation_options: Default::default(), cache: None,
                })
            });
            let params = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("glow aim"), size: 16, mapped_at_creation: false,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            });
            (pipelines, layout, params)
        });
        let (w, h) = (self.width, self.height);
        self.queue.write_buffer(params, 0, bytemuck::cast_slice(&[w, h, self.glow_aim.age, 0]));
        self.glow_aim.age += 1;
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("glow aim"),
            layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: params.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: self.ebuf.as_entire_binding() },
            ],
        });
        let mut enc = device.create_command_encoder(&Default::default());
        for pipeline in pipelines.iter() {
            let mut pass = enc.begin_compute_pass(&super::named_pass("studio glow aim"));
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(w.div_ceil(128), h.div_ceil(128), 1);
        }
        self.queue.submit([enc.finish()]);
    }
}

impl Renderer {
    /// Room for what the first samples of a High frame tell [`Self::still_aim`].
    pub(super) fn make_still_notes(&mut self) {
        let size = u64::from(self.width) * u64::from(self.height) * 16;
        // They go over the lists a Fast or live frame left there.
        self.glow.forget = true;
        if self.glow.memory.size() < size {
            self.glow.memory = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("still aim notes"), size, mapped_at_creation: false,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            });
            let Some(rt) = self.rt.as_mut() else { return };
            rt.group = rt.tlas.as_ref().map(|tlas| super::rt_group(&self.device, &rt.layout, tlas, &self.glow));
        }
    }

    /// Whether the rest of a High frame is better off aiming at its glowing meshes.
    /// Its first samples all did, and noted what that spared them. In a room that
    /// large lamps light, bounces find them as well at half the cost.
    pub(super) fn still_aim(&mut self) -> bool {
        let device = &self.device;
        let (pipeline, layout) = self.glow_aim.still.get_or_insert_with(|| {
            let module = super::own_kernel(device, wgpu::ShaderModuleDescriptor {
                label: Some("glow-still.wgsl"),
                source: wgpu::ShaderSource::Wgsl(include_str!("../shaders/glow-still.wgsl").into()),
            });
            let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("still aim"),
                entries: &[super::uniform(0), super::storage(1, true), super::storage(2, false)],
            });
            let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("still aim"), bind_group_layouts: &[Some(&layout)], immediate_size: 0,
            });
            let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("still aim"), layout: Some(&pl), module: &module, entry_point: Some("measure"),
                compilation_options: Default::default(), cache: None,
            });
            (pipeline, layout)
        });
        let (w, h) = (self.width, self.height);
        let params = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("still aim"), contents: bytemuck::cast_slice(&[w, h, 0, 0]), usage: wgpu::BufferUsages::UNIFORM,
        });
        let blocks = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("still aim"), size: u64::from(w.div_ceil(16) * h.div_ceil(16)) * 16, mapped_at_creation: false,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("still aim"),
            layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: params.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: self.glow.memory.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 2, resource: blocks.as_entire_binding() },
            ],
        });
        let mut enc = device.create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_compute_pass(&super::named_pass("studio still aim"));
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(w.div_ceil(128), h.div_ceil(128), 1);
        }
        self.queue.submit([enc.finish()]);
        let sums = self.read_f32(&blocks, blocks.size()).chunks(4).fold([0f64; 2], |s, b| [s[0] + f64::from(b[0]), s[1] + f64::from(b[1])]);
        let share = SPARED * (sums[1] / sums[0].max(1e-9)) as f32;
        share > WORTH
    }
}

#[cfg(all(test, feature = "oidn", target_os = "macos"))]
mod tests {
    use super::super::glow::tests::{mean_and_noise, street};
    use super::*;
    use crate::{math::Vec3, oidn::Quality};

    /// A shot that aims where it helps keeps its light, and stays as calm as
    /// one that aims everywhere.
    #[test]
    fn blocks_that_gain_nothing_stop_aiming() {
        let Ok(mut r) = Renderer::new(192, 128) else { return };
        if !r.has_hardware_rt() || !r.has_zero_copy_oidn() { return }
        r.watch_caustics = Some(Cadence::Export);
        r.export_temporal = true;
        r.refine = false;
        const AIMS: usize = 2 * 192 * 128 + 257 + 24 * 16;
        // How a street by day looks, how much it flickers, and in how many
        // blocks its last frame aimed.
        let mut shot = |lamps: f32, aims: &str| {
            let mut scene = street();
            scene.environment = (Vec3::splat(1.), Vec3::splat(1.));
            for lamp in &mut scene.materials[1..] { lamp.emission = lamp.emission * lamps; }
            r.set_scene(&scene, &scene.prepare());
            r.reset_export_temporal();
            let mut frames = vec![];
            for i in 0..64 {
                if aims == "everywhere" { r.glow_aim.age = 0; }
                if aims == "nowhere" && i > 0 { r.queue.write_buffer(&r.ebuf, AIMS as u64 * 16, &[0; 12 * 8 * 16]); }
                r.seed_salt = i + 1;
                r.render_instant_cycles_texture(1, 3, Quality::Balanced, false).unwrap();
                if i > 0 { frames.push(r.radiance()); }
            }
            let rows = r.read_f32(&r.ebuf, r.ebuf.size());
            let aimed = rows[4 * AIMS..4 * (AIMS + 12 * 8)].chunks(4).filter(|row| row[1] > 0.5).count();
            (mean_and_noise(&frames), aimed)
        };
        let mut compare = |lamps: f32| {
            let ((all, calm), _) = shot(lamps, "everywhere");
            let ((some, near), aimed) = shot(lamps, "where it helps");
            let sum = |m: &[f64]| m.iter().sum::<f64>();
            let ratio = sum(&some) / sum(&all);
            eprintln!("lamps {lamps}: energy {ratio:.4} variance {calm:.6} -> {near:.6}, {aimed} of 96 blocks");
            assert!((ratio - 1.).abs() < 0.02, "energy {ratio}");
            assert!(near < calm * 1.1, "variance {calm} -> {near}");
            (sum(&all), calm, aimed)
        };
        let (light, calm, bright) = compare(1.);
        let (_, _, dim) = compare(0.05);
        let ((bounced, wild), _) = shot(1., "nowhere");
        let ratio = bounced.iter().sum::<f64>() / light;
        assert!((ratio - 1.).abs() < 0.01, "energy {ratio} without aiming");
        assert!(calm < wild * 0.5, "aiming calms this street: {wild} -> {calm}");
        assert!(bright > 80 && dim < 48, "aimed in {bright}, then {dim} blocks");
    }

    /// Small lamps that are most of the light leave blotches without it.
    #[test]
    fn a_high_frame_aims_at_small_lamps() {
        let Ok(mut r) = Renderer::new(192, 128) else { return };
        if !r.has_hardware_rt() || !r.has_zero_copy_oidn() { return }
        r.whole_paths = true;
        let sampling = crate::gpu::AdaptiveConfig {
            min_samples: 8, max_samples: 8, relative_error: 0., absolute_error: 0., budget_ms: 0, fast_adaptive: false,
        };
        for (lamps, day, aims) in [(1., 1., true), (0.05, 4., false)] {
            let mut scene = street();
            scene.environment = (Vec3::splat(day), Vec3::splat(day));
            for lamp in &mut scene.materials[1..] { lamp.emission = lamp.emission * lamps; }
            r.set_scene(&scene, &scene.prepare());
            r.glow.forget = true;
            assert!(r.samples_glow_inline(0));
            r.trace_adaptive_variable(sampling, 3, 64, false, None).unwrap();
            assert_eq!(r.still_aim(), aims, "lamps {lamps}");
        }
    }

    /// Bounces still find a lamp that has become too dim to aim at.
    #[test]
    fn a_dimmed_lamp_keeps_its_light() {
        let Ok(mut r) = Renderer::new(96, 64) else { return };
        if !r.has_hardware_rt() || !r.has_zero_copy_oidn() { return }
        let light = |r: &mut Renderer| {
            let scene = street();
            r.set_scene(&scene, &scene.prepare());
            r.glow.bright.fill(0.);
            assert!(r.can_trace_opaque_native());
            let frames: Vec<_> = (0..64).map(|i| {
                r.seed_salt = i + 1;
                r.render_instant_cycles_texture(1, 3, Quality::Balanced, false).unwrap();
                r.radiance()
            }).collect();
            mean_and_noise(&frames).0.iter().sum::<f64>()
        };
        let before = light(&mut r);
        // Lists the lamps.
        let scene = street();
        r.set_scene(&scene, &scene.prepare());
        r.render_instant_cycles_texture(1, 3, Quality::Balanced, false).unwrap();
        let after = light(&mut r);
        assert!((after / before - 1.).abs() < 0.001, "light {before} -> {after}");
    }
}
