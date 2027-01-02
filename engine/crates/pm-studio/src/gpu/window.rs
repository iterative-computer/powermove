//! Video frames averaged with the ones on either side. See shaders/window.wgsl.
use super::*;

/// What a finished video frame keeps, beside its picture, for its neighbours.
pub struct FilmGuide {
    kept: wgpu::Buffer,
    size: (u32, u32),
    view: [[f32; 4]; 4],
    ortho: u32,
    traced: bool,
    /// Whether [`Renderer::show_traced`] has left its noise in it.
    shown: bool,
    worlds: Vec<[f32; 12]>,
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct GuideParams {
    dims: [u32; 4],
    view: [[f32; 4]; 4],
    /// How high the floor lies.
    ground: [f32; 4],
    backdrop: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct WindowParams {
    dims: [u32; 4],
    k: [f32; 4],
    backdrop: [f32; 4],
    views: [[[f32; 4]; 4]; 3],
}

/// The passes that make a [`FilmGuide`] and lay frames over each other.
pub(super) struct Window {
    guide: [wgpu::ComputePipeline; 2],
    /// What High shows of a frame, see traced.wgsl.
    show: [wgpu::ComputePipeline; 3],
    /// `lay`, `compare`, `gather`, `restore`, `weigh` and `calm`, in this order.
    passes: [wgpu::ComputePipeline; 6],
    /// Goes after `lay` for frames further off, a pair at a time.
    widen: wgpu::ComputePipeline,
    judge: wgpu::ComputePipeline,
    /// What the passes hand each other, for frames of this size.
    between: Option<([wgpu::Buffer; 3], (u32, u32))>,
}

/// Bytes a pixel of [`FilmGuide::kept`] and of the first buffer between the
/// passes, and a tile of the other two.
const KEPT: u64 = 12;
const LAID: u64 = 24;
const TILE_BYTES: u64 = 64;
const TILE: u32 = 4;

impl Window {
    fn new(device: &wgpu::Device) -> Self {
        let module = |label, source: std::borrow::Cow<'static, str>| {
            device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some(label), source: wgpu::ShaderSource::Wgsl(source) })
        };
        let pipeline = |module: &wgpu::ShaderModule, entry: &'static str| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: None,
                module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        // The first line of the guide's source has to stay the first.
        let guide = include_str!("../shaders/window-guide.wgsl").replacen(
            "enable wgpu_ray_query;", &format!("enable wgpu_ray_query;\n{DISPLAY_TONE_WGSL}"), 1);
        let guide = module("film guide", super::rays_for(device, guide.into()));
        let traced = module("traced film", format!("{DISPLAY_TONE_WGSL}\n{}", include_str!("../shaders/traced.wgsl")).into());
        let window = module("film window", include_str!("../shaders/window.wgsl").into());
        Self {
            guide: ["main", "traced"].map(|entry| pipeline(&guide, entry)),
            show: ["show", "keep_rest", "keep_noise"].map(|entry| pipeline(&traced, entry)),
            passes: ["lay", "compare", "gather", "restore", "weigh", "calm"].map(|entry| pipeline(&window, entry)),
            widen: pipeline(&window, "widen"),
            judge: pipeline(&window, "judge"),
            between: None,
        }
    }

    /// Keep the pipelines, but none of the memory a frame's size asks for.
    pub(super) fn rest(&mut self) {
        self.between = None;
    }

    fn between(&mut self, device: &wgpu::Device, size: (u32, u32)) -> [wgpu::Buffer; 3] {
        if self.between.as_ref().is_none_or(|(_, had)| *had != size) {
            self.between = None;
            let pixels = u64::from(size.0) * u64::from(size.1);
            let tiles = u64::from(size.0.div_ceil(TILE)) * u64::from(size.1.div_ceil(TILE));
            let buffers = [pixels * LAID, tiles * TILE_BYTES, tiles * TILE_BYTES].map(|size| {
                device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("film window"),
                    size,
                    usage: wgpu::BufferUsages::STORAGE,
                    mapped_at_creation: false,
                })
            });
            self.between = Some((buffers, size));
        }
        self.between.as_ref().unwrap().0.clone()
    }
}

