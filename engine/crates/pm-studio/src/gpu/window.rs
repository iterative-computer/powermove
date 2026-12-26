//! Video frames averaged with the ones on either side. See shaders/window.wgsl.
use super::*;

/// What a finished video frame keeps, beside its picture, for its neighbours.
pub struct FilmGuide {
    kept: wgpu::Buffer,
    size: (u32, u32),
    view: [[f32; 4]; 4],
    ortho: u32,
    worlds: Vec<[f32; 12]>,
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct GuideParams {
    dims: [u32; 4],
    view: [[f32; 4]; 4],
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct WindowParams {
    dims: [u32; 4],
    k: [f32; 4],
    views: [[[f32; 4]; 4]; 3],
}

/// The passes that make a [`FilmGuide`] and lay three frames over each other.
pub(super) struct Window {
    guide: wgpu::ComputePipeline,
    lay: wgpu::ComputePipeline,
}

impl Window {
    fn new(device: &wgpu::Device) -> Self {
        let pipeline = |label, source: &'static str| {
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some(label),
                source: wgpu::ShaderSource::Wgsl(source.into()),
            });
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(label),
                layout: None,
                module: &module,
                entry_point: Some("main"),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        Self {
            guide: pipeline("film guide", include_str!("../shaders/window-guide.wgsl")),
            lay: pipeline("film window", include_str!("../shaders/window.wgsl")),
        }
    }
}

fn pass(device: &wgpu::Device, queue: &wgpu::Queue, pipeline: &wgpu::ComputePipeline, bound: &[wgpu::BindingResource], (w, h): (u32, u32)) {
    let entries: Vec<_> = bound
        .iter()
        .enumerate()
        .map(|(i, resource)| wgpu::BindGroupEntry { binding: i as u32, resource: resource.clone() })
        .collect();
    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("film window"),
        layout: &pipeline.get_bind_group_layout(0),
        entries: &entries,
    });
    let mut enc = device.create_command_encoder(&Default::default());
    {
        let mut pass = enc.begin_compute_pass(&Default::default());
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.dispatch_workgroups(w.div_ceil(8), h.div_ceil(8), 1);
    }
    queue.submit([enc.finish()]);
}

impl Renderer {
    /// The guide of the frame just rendered, once, if [`Self::centred`] was set
    /// and the frame could keep one.
    pub fn take_film_guide(&mut self) -> Option<FilmGuide> {
        self.film_guide.take()
    }

    /// Keep what this frame's neighbours need, while the denoised film is there.
    pub(super) fn keep_film_guide(&mut self, denoised: &wgpu::Buffer) {
        self.film_guide = None;
        let Some(tlas) = self.rt.as_ref().filter(|rt| rt.group.is_some()).and_then(|rt| rt.tlas.as_ref()) else { return };
        if !self.hardware_rt {
            return;
        }
        let window = self.window.get_or_insert_with(|| Window::new(&self.device));
        let size = (self.width, self.height);
        let view = [self.base.cam_pos, self.base.cam_fwd, self.base.cam_right, self.base.cam_up];
        let ortho = self.base.opts[3] & 1;
        let params = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("film guide params"),
            contents: bytemuck::bytes_of(&GuideParams { dims: [size.0, size.1, 0, ortho], view }),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let kept = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("film guide"),
            size: u64::from(size.0) * u64::from(size.1) * 8,
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let bound = [
            params.as_entire_binding(), self.bgsum.as_entire_binding(), self.accum.as_entire_binding(),
            denoised.as_entire_binding(), self.ebuf.as_entire_binding(), kept.as_entire_binding(), tlas.as_binding(),
        ];
        pass(&self.device, &self.queue, &window.guide, &bound, size);
        self.film_guide = Some(FilmGuide { kept, size, view, ortho, worlds: self.current_instance_worlds.clone() });
    }

