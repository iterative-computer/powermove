//! How many rays a video frame is worth.
//!
//! A phone on a white floor is clean after a few rays a pixel, but for its
//! edges, and those get a second look (refine.wgsl). A room lit by what its walls
//! pass on is noisy everywhere. The denoiser turns that into soft blotches and
//! blurred edges, and a second look at some tiles cannot pay for it. So measure
//! how much of the frame the first rays left noisy, and give all of it as many
//! more as it takes to come out like the others.
use super::Renderer;

/// The doubt, squared, that makes a block of pixels a noisy one after [`FIRST`]
/// rays, in the units of `trace_pixel`.
const NOISY: f32 = (6. / 255.) * (6. / 255.);
/// Rays of the first look that is meant for. A finer preset starts with more.
const FIRST: f32 = 4.;
/// The part of a frame that may be noisy before all of it gets more rays, and the
/// part from which it gets the most.
const SOME: f32 = 0.2;
const ALL: f32 = 0.9;
/// The same with hair in the scene. No denoiser can tell strands thinner than a
/// pixel from noise.
const ALL_HAIR: f32 = 0.75;
const MOST_HAIR: u32 = 12;
/// Most rays a frame gets, times its first ones. With them a room is as clean
/// as Cycles leaves it after 128 samples or more. Half as many again take a third
/// longer, for a twelfth less noise.
const MOST: u32 = 8;
/// The most in a frame larger than this. It has more pixels in the same place
/// for the denoiser to go by, and takes that much longer.
const MOST_LARGE: u32 = 4;
pub(super) const LARGE: u32 = 2560 * 1440;
/// The most with glass in the scene, whose rays take the longest. After four times
/// the first ones the picture hardly gets any closer to a slow render.
const MOST_GLASS: u32 = 4;
/// The most in a frame of a video, which is averaged with four on either side
/// (window.wgsl). They bring as many rays each, and the denoiser errs differently
/// in every one: four times as many rays come out no closer to a slow render. And
/// in a Fast still, which is taken once and has to be quick.
const MOST_VIDEO: u32 = 2;

pub(super) struct Pass {
    pipeline: wgpu::ComputePipeline,
    dims: wgpu::Buffer,
    answer: wgpu::Buffer,
    readback: wgpu::Buffer,
}

/// Rays to add to `first` ones that left this part of the frame noisy, where it is
/// more than `some`. It gets up to `most` times as many in all, from `all` on. No more
/// than `limit` times, which leaves less noisy frames what they get without one.
fn missing(first: u32, noisy: f32, some: f32, all: f32, most: u32, limit: u32) -> u32 {
    let share = (most as f32).powf(((noisy - some) / (all - some)).clamp(0., 1.));
    ((share.min(limit as f32) - 1.) * first as f32 / 4.).round() as u32 * 4
}

/// The part of a frame that is noisy in a room lit by what its walls pass on.
const BOUNCED: f32 = 0.95;
/// How many times smaller, either way, the picture is that tells.
const GLANCE: u32 = 4;

impl Renderer {
    /// Whether lamps light the scene, and nearly all of the picture has its light
    /// from what walls pass on. Then whole paths get a still further in less time
    /// than the few rays of Fast and a second look at nearly everything. Lamps that
    /// are glowing meshes are found far better by those few. Takes a small picture,
    /// for a sixteenth of the time of a first look.
    pub fn lit_by_bounces(&mut self, sample_scale: u32, bounces: u32, cancelled: Option<&dyn Fn() -> bool>) -> bool {
        if self.light_count == 0 || self.on_studio_floor() || !self.refine || !self.uses_hardware_rt()
            || self.effective_scene_caps() & super::CAP_VOLUMES != 0 || self.width.min(self.height) < 64 * GLANCE { return false; }
        let size = (self.width, self.height);
        let modes = (self.live, self.instant_neural, self.instant_cycles, self.whole_paths);
        (self.width, self.height) = (size.0 / GLANCE, size.1 / GLANCE);
        (self.live, self.instant_neural, self.instant_cycles, self.whole_paths) = (false, false, true, false);
        self.note_doubt = true;
        self.noisy_part = 0.;
        self.trace_impl(sample_scale.max(1), bounces, true, 64, 0, 0, &|| cancelled.is_some_and(|c| c()), true, None);
        (self.width, self.height) = size;
        (self.live, self.instant_neural, self.instant_cycles, self.whole_paths) = modes;
        self.refine_noted = None;
        self.doubt_in_film = false;
        self.noisy_shot = false;
        self.more_rays = 0;
        self.film_reset = true;
        self.noisy_part >= BOUNCED
    }