fn pass(
    device: &wgpu::Device,
    enc: &mut wgpu::CommandEncoder,
    pipeline: &wgpu::ComputePipeline,
    bound: &[(u32, wgpu::BindingResource)],
    (w, h): (u32, u32),
) {
    let entries: Vec<_> =
        bound.iter().map(|(binding, resource)| wgpu::BindGroupEntry { binding: *binding, resource: resource.clone() }).collect();
    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("film window"),
        layout: &pipeline.get_bind_group_layout(0),
        entries: &entries,
    });
    let mut pass = enc.begin_compute_pass(&named_pass("studio film window"));
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, &group, &[]);
    pass.dispatch_workgroups(w.div_ceil(8), h.div_ceil(8), 1);
}

impl Renderer {
    /// The guide of the frame just rendered, once, if [`Self::centred`] was set
    /// and the frame could keep one.
    pub fn take_film_guide(&mut self) -> Option<FilmGuide> {
        // One that a failure left behind says nothing of use.
        self.film_guide.take().filter(|guide| guide.shown || !guide.traced)
    }

    /// Keep what this frame's neighbours need, while the denoised film is there.
    /// `floor`: 1 where partly covered pixels are finished with the floor behind
    /// them, 2 where the full ones beside them show the light they traced.
    pub(super) fn keep_film_guide(&mut self, denoised: &wgpu::Buffer, floor: u32) {
        self.keep_guide(false, floor, [&self.bgsum, &self.accum, denoised, &self.ebuf].map(Clone::clone));
    }

    /// The same for a frame that shows what its rays found, from the sums that
    /// they left. `floor`: whether bare pixels show one.
    pub(super) fn keep_traced_guide(&mut self, floor: bool) {
        self.keep_guide(true, u32::from(floor), [&self.gbuf, &self.accum, &self.bgsum, &self.ebuf].map(Clone::clone));
    }

    /// Put what the rays found where the denoiser leaves its picture, but for the
    /// grain. The guide of the frame says how much of that there is.
    pub(super) fn show_traced(&mut self, picture: &wgpu::Buffer) {
        // How far the denoiser is likely off what the pixels around one share, in
        // levels of the picture. On the studio floor, which it leaves alone, nothing
        // but the rays tells.
        let doubt: f32 = if self.on_studio_floor() { 1e6 } else { 0.5 };
        let window = self.window.get_or_insert_with(|| Window::new(&self.device));
        let Some(guide) = &mut self.film_guide else { return };
        guide.shown = true;
        let params = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("traced params"),
            contents: bytemuck::cast_slice(&[guide.size.0, guide.size.1, 0, doubt.to_bits()]),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let clean = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("denoised film"),
            size: picture.size(),
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut enc = self.device.create_command_encoder(&Default::default());
        enc.copy_buffer_to_buffer(picture, 0, &clean, 0, picture.size());
        let bound = [&params, &self.accum, picture, &clean, &self.ebuf, &guide.kept].map(|b| b.as_entire_binding());
        pass(&self.device, &mut enc, &window.show[0], &(0..).zip(bound).collect::<Vec<_>>(), guide.size);
        let bound = [(0, params.as_entire_binding()), (7, guide.kept.as_entire_binding())];
        pass(&self.device, &mut enc, &window.show[2], &bound, guide.size);
        self.queue.submit([enc.finish()]);
    }

    /// Beside a traced frame, what its picture of 8 bits has no room for.
    pub(super) fn keep_rest(&mut self) {
        let (Some(window), Some(guide)) = (&self.window, &self.film_guide) else { return };
        let params = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("traced params"),
            contents: bytemuck::cast_slice(&[guide.size.0, guide.size.1, 0, 0]),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let mut enc = self.device.create_command_encoder(&Default::default());
        let bound = [(0, params.as_entire_binding()), (6, self.packed.as_entire_binding()), (7, guide.kept.as_entire_binding())];
        pass(&self.device, &mut enc, &window.show[1], &bound, guide.size);
        self.queue.submit([enc.finish()]);
    }