    /// `now` with the noise it does not share with the frames before and after
    /// it averaged out, or `None` when they cannot be laid over each other.
    pub fn lay_over(
        &mut self,
        now: (&wgpu::Texture, &FilmGuide),
        beside: [(&wgpu::Texture, &FilmGuide); 2],
        flip_y: bool,
    ) -> Option<wgpu::Texture> {
        let (w, h) = now.1.size;
        let fits = |(picture, guide): (&wgpu::Texture, &FilmGuide)| {
            guide.size == (w, h)
                && picture.width() >= w
                && picture.height() >= h
                && picture.size() == now.0.size()
                && picture.format() == wgpu::TextureFormat::Rgba8Unorm
                && guide.worlds.len() == now.1.worlds.len()
                && guide.ortho == now.1.ortho
        };
        if !fits(now) || !beside.iter().all(|b| fits(*b)) {
            return None;
        }
        let window = self.window.get_or_insert_with(|| Window::new(&self.device));
        let eye = now.1.view[0];
        let mut moves = Vec::new();
        if beside.iter().any(|(_, guide)| guide.worlds != now.1.worlds) {
            for (_, guide) in beside {
                moves.extend(guide.worlds.iter().zip(&now.1.worlds).map(|(there, here)| motion::motion_delta(there, here, eye)));
            }
        } else {
            moves.push([0.; 12]);
        }
        let tuning = |name: &str, default: f32| std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(default);
        let params = WindowParams {
            dims: [w, h, u32::from(flip_y), now.1.ortho],
            k: [tuning("STUDIO_WINDOW_BAND", 0.25), tuning("STUDIO_WINDOW_LEAST", 1.5 / 255.), 0., 0.],
            views: [now.1.view, beside[0].1.view, beside[1].1.view],
        };
        let buffer = |label, contents: &[u8], usage| {
            self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some(label), contents, usage })
        };
        let params = buffer("film window params", bytemuck::bytes_of(&params), wgpu::BufferUsages::UNIFORM);
        let moves = buffer("film window moves", bytemuck::cast_slice(&moves), wgpu::BufferUsages::STORAGE);
        let result = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("film window"),
            size: now.0.size(),
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::STORAGE_BINDING
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let [own, before, after, result_view] = [now.0, beside[0].0, beside[1].0, &result].map(|t| t.create_view(&Default::default()));
        let bound = [
            params.as_entire_binding(), now.1.kept.as_entire_binding(),
            beside[0].1.kept.as_entire_binding(), beside[1].1.kept.as_entire_binding(), moves.as_entire_binding(),
            wgpu::BindingResource::TextureView(&own), wgpu::BindingResource::TextureView(&before),
            wgpu::BindingResource::TextureView(&after), wgpu::BindingResource::TextureView(&result_view),
        ];
        pass(&self.device, &self.queue, &window.lay, &bound, (w, h));
        Some(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: u32 = 64;
    const H: u32 = 16;

    fn picture(r: &Renderer, color: impl Fn(u32, u32) -> u8) -> wgpu::Texture {
        let bytes: Vec<u8> = (0..W * H).flat_map(|i| [color(i % W, i / W); 3].into_iter().chain([255])).collect();
        r.device.create_texture_with_data(
            &r.queue,
            &wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d { width: W, height: H, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            &bytes,
        )
    }

    // As half floats.
    const NONE: u32 = 0;
    const HALF: u32 = 0x3800;
    const ONE: u32 = 0x3c00;
    const FOUR: u32 = 0x4400;

    /// A wall `distance` from an orthographic camera at `x`. A pixel is one wide.
    fn guide(r: &Renderer, x: f32, distance: f32, noise: u32) -> FilmGuide {
        let kept = [distance.to_bits(), noise << 16].repeat((W * H) as usize);
        FilmGuide {
            kept: r.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: None,
                contents: bytemuck::cast_slice(&kept),
                usage: wgpu::BufferUsages::STORAGE,
            }),
            size: (W, H),
            view: [[x, 0., 0., 0.], [0., 0., -1., 0.], [1., 0., 0., W as f32 / 2.], [0., 1., 0., H as f32 / 2.]],
            ortho: 1,
            worlds: vec![],
        }
    }

    fn read(r: &Renderer, picture: &wgpu::Texture) -> Vec<u8> {
        let bytes = u64::from(W * H * 4);
        let buffer = r.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: bytes,
            usage: wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut enc = r.device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            picture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(W * 4), rows_per_image: Some(H) },
            },
            picture.size(),
        );
        r.queue.submit([enc.finish()]);
        bytemuck::cast_slice(&r.read_f32(&buffer, bytes as _)).to_vec()
    }

    #[test]
    fn frames_average_only_within_their_noise_and_from_both_sides() {
        let mut r = Renderer::new(W, H).expect("GPU");
        let mut laid = |shades: [u8; 3], distance_before: f32, noise: u32| {
            let [before, now, after] = shades.map(|shade| picture(&r, |_, _| shade));
            let (a, b, c) = (guide(&r, 0., distance_before, noise), guide(&r, 0., 5., noise), guide(&r, 0., 5., noise));
            let out = r.lay_over((&now, &b), [(&before, &a), (&after, &c)], false).unwrap();
            i32::from(read(&r, &out)[((H / 2 * W + W / 2) * 4) as usize])
        };
        // Noise on both sides is averaged, and light that slides past is not.
        assert!((laid([106, 100, 106], 5., ONE) - 104).abs() <= 1);
        assert_eq!(laid([106, 100, 94], 5., ONE), 100);
        // A change larger than the noise is one, and leaves no trace.
        assert_eq!(laid([200, 100, 200], 5., HALF), 100);
        assert_eq!(laid([110, 100, 110], 5., NONE), 100);
        // What one side does not show cannot be averaged.
        assert_eq!(laid([106, 100, 106], 9., ONE), 100);
    }

    #[test]
    fn frames_follow_the_camera() {
        let mut r = Renderer::new(W, H).expect("GPU");
        // Stripes on the wall, seen from three places.
        let stripes = |moved: i32| move |x: u32, _: u32| if (x as i32 + moved).rem_euclid(6) < 3 { 90 } else { 160 };
        let [before, now, after] = [-2, 0, 2].map(|moved| picture(&r, stripes(moved)));
        let [a, b, c] = [-2., 0., 2.].map(|x| guide(&r, x, 5., ONE));
        for flip in [false, true] {
            let out = r.lay_over((&now, &b), [(&before, &a), (&after, &c)], flip).unwrap();
            let (out, now) = (read(&r, &out), read(&r, &now));
            assert!(out.iter().zip(&now).all(|(a, b)| a.abs_diff(*b) <= 1));
        }
        // Without the guides' cameras the stripes would run into each other.
        let still = guide(&r, 0., 5., FOUR);
        let out = r.lay_over((&now, &still), [(&before, &still), (&after, &still)], false).unwrap();
        assert_ne!(read(&r, &out), read(&r, &now));
    }
}