    /// Rays each of a frame's `moments` still lacks after `first` ones. Those of
    /// one moment must be submitted and have noted their doubt. Waits for them.
    pub(super) fn missing_rays(&mut self, first: u32, moments: u32) -> u32 {
        // Each of the moments has seen only its own rays.
        let limit = NOISY * FIRST / first as f32 * moments as f32;
        let device = &self.device;
        let pass = self.frame_doubt.get_or_insert_with(|| Pass::new(device));
        self.queue.write_buffer(&pass.dims, 0, bytemuck::cast_slice(&[self.width, self.height, limit.to_bits(), 0]));
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("frame doubt"),
            layout: &pass.pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: pass.dims.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: self.accum.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 2, resource: pass.answer.as_entire_binding() },
            ],
        });
        let mut enc = device.create_command_encoder(&Default::default());
        enc.clear_buffer(&pass.answer, 0, None);
        {
            let mut compute = enc.begin_compute_pass(&super::named_pass("studio frame doubt"));
            compute.set_pipeline(&pass.pipeline);
            compute.set_bind_group(0, &group, &[]);
            compute.dispatch_workgroups(self.width.div_ceil(128), self.height.div_ceil(128), 1);
        }
        enc.copy_buffer_to_buffer(&pass.answer, 0, &pass.readback, 0, 8);
        self.queue.submit([enc.finish()]);
        pass.readback.slice(..).map_async(wgpu::MapMode::Read, |_| {});
        self.wait();
        let pass = self.frame_doubt.as_ref().unwrap();
        // Without an answer, leave the frame as it is.
        let Ok(data) = pass.readback.slice(..).get_mapped_range() else { return 0 };
        let [noisy, blocks] = [0, 1].map(|i| bytemuck::cast_slice::<u8, u32>(&data)[i] as f32);
        drop(data);
        pass.readback.unmap();
        let (all, most) = if self.scene_caps2 & super::SPEC2_HAIR != 0 { (ALL_HAIR, MOST_HAIR) } else { (ALL, MOST) };
        let most = if self.width * self.height > LARGE { MOST_LARGE } else { most };
        let limit = if self.scene_caps & super::SPEC_TRANSMISSION != 0 { MOST_GLASS } else { most };
        let limit = match self.takes {
            // A large one has fewer beside it.
            0 | 1 if self.centred && self.width * self.height <= LARGE => limit.min(MOST_VIDEO),
            // Pictures averaged later share the rays of one.
            takes => limit.div_ceil(takes.max(1)),
        };
        self.noisy_part = noisy / blocks.max(1.);
        missing(first, self.noisy_part, SOME, all, most, limit)
    }
}

impl Pass {
    fn new(device: &wgpu::Device) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("frame-doubt.wgsl"),
            source: wgpu::ShaderSource::Wgsl(include_str!("../shaders/frame-doubt.wgsl").into()),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("frame doubt"),
            layout: None,
            module: &module,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        });
        let buffer = |label, size, usage| device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label), size, usage, mapped_at_creation: false,
        });
        use wgpu::BufferUsages as U;
        Self {
            pipeline,
            dims: buffer("frame doubt size", 16, U::UNIFORM | U::COPY_DST),
            answer: buffer("frame doubt answer", 8, U::STORAGE | U::COPY_DST | U::COPY_SRC),
            readback: buffer("frame doubt readback", 8, U::MAP_READ | U::COPY_DST),
        }
    }
}