    fn keep_guide(&mut self, traced: bool, floor: u32, film: [wgpu::Buffer; 4]) {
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
            contents: bytemuck::bytes_of(&GuideParams { dims: [size.0, size.1, floor, ortho], view, ground: [self.base.ground[3], self.exposure, 0., 0.], backdrop: self.base.backdrop }),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let kept = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("film guide"),
            size: u64::from(size.0) * u64::from(size.1) * KEPT,
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let mut bound = vec![(0, params.as_entire_binding())];
        bound.extend((1..).zip(film.iter().map(|b| b.as_entire_binding())));
        bound.extend([(5, kept.as_entire_binding()), (6, tlas.as_binding())]);
        if !traced {
            bound.push((7, self.gbuf.as_entire_binding()));
        }
        let mut enc = self.device.create_command_encoder(&Default::default());
        pass(&self.device, &mut enc, &window.guide[usize::from(traced)], &bound, size);
        self.queue.submit([enc.finish()]);
        self.film_guide = Some(FilmGuide { kept, size, view, ortho, traced, shown: false, worlds: self.current_instance_worlds.clone() });
    }

    /// `now` with the noise it does not share with the frames before and after
    /// it averaged out, and the fine detail they agree on put back. `None` when
    /// they cannot be laid over each other. With a frame on one side only, just
    /// the detail comes back. `further`: the frames before and after those, and
    /// so on, which take out more noise.
    pub fn lay_over(
        &mut self,
        now: (&wgpu::Texture, &FilmGuide),
        beside: [Option<(&wgpu::Texture, &FilmGuide)>; 2],
        further: &[[Option<(&wgpu::Texture, &FilmGuide)>; 2]],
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
                && guide.traced == now.1.traced
        };
        let beside = beside.map(|side| side.filter(|side| fits(*side)));
        if !fits(now) || beside.iter().all(Option::is_none) {
            return None;
        }
        // One side alone would trail, or run ahead.
        let further: Vec<_> = further
            .iter()
            .take_while(|_| beside.iter().all(Option::is_some))
            .map_while(|&[a, b]| Some([a.filter(|a| fits(*a))?, b.filter(|b| fits(*b))?]))
            .collect();
        let there = u32::from(beside[0].is_some()) | u32::from(beside[1].is_some()) << 1;
        // This frame fills the place of one that is not there, and is not read.
        let beside = beside.map(|side| side.unwrap_or(now));
        let window = self.window.get_or_insert_with(|| Window::new(&self.device));
        let eye = now.1.view[0];
        // Where the frames on either side saw things from, and how those moved.
        let placed = |beside: [(&wgpu::Texture, &FilmGuide); 2], there: u32, share: f32| {
            let mut moves = Vec::new();
            if beside.iter().any(|(_, guide)| guide.worlds != now.1.worlds) {
                for (_, guide) in beside {
                    moves.extend(guide.worlds.iter().zip(&now.1.worlds).map(|(there, here)| motion::motion_delta(there, here, eye)));
                }
            } else {
                moves.push([0.; 12]);
            }
            let params = WindowParams {
                dims: [w, h, u32::from(flip_y) | there << 1 | u32::from(now.1.traced) << 3 | u32::from(self.takes > 1) << 4, now.1.ortho],
                k: if now.1.traced {
                    [0.02, 1.5, 2., share]
                } else {
                    [0.25, 1.5 / 255., 2., share]
                },
                backdrop: [self.backdrop[0], self.backdrop[1], self.backdrop[2], 1.],
                views: [now.1.view, beside[0].1.view, beside[1].1.view],
            };
            let buffer = |label, contents: &[u8], usage| {
                self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some(label), contents, usage })
            };
            (
                buffer("film window params", bytemuck::bytes_of(&params), wgpu::BufferUsages::UNIFORM),
                buffer("film window moves", bytemuck::cast_slice(&moves), wgpu::BufferUsages::STORAGE),
            )
        };
        let (params, moves) = placed(beside, there, 2. / 3.);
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
        let [laid, tiles, around] = window.between(&self.device, (w, h));
        let texture = wgpu::BindingResource::TextureView;
        let all: [_; 12] = [
            params.as_entire_binding(), now.1.kept.as_entire_binding(),
            beside[0].1.kept.as_entire_binding(), beside[1].1.kept.as_entire_binding(), moves.as_entire_binding(),
            texture(&own), texture(&before), texture(&after), texture(&result_view),
            laid.as_entire_binding(), tiles.as_entire_binding(), around.as_entire_binding(),
        ];
        let tiled = (w.div_ceil(TILE), h.div_ceil(TILE));
        let uses: [(&[u32], _); 6] = [
            (&[0, 1, 2, 3, 4, 5, 6, 7, 9], (w, h)), (&[0, 9, 10], tiled), (&[0, 10, 11], tiled),
            (&[0, 9, 11], (w, h)), (&[0, 9], (w, h)), (&[0, 1, 8, 9], (w, h)),
        ];
        let mut enc = self.device.create_command_encoder(&Default::default());
        let judge = |enc: &mut wgpu::CommandEncoder, params: &wgpu::Buffer| {
            if now.1.traced {
                let bound = [(0, params.as_entire_binding()), (1, all[1].clone()), (5, all[5].clone()), (9, all[9].clone())];
                pass(&self.device, enc, &window.judge, &bound, (w, h));
            }
        };
        for (i, (pipeline, (used, size))) in window.passes.iter().zip(uses).enumerate() {
            // Nothing was taken out of a frame that shows what its rays found.
            if now.1.traced && (1..4).contains(&i) {
                continue;
            }
            let bound: Vec<_> = used.iter().map(|i| (*i, all[*i as usize].clone())).collect();
            pass(&self.device, &mut enc, pipeline, &bound, size);
            if i > 0 {
                continue;
            }
            judge(&mut enc, &params);
            for (pair, frames) in further.iter().zip((5u8..).step_by(2)) {
                let (params, moves) = placed(*pair, 3, 2. / f32::from(frames));
                let texture = wgpu::BindingResource::TextureView;
                let [before, after] = pair.map(|(picture, _)| picture.create_view(&Default::default()));
                let bound = [
                    (0, params.as_entire_binding()), (1, now.1.kept.as_entire_binding()),
                    (2, pair[0].1.kept.as_entire_binding()), (3, pair[1].1.kept.as_entire_binding()),
                    (4, moves.as_entire_binding()), (5, texture(&own)), (6, texture(&before)), (7, texture(&after)),
                    (9, laid.as_entire_binding()),
                ];
                pass(&self.device, &mut enc, &window.widen, &bound, (w, h));
                judge(&mut enc, &params);
            }
        }
        self.queue.submit([enc.finish()]);
        Some(result)
    }
}

