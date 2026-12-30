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
/// in every one: four times as many rays come out no closer to a slow render.
const MOST_VIDEO: u32 = 2;

/// A quick render lets the denoiser smooth what is left, but for a frame noisy
/// nearly everywhere. A dim room without these comes out blotchy.
const SOME_QUICK: f32 = 0.8;
const MOST_QUICK: u32 = 3;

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

impl Renderer {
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
            0 | 1 if self.centred && !self.quick && self.width * self.height <= LARGE => limit.min(MOST_VIDEO),
            // Pictures averaged later share the rays of one.
            takes => limit.div_ceil(takes.max(1)),
        };
        let noisy = noisy / blocks.max(1.);
        if self.quick {
            return missing(first, noisy, SOME_QUICK, ALL, MOST_QUICK, limit);
        }
        missing(first, noisy, SOME, all, most, limit)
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

#[cfg(test)]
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
        // A quick render helps out rooms alone.
        for (noisy, want) in [(0.11, 0), (0.76, 0), (0.92, 8), (1., 8)] {
            assert_eq!(missing(4, noisy, SOME_QUICK, ALL, MOST_QUICK, MOST), want, "{noisy}");
        }
    }
}