#[cfg(all(test, feature = "oidn", target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn a_noisy_frame_gets_more_rays_and_a_clean_one_none() {
        // A laptop, lamps out of focus, a glass ball, then rooms.
        for (noisy, first, want) in [(0., 4, 0), (0.11, 4, 0), (0.39, 4, 4), (0.74, 4, 16), (0.91, 4, 28), (1., 4, 28), (1., 8, 56)] {
            assert_eq!(missing(first, noisy, SOME, ALL, MOST, MOST), want, "{noisy} after {first}");
        }
        assert_eq!(missing(4, 1., SOME, ALL, MOST_LARGE, MOST_LARGE), 12);
        // Glass changes nothing until a frame is very noisy.
        assert_eq!(missing(4, 0.39, SOME, ALL, MOST, MOST_GLASS), 4);
        assert_eq!(missing(4, 1., SOME, ALL, MOST, MOST_GLASS), 12);
        assert_eq!(missing(4, 0.76, SOME, ALL_HAIR, MOST_HAIR, MOST_HAIR), 44);
    }

    fn traced(name: &str) -> Option<Renderer> {
        let mut r = Renderer::new(512, 288).ok()?;
        if !r.has_hardware_rt() || !r.has_zero_copy_oidn() { return None }
        let scene = crate::corpus::scene(name).unwrap();
        r.set_scene(&scene, &scene.prepare());
        Some(r)
    }

    #[test]
    fn a_small_picture_tells_a_room_from_an_open_place() {
        for (name, room) in [("interior", true), ("glass", false)] {
            let Some(mut r) = traced(name) else { return };
            assert_eq!(r.lit_by_bounces(4, 8, None), room, "{name}: {}", r.noisy_part);
            // High asks the same way. And leaves the picture as it was asked for.
            r.whole_paths = true;
            assert_eq!(r.lit_by_bounces(4, 8, None), room, "{name} in High: {}", r.noisy_part);
            assert!(r.whole_paths);
            assert_eq!(r.size(), (512, 288));
        }
    }

    #[test]
    fn rays_are_shared_by_what_pixels_ask_for() {
        use crate::gpu::{extra_rays, fit_rays};
        // All want more than 32, half more than 64, a tenth more than 128.
        let more = [1., 0.5, 0.1, 0.];
        let all = extra_rays(&more, 32, 4096, 1.);
        assert_eq!(fit_rays(&more, 32, 4096, all), 1.);
        let half = fit_rays(&more, 32, 4096, all / 2.);
        assert!(half < 1. && (extra_rays(&more, 32, 4096, f64::from(half)) - all / 2.).abs() < 0.1);
        assert_eq!(extra_rays(&more, 32, 4096, f64::from(fit_rays(&more, 32, 4096, 0.))), 0.);
    }

    /// In a room every pixel would ask for the most rays there are.
    #[test]
    fn a_high_frame_keeps_to_its_rays() {
        let Some(mut r) = traced("interior") else { return };
        r.whole_paths = true;
        let sampling = crate::gpu::AdaptiveConfig {
            min_samples: 8, max_samples: 1024, relative_error: 0., absolute_error: 0., budget_ms: 0, fast_adaptive: false,
        };
        for most in [24f32, 48.] {
            r.rays_mean = most;
            let (_, _, mean, _) = r.trace_adaptive_variable(sampling, 8, 64, false, None).unwrap();
            assert!(mean > 0.6 * f64::from(most) && mean < 1.1 * f64::from(most), "{mean} of {most}");
        }
        // One that asks for less than may be had for free gets it all, in all takes.
        (r.rays_mean, r.one_if_held) = (24., true);
        for (free, takes) in [(1e6, 3), (0., 1)] {
            (r.rays_free, r.takes) = (free, 3);
            let (_, _, mean, _) = r.trace_adaptive_variable(sampling, 8, 64, false, None).unwrap();
            assert_eq!(r.takes, takes);
            assert_eq!(mean > 100., takes == 3, "{mean} with {free} free");
        }
        r.takes = 1;
        // A frame of a video with motion blur, taken next, has its own rays.
        assert!(r.rays_share < 1.);
        r.moment = Some((0, 4));
        r.trace_adaptive_variable(sampling, 8, 64, false, None).unwrap();
        assert_eq!(r.rays_share, 1.);
    }
}