#[cfg(any(test, feature = "yardstick"))]
impl Renderer {
    /// The rows of a picture as large as the frame, top row first.
    pub fn read_picture(&self, picture: &wgpu::Texture) -> Vec<u8> {
        let (w, h) = (picture.width(), picture.height());
        let row = (w * 4).next_multiple_of(256);
        let bytes = u64::from(row * h);
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: bytes,
            usage: wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut enc = self.device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            picture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(h) },
            },
            picture.size(),
        );
        self.queue.submit([enc.finish()]);
        let read = self.read_f32(&buffer, bytes as _);
        bytemuck::cast_slice::<f32, u8>(&read).chunks(row as usize).flat_map(|r| r[..(w * 4) as usize].to_vec()).collect()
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
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST,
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
        guide_with(r, x, distance, noise, |_, _| 0)
    }

    /// The same, with what the denoiser took out of each pixel, of 2046.
    fn guide_with(r: &Renderer, x: f32, distance: f32, noise: u32, taken: impl Fn(u32, u32) -> i32) -> FilmGuide {
        let kept: Vec<u32> = (0..W * H)
            .flat_map(|i| {
                let q = taken(i % W, i / W);
                // See detail_of() in window.wgsl: of 256 times a power of two.
                let part = (q / 2 & 511) as u32;
                let detail = if q == 0 { 0 } else { part | part << 9 | part << 18 | 13 << 27 };
                [distance.to_bits(), noise << 16, detail]
            })
            .collect();
        FilmGuide {
            kept: r.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: None,
                contents: bytemuck::cast_slice(&kept),
                usage: wgpu::BufferUsages::STORAGE,
            }),
            size: (W, H),
            view: [[x, 0., 0., 0.], [0., 0., -1., 0.], [1., 0., 0., W as f32 / 2.], [0., 1., 0., H as f32 / 2.]],
            ortho: 1,
            traced: false,
            shown: true,
            worlds: vec![],
        }
    }

    #[test]
    fn frames_average_only_within_their_noise_and_from_both_sides() {
        let mut r = Renderer::new(W, H).expect("GPU");
        let mut laid = |shades: [u8; 3], distance_before: f32, noise: u32| {
            let [before, now, after] = shades.map(|shade| picture(&r, |_, _| shade));
            let (a, b, c) = (guide(&r, 0., distance_before, noise), guide(&r, 0., 5., noise), guide(&r, 0., 5., noise));
            let out = r.lay_over((&now, &b), [Some((&before, &a)), Some((&after, &c))], &[], false).unwrap();
            i32::from(r.read_picture(&out)[((H / 2 * W + W / 2) * 4) as usize])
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
    fn two_frames_on_either_side_count_alike() {
        let mut r = Renderer::new(W, H).expect("GPU");
        let mut laid = |shades: [u8; 5], furthest: f32, noise: u32| {
            let pictures = shades.map(|shade| picture(&r, |_, _| shade));
            let guides = [furthest, 5., 5., 5., 5.].map(|distance| guide(&r, 0., distance, noise));
            let side = |k: usize| Some((&pictures[k], &guides[k]));
            let out = r.lay_over((&pictures[2], &guides[2]), [side(1), side(3)], &[[side(0), side(4)]], false).unwrap();
            i32::from(r.read_picture(&out)[((H / 2 * W + W / 2) * 4) as usize])
        };
        // The mean of five: 100 + (5 + 5 + 10 + 10) / 5.
        assert!((laid([110, 105, 100, 105, 110], 5., ONE) - 106).abs() <= 1);
        // Two that agree with this frame weigh against two that do not.
        assert!((laid([100, 105, 100, 105, 100], 5., ONE) - 102).abs() <= 1);
        // Light that slides past at an even pace stays where it is.
        assert_eq!(laid([80, 90, 100, 110, 120], 5., ONE), 100);
        // Further off it may no longer be the same thing. Then three count.
        assert!((laid([200, 105, 100, 105, 200], 5., HALF) - 103).abs() <= 1);
        assert!((laid([110, 105, 100, 105, 110], 9., ONE) - 103).abs() <= 1);
        assert_eq!(laid([110, 110, 100, 110, 110], 5., NONE), 100);
    }

    #[test]
    fn every_frame_of_a_long_window_counts_alike() {
        let mut r = Renderer::new(W, H).expect("GPU");
        let mut laid = |shades: [u8; 9], noise: u32| {
            let pictures = shades.map(|shade| picture(&r, |_, _| shade));
            let kept = guide(&r, 0., 5., noise);
            let pair = |k: usize| [4 - k, 4 + k].map(|at| Some((&pictures[at], &kept)));
            let out = r.lay_over((&pictures[4], &kept), pair(1), &[pair(2), pair(3), pair(4)], false).unwrap();
            i32::from(r.read_picture(&out)[((H / 2 * W + W / 2) * 4) as usize])
        };
        assert!((laid([118, 100, 100, 100, 100, 100, 100, 100, 118], ONE) - 104).abs() <= 1);
        assert!((laid([100, 100, 100, 118, 100, 118, 100, 100, 100], ONE) - 104).abs() <= 1);
        // Light that slides past at an even pace stays where it is.
        assert_eq!(laid([60, 70, 80, 90, 100, 110, 120, 130, 140], ONE), 100);
        // What only the nearer ones still show leaves no trace of the others.
        assert!((laid([250, 200, 106, 106, 100, 106, 106, 200, 250], HALF) - 105).abs() <= 1);
    }

    #[test]
    fn frames_follow_the_camera() {
        let mut r = Renderer::new(W, H).expect("GPU");
        // Stripes on the wall, seen from three places.
        let stripes = |moved: i32| move |x: u32, _: u32| if (x as i32 + moved).rem_euclid(6) < 3 { 90 } else { 160 };
        let [before, now, after] = [-2, 0, 2].map(|moved| picture(&r, stripes(moved)));
        let [a, b, c] = [-2., 0., 2.].map(|x| guide(&r, x, 5., ONE));
        for flip in [false, true] {
            let out = r.lay_over((&now, &b), [Some((&before, &a)), Some((&after, &c))], &[], flip).unwrap();
            let (out, now) = (r.read_picture(&out), r.read_picture(&now));
            assert!(out.iter().zip(&now).all(|(a, b)| a.abs_diff(*b) <= 1));
        }
        // Without the guides' cameras the stripes would run into each other.
        let still = guide(&r, 0., 5., FOUR);
        let out = r.lay_over((&now, &still), [Some((&before, &still)), Some((&after, &still))], &[], false).unwrap();
        assert_ne!(r.read_picture(&out), r.read_picture(&now));
    }

    #[test]
    fn detail_that_the_frames_agree_on_comes_back_and_noise_does_not() {
        let mut r = Renderer::new(W, H).expect("GPU");
        let grey = picture(&r, |_, _| 120);
        let detail = |x: i32| if x.rem_euclid(4) < 2 { 80 } else { -80 };
        let noise = |x: u32, y: u32, salt: u32| (crate::terrain::hash(x + y * W + salt * W * H) % 161) as i32 - 80;
        // The camera moves by a pixel or two, and the detail with it.
        let mut laid = |both: bool, of: &dyn Fn(u32, u32, u32, i32) -> i32| {
            let [before, now, after] = [-2, 0, 2]
                .map(|moved: i32| guide_with(&r, moved as f32, 5., ONE, |x, y| of(x, y, (moved + 2) as u32, x as i32 + moved)));
            let after = both.then_some(after);
            let out = r.lay_over((&grey, &now), [Some((&grey, &before)), after.as_ref().map(|after| (&grey, after))], &[], false).unwrap();
            r.read_picture(&out)
        };
        // How much of `detail` a picture shows, and what else.
        let shows = |out: &[u8]| {
            let inside = (0..W * H).filter(|i| (8..W - 8).contains(&(i % W)));
            let (mut along, mut all, mut n) = (0., 0., 0.);
            for i in inside {
                let change = f64::from(out[(i * 4) as usize]) - 120.;
                let wanted = f64::from(detail((i % W) as i32)) / 2046. * 255.;
                along += change * wanted / (wanted * wanted);
                all += change * change;
                n += 1.;
            }
            (along / n, (all / n).sqrt())
        };
        let (kept, _) = shows(&laid(true, &|_, _, _, x| detail(x)));
        assert!((0.9..1.1).contains(&kept), "{kept}");
        // At a cut there is a frame on one side only.
        let (kept, _) = shows(&laid(false, &|_, _, _, x| detail(x)));
        assert!((0.9..1.1).contains(&kept), "{kept}");
        let (kept, _) = shows(&laid(true, &|x, y, salt, at| detail(at) + noise(x, y, salt)));
        assert!((0.7..1.1).contains(&kept), "{kept}");
        // The mean of the three alone would leave 3.3.
        let (_, left) = shows(&laid(true, &|x, y, salt, _| noise(x, y, salt)));
        assert!(left < 1.2, "{left}");
    }

    #[test]
    fn light_that_every_frame_mostly_missed_is_no_detail() {
        let mut r = Renderer::new(W, H).expect("GPU");
        let grey = picture(&r, |_, _| 120);
        // A dim corner: one pixel in two hundred finds the light, another in every
        // frame, and all the others are darker than the denoiser rightly has them.
        let guides: [_; 3] = std::array::from_fn(|frame| {
            guide_with(&r, 0., 5., ONE, |x, y| {
                let luck = crate::terrain::hash(x + y * W + (frame as u32 + 7) * W * H);
                if luck % 200 == 0 { 500 } else { -40 - (luck / 200 % 9) as i32 }
            })
        });
        let side = |k: usize| Some((&grey, &guides[k]));
        let out = r.lay_over((&grey, &guides[1]), [side(0), side(2)], &[], false).unwrap();
        let out = r.read_picture(&out);
        let mean = (0..W * H).map(|i| f64::from(out[(i * 4) as usize])).sum::<f64>() / f64::from(W * H);
        assert!((mean - 120.).abs() < 0.5, "{mean}");
    }

    #[test]
    fn a_floor_keeps_still_while_things_move_over_it() {
        let mut r = Renderer::new(W, H).expect("GPU");
        let pictures = [106, 100, 106].map(|shade| picture(&r, |_, _| shade));
        let placed = |x: f32| vec![[1., 0., 0., x, 0., 1., 0., 0., 0., 0., 1., 0.]];
        let mut laid = |object: u32| {
            let guides = [-3., 0., 3.].map(|x| {
                let kept: Vec<u32> = (0..W * H).flat_map(|_| [5f32.to_bits(), object | ONE << 16, 0]).collect();
                let kept = r.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: None, contents: bytemuck::cast_slice(&kept), usage: wgpu::BufferUsages::STORAGE,
                });
                FilmGuide { kept, worlds: placed(x), ..guide(&r, 0., 5., ONE) }
            });
            let side = |k: usize| Some((&pictures[k], &guides[k]));
            let out = r.lay_over((&pictures[1], &guides[1]), [side(0), side(2)], &[], false).unwrap();
            i32::from(r.read_picture(&out)[((H / 2 * W + W / 2) * 4) as usize])
        };
        // Its shadow has noise too. See FLOOR in window-guide.wgsl.
        assert!((laid(0xfffe) - 104).abs() <= 1);
        // Where something else went that no one knows is not known either.
        assert_eq!(laid(0xffff), 100);
    }

    #[test]
    fn what_is_left_of_the_noise_goes_and_small_print_stays() {
        let mut r = Renderer::new(W, H).expect("GPU");
        // Strokes a pixel wide on a plain wall, the same in every frame.
        let print = |x: u32, y: u32| if x % 9 == 4 && y % 8 > 1 { 130 } else { 90 };
        let mut left = |noise: u32| {
            let pictures: [_; 9] = std::array::from_fn(|frame| {
                picture(&r, |x, y| {
                    let luck = crate::terrain::hash(x + y * W + frame as u32 * W * H) % (2 * noise + 1);
                    (print(x, y) + luck - noise) as u8
                })
            });
            let kept = guide(&r, 0., 5., FOUR);
            let pair = |k: usize| [4 - k, 4 + k].map(|at| Some((&pictures[at], &kept)));
            let out = r.lay_over((&pictures[4], &kept), pair(1), &[pair(2), pair(3), pair(4)], false).unwrap();
            let out = r.read_picture(&out);
            let off = |i: u32| f64::from(out[(i * 4) as usize]) - f64::from(print(i % W, i / W));
            let rms = |stroke: bool| {
                let of: Vec<_> = (0..W * H).filter(|i| (print(i % W, i / W) > 90) == stroke).map(off).collect();
                (of.iter().map(|d| d * d).sum::<f64>() / of.len() as f64).sqrt()
            };
            [rms(false), rms(true)]
        };
        // The mean of the nine alone leaves 2.
        let [wall, stroke] = left(10);
        assert!(wall < 1.1, "{wall}");
        assert!(stroke < 1.8, "{stroke}");
        assert_eq!(left(0), [0., 0.]);
    }

    /// A frame of whole paths with this much noise left, as traced.wgsl has it:
    /// what the pixels around share, and the most that each has by itself.
    fn traced_guide(r: &Renderer, left: [f32; 2]) -> FilmGuide {
        let [shared, single] = left.map(|noise| (noise.log2() * 16. + 128.).round() as u32);
        let kept: Vec<u32> = (0..W * H).flat_map(|_| [5f32.to_bits(), (shared | single << 8) << 16, 0]).collect();
        let kept = r.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: None, contents: bytemuck::cast_slice(&kept), usage: wgpu::BufferUsages::STORAGE,
        });
        FilmGuide { kept, traced: true, ..guide(r, 0., 5., ONE) }
    }

    #[test]
    fn a_lamp_mirrored_in_a_floor_is_not_smeared_as_the_camera_turns() {
        let mut r = Renderer::new(W, H).expect("GPU");
        let mut off = |slides: f32, noise: u32, left: [f32; 2]| {
            let shade = |x: u32, moved: f32| 60. + 160. * (-(x as f32 - 32. - moved).powi(2) / 50.).exp();
            let pictures: [_; 9] = std::array::from_fn(|frame| {
                picture(&r, |x, y| {
                    let luck = crate::terrain::hash(x + y * W + frame as u32 * W * H) % (2 * noise + 1);
                    (shade(x, (frame as f32 - 4.) * slides).round() as u32 + luck - noise) as u8
                })
            });
            let kept = traced_guide(&r, left);
            let pair = |k: usize| [4 - k, 4 + k].map(|at| Some((&pictures[at], &kept)));
            let out = r.lay_over((&pictures[4], &kept), pair(1), &[pair(2), pair(3), pair(4)], false).unwrap();
            let out = r.read_picture(&out);
            let sum: f32 = (0..W * H).map(|i| (f32::from(out[(i * 4) as usize]) - shade(i % W, 0.)).powi(2)).sum();
            (sum / (W * H) as f32).sqrt()
        };
        // The mean of the nine is off by 6. Its rays had far more noise than the
        // picture has left, which is no reason to take that for noise.
        let smeared = off(1., 0, [0.4, 5.]);
        assert!(smeared < 1., "{smeared}");
        // What stands still loses its noise, of 2 here, as before.
        let calm = off(0., 3, [0.2, 2.]);
        assert!(calm < 0.9, "{calm}");
    }

    #[test]
    fn a_layer_gets_no_detail_where_it_is_clear() {
        let mut r = Renderer::new(W, H).expect("GPU");
        let clear = picture(&r, |_, _| 0);
        let clear = {
            // The right half shows another layer of the scene.
            let rows = r.read_picture(&clear);
            let bytes: Vec<u8> = rows
                .chunks(4)
                .zip(0..)
                .flat_map(|(_, i)| if i % W < W / 2 { [120, 120, 120, 255] } else { [0; 4] })
                .collect();
            r.queue.write_texture(
                clear.as_image_copy(), &bytes,
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(W * 4), rows_per_image: Some(H) },
                clear.size(),
            );
            clear
        };
        let kept = guide_with(&r, 0., 5., ONE, |x, _| if x % 2 == 0 { 80 } else { -80 });
        let there = Some((&clear, &kept));
        let out = r.lay_over((&clear, &kept), [there; 2], &[], false).unwrap();
        let out = r.read_picture(&out);
        let at = |x: u32| out[((H / 2 * W + x) * 4) as usize];
        assert_eq!([at(10), at(11)], [130, 110]);
        assert_eq!([at(W - 10), at(W - 11)], [0, 0]);
    }
}
