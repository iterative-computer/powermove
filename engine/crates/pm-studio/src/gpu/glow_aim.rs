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

/// `P.caustic.w` in trace.wgsl: measure, and split the frame.
const MEASURE: u32 = 2;
const SPLIT: u32 = 4;

#[derive(Default)]
pub(super) struct Aim {
    pass: Option<([wgpu::ComputePipeline; 2], wgpu::BindGroupLayout, wgpu::Buffer)>,
    /// Between begin and finish, so stills never inherit a guess.
    active: bool,
    /// Frames measured since the shot began, and at which size.
    age: u32,
    size: (u32, u32),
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
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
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
