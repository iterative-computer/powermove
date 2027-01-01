//! Puts back the fine relief of a surface that the denoiser takes for noise.
//! `relief.wgsl` works out what the relief does to the light, and
//! `surface-grain.wgsl` adds what the denoised picture lacks of it.
use super::*;

pub(super) struct SurfaceGrain {
    light_src: (wgpu::ShaderModule, wgpu::PipelineLayout),
    /// For the scene's features and a kind of relief: 0 grooves, 1 maps.
    light: std::collections::HashMap<(Option<u32>, usize), wgpu::ComputePipeline>,
    layout: wgpu::BindGroupLayout,
    /// `sift` and `restore`, in this order.
    passes: [wgpu::ComputePipeline; 2],
    params: wgpu::Buffer,
    /// 16 bytes a pixel, for frames of this size and these kinds of relief.
    relief: Option<(wgpu::Buffer, (u32, u32), [bool; 2])>,
}

impl SurfaceGrain {
    fn new(r: &Renderer) -> Self {
        let device = &r.device;
        let module = super::own_kernel(device, wgpu::ShaderModuleDescriptor {
            label: Some("relief"),
            source: wgpu::ShaderSource::Wgsl(format!("{}\n{}", rt_source(), include_str!("../shaders/relief.wgsl")).into()),
        });
        let light_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("relief"),
            bind_group_layouts: &[Some(&r.trace_layout), Some(&r.rt.as_ref().unwrap().layout), Some(&r.aov_layout)],
            immediate_size: 0,
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("surface grain"),
            entries: &[uniform(0), storage(1, false), storage(2, false)],
        });
        let grain = super::own_kernel(device, wgpu::ShaderModuleDescriptor {
            label: Some("surface-grain"),
            source: wgpu::ShaderSource::Wgsl(include_str!("../shaders/surface-grain.wgsl").into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("surface grain"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let passes = ["sift", "restore"].map(|entry| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("surface grain"),
                layout: Some(&pipeline_layout),
                module: &grain,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        });
        let params = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("surface grain"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self { light_src: (module, light_layout), light: Default::default(), layout, passes, params, relief: None }
    }
}

impl Renderer {
    /// Whether the scene can have grooves in its meshes, and relief in its maps.
    /// Only imported models have grooves as fine as a pixel.
    fn relief_kinds(&self) -> [bool; 2] {
        let able = self.uses_hardware_rt()
            && self.light_count > 0
            && std::env::var_os("STUDIO_NO_SURFACE_GRAIN").is_none();
        let maps = self.scene_caps & (SPEC_IMPORTED_NORMALS | SPEC_LEGACY_MAPS | CAP_PROCEDURAL) != 0
            || self.scene_caps2 & SPEC2_BEAD_BLAST != 0;
        [able && self.imported_models, able && maps]
    }

    /// Light the relief of the current scene: moment `index`, from 0, of about
    /// `moments` in this frame's exposure. Call it after a trace.
    pub(super) fn light_relief(&mut self, index: u32, moments: u32) {
        let kinds = self.relief_kinds();
        if kinds == [false; 2] {
            return;
        }
        let mut grain = self.grain.take().unwrap_or_else(|| SurfaceGrain::new(self));
        let size = (self.width, self.height);
        if grain.relief.as_ref().is_none_or(|(_, had, of)| (*had, *of) != (size, kinds)) {
            grain.relief = None;
            let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("relief"),
                size: u64::from(size.0) * u64::from(size.1) * 16,
                usage: wgpu::BufferUsages::STORAGE,
                mapped_at_creation: false,
            });
            grain.relief = Some((buffer, size, kinds));
        }
        let mask = self.specialized_cap_mask(false);
        let (module, layout) = &grain.light_src;
        if grain.light.len() >= 16 {
            grain.light.clear();
        }
        let kinds = [0, 1].into_iter().filter(|kind| kinds[*kind]);
        for kind in kinds.clone() {
            grain.light.entry((mask, kind)).or_insert_with(|| {
                let constants = [
                    ("trace_mode", 0.0),
                    ("cap_mask", f64::from(mask.unwrap_or(u32::MAX))),
                    ("grooves", if kind == 0 { 1.0 } else { 0.0 }),
                ];
                self.device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some("relief"),
                    layout: Some(layout),
                    module,
                    entry_point: Some("light_relief"),
                    compilation_options: wgpu::PipelineCompilationOptions { constants: &constants, ..Default::default() },
                    cache: None,
                })
            });
        }
        let mut p = self.base;
        p.dims = [size.0, size.1, index, moments];
        p.ambient[3] = 0.;
        p.opts = [0, (self.base.opts[1] & 1) | self.effective_scene_caps(), self.instance_count, self.base.opts[3]];
        p.counts = [self.light_count, 0, 1, 0];
        self.queue.write_buffer(&self.params, 0, bytemuck::bytes_of(&p));
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("relief"),
            layout: &self.aov_layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: grain.relief.as_ref().unwrap().0.as_entire_binding() }],
        });
        let trace_group = self.trace_group().clone();
        let mut enc = self.device.create_command_encoder(&Default::default());
        for kind in kinds {
            let mut pass = enc.begin_compute_pass(&named_pass(["studio grooves", "studio relief"][kind]));
            pass.set_pipeline(&grain.light[&(mask, kind)]);
            pass.set_bind_group(0, &trace_group, &[]);
            pass.set_bind_group(1, self.rt.as_ref().unwrap().group.as_ref(), &[]);
            pass.set_bind_group(2, &group, &[]);
            pass.dispatch_workgroups(size.0.div_ceil(8), size.1.div_ceil(8), 1);
        }
        self.queue.submit([enc.finish()]);
        self.grain = Some(grain);
    }

    /// Add what a denoised picture lacks of the relief last lit. `exposure` is
    /// what the picture was multiplied by.
    pub(super) fn restore_relief(&self, picture: &wgpu::Buffer, exposure: f32) {
        let Some(grain) = self.grain.as_ref().filter(|_| self.relief_kinds() != [false; 2]) else { return };
        let Some((relief, (w, h), _)) = &grain.relief else { return };
        self.queue.write_buffer(&grain.params, 0, bytemuck::cast_slice(&[*w, *h, exposure.to_bits(), 0]));
        let entries = std::array::from_fn::<_, 3, _>(|i| wgpu::BindGroupEntry {
            binding: i as u32,
            resource: [&grain.params, picture, relief][i].as_entire_binding(),
        });
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("surface grain"),
            layout: &grain.layout,
            entries: &entries,
        });
        let mut enc = self.device.create_command_encoder(&Default::default());
        for pipeline in &grain.passes {
            let mut pass = enc.begin_compute_pass(&named_pass("studio surface grain"));
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(w.div_ceil(8), h.div_ceil(8), 1);
        }
        self.queue.submit([enc.finish()]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        math::{Vec3, v3},
        mesh,
        oidn::Quality,
        scene::{Camera, GpuTextureMap, Material, Object, Scene, Softbox},
    };

    const SIZE: u32 = 320;

    fn ten_lamps() -> Vec<Softbox> {
        let mut lights = vec![Softbox::aimed(Vec3::ZERO, 24., 18., 6., 2.2, 2.2, Vec3::splat(9.))];
        for k in 0..9 {
            lights.push(Softbox::aimed(Vec3::ZERO, k as f32 * 40., 35., 7., 0.5, 0.5, Vec3::splat(0.6)));
        }
        lights
    }

    /// A sheet facing the camera at height `z`, in `columns` of vertices whose
    /// normals lean sideways by `lean(x)`.
    fn sheet(z: f32, columns: u32, lean: impl Fn(f32) -> f32) -> mesh::Mesh {
        let half = if columns > 2 { 1. } else { 5. };
        let mut mesh = mesh::Mesh::default();
        for c in 0..columns {
            let x = (c as f32 / (columns - 1) as f32 * 2. - 1.) * half;
            for y in [-half, half] {
                mesh.positions.push(v3(x, y, z));
                mesh.normals.push(v3(lean(x), 0., 1.).normalize());
                mesh.uvs.push([x + half, y + half]);
            }
            if c > 0 {
                let i = 2 * c;
                mesh.indices.extend([[i - 2, i, i + 1], [i - 2, i + 1, i - 1]]);
            }
        }
        mesh
    }

    fn scene(meshes: Vec<mesh::Mesh>, lights: Vec<Softbox>) -> Scene {
        Scene {
            meters_per_unit: 1.,
            world: Default::default(),
            materials: meshes.iter().map(|_| Material::anodized("#6d3e43")).collect(),
            objects: meshes.into_iter().enumerate().map(|(material, mesh)| Object { mesh, material }).collect(),
            lights,
            extra_lights: vec![],
            camera: Camera::lens(v3(0., 0., 4.45), Vec3::ZERO, 100., 0.),
            backdrop: Vec3::ZERO,
            environment: (Vec3::ZERO, Vec3::ZERO),
            exposure: 1.,
            shadow_catcher: false,
            layers: None,
            instances: vec![],
            scatters: vec![],
            terrains: vec![],
            displacements: vec![],
        }
    }

    /// Metal sheets, each with its roughness and opacity.
    fn metal(meshes: Vec<mesh::Mesh>, lights: Vec<Softbox>, looks: &[[f32; 2]]) -> Renderer {
        let scene = scene(meshes, lights);
        let mut prepared = scene.prepare();
        for (m, look) in prepared.materials.iter_mut().zip(looks) {
            m.base[3] = 0.8;
            m.spec[0] = look[0];
            m.extra[2] = look[1];
            m.policy[3] = 0.;
            m.imported = [
                [1., 1., 1., 1.], [1., 1., 1., 0.], [1., 1., 1., 0.],
                [0., 0., 1.3, 100.], [400., 1., 1., 1.], [1., 0., 0., 1.],
            ];
            m.physical_maps = [GpuTextureMap { info: [-1., 0., 0., 0.], u: [1., 0., 0., 0.], v: [0., 1., 0., 0.] }; 18];
        }
        let mut r = Renderer::new(SIZE, SIZE).expect("GPU");
        r.set_scene(&scene, &prepared);
        r.caustics_enabled = false;
        r
    }

    /// The picture of many rays, then what a still and a video make of it.
    fn three_ways(r: &mut Renderer) -> [Vec<f32>; 3] {
        r.set_time_seed(991);
        still(r, 2048, 2048, 0.);
        let whole = r.read_f32(&r.accum, u64::from(SIZE * SIZE) * 16);
        r.set_time_seed(5);
        still(r, 8, 192, 0.12);
        let still = output(r);
        r.export_temporal = true;
        r.reset_export_temporal();
        for frame in 0..4 {
            r.set_time_seed(100 + frame);
            r.render_instant_cycles_texture(1, 8, Quality::Balanced, false).unwrap();
        }
        [whole, still, output(r)]
    }

    fn mean(px: &[f32]) -> f32 {
        px.chunks_exact(4).map(|p| p[1]).sum::<f32>() / (px.len() / 4) as f32
    }

    /// Blasted metal: a normal map as fine as its texels, 1.7 of them a pixel.
    fn blasted(strength: f32) -> Renderer {
        let texels = 512usize;
        let mut state = 7u32;
        let mut random = || {
            state = state.wrapping_mul(747796405).wrapping_add(2891336453);
            (state >> 8) as f32 / 8388608. - 1.
        };
        let height: Vec<f32> = (0..texels * texels).map(|_| random()).collect();
        let mut map = Vec::with_capacity(texels * texels * 4);
        for y in 0..texels {
            for x in 0..texels {
                let h = |dx: usize, dy: usize| height[(y + dy) % texels * texels + (x + dx) % texels];
                let slope = [h(0, 0) + h(0, 1) - h(1, 0) - h(1, 1), h(0, 0) + h(1, 0) - h(0, 1) - h(1, 1)];
                map.extend(slope.map(|s| ((s * 0.042 * 0.5 + 0.5) * 255.).round() as u8));
                map.extend([255, 255]);
            }
        }
        let scene = scene(vec![sheet(0., 2, |_| 0.)], ten_lamps());
        let mut prepared = scene.prepare();
        let m = &mut prepared.materials[0];
        m.base[3] = 0.8;
        m.spec[0] = 0.36;
        m.imported = [
            [1., 1., 1., 1.], [1., 1., 1., 0.], [1., 1., 1., 0.],
            [0., 0., 1.3, 100.], [400., 1., 1., 1.], [strength, 0., 0., 1.],
        ];
        m.maps2[3] = strength;
        m.physical_maps = [GpuTextureMap { info: [-1., 0., 0., 0.], u: [1., 0., 0., 0.], v: [0., 1., 0., 0.] }; 18];
        m.physical_maps[4].info[0] = 0.;
        for tri in &mut prepared.tris {
            tri.tangent = [1., 0., 0., 1.];
        }
        let mut r = Renderer::new(SIZE, SIZE).expect("GPU");
        r.set_scene(&scene, &prepared);
        r.set_maps(&map, texels as u32, texels as u32, 1);
        r.caustics_enabled = false;
        r
    }

    /// What is finer than five pixels, as a share of the light around it.
    fn fine(px: &[f32]) -> Vec<f32> {
        let w = SIZE as usize;
        let l = |x: usize, y: usize| {
            let p = &px[(y * w + x) * 4..];
            0.2126 * p[0] + 0.7152 * p[1] + 0.0722 * p[2]
        };
        let mut out = Vec::new();
        for y in 16..w - 16 {
            for x in 16..w - 16 {
                let mean = (0..25).map(|k| l(x + k % 5 - 2, y + k / 5 - 2)).sum::<f32>() / 25.;
                out.push((l(x, y) - mean) / mean.max(1e-4));
            }
        }
        out
    }

    /// Contrast of `a`, how alike `a` and the truth are, and the share of the truth in `a`.
    fn against(a: &[f32], truth: &[f32]) -> [f32; 3] {
        let dot = |a: &[f32], b: &[f32]| a.iter().zip(b).map(|(x, y)| f64::from(x * y)).sum::<f64>() / a.len() as f64;
        let (aa, at, tt) = (dot(a, a), dot(a, truth), dot(truth, truth));
        [aa.sqrt() as f32, (at / (aa * tt).sqrt().max(1e-12)) as f32, (at / tt) as f32]
    }

    fn output(r: &Renderer) -> Vec<f32> {
        let out = r.oidn_zc.as_ref().unwrap().output().clone();
        r.read_f32(&out, u64::from(SIZE * SIZE) * 16)
    }

    fn still(r: &mut Renderer, least: u32, most: u32, error: f32) {
        let cfg = AdaptiveConfig {
            min_samples: least, max_samples: most, relative_error: error,
            absolute_error: error * 0.1, budget_ms: 0, fast_adaptive: false,
        };
        r.render_instant_cycles_adaptive_texture_interruptible(1, 8, Quality::High, false, cfg, None).unwrap();
    }

    #[test]
    fn blasted_metal_keeps_its_grain_in_stills_and_video() {
        let mut r = blasted(1.);
        if !r.has_hardware_rt() || !r.has_zero_copy_oidn() {
            return;
        }
        let [truth, s, v] = three_ways(&mut r).map(|px| fine(&px));
        let [s, v] = [s, v].map(|px| against(&px, &truth));
        for (name, [_, alike, share]) in [("still", s), ("video", v)] {
            assert!(alike > 0.75 && share > 0.6 && share < 1.25, "{name}: alike {alike:.3}, share {share:.3}");
        }
    }

    #[test]
    fn a_smooth_surface_gets_no_grain_from_its_noise() {
        let mut r = blasted(0.);
        if !r.has_hardware_rt() || !r.has_zero_copy_oidn() {
            return;
        }
        still(&mut r, 8, 192, 0.12);
        let [s, ..] = against(&fine(&output(&r)), &[0.; 1]);
        r.render_instant_cycles_texture(1, 8, Quality::Balanced, false).unwrap();
        let [v, ..] = against(&fine(&output(&r)), &[0.; 1]);
        assert!(s < 0.01 && v < 0.01, "still {s:.4}, video {v:.4}");
    }

    #[test]
    fn grooves_in_the_mesh_stay_in_stills_and_video() {
        // Rings of a flash's reflector: three pixels from one to the next.
        let mut r = metal(vec![sheet(0., 3201, |x| 0.03 * (x * 700.).sin())], ten_lamps(), &[[0.17, 1.]]);
        if !r.has_hardware_rt() || !r.has_zero_copy_oidn() {
            return;
        }
        let [truth, s, v] = three_ways(&mut r).map(|px| fine(&px));
        for (name, px) in [("still", s), ("video", v)] {
            let [_, alike, share] = against(&px, &truth);
            assert!(alike > 0.92 && share > 0.75 && share < 1.25, "{name}: alike {alike:.3}, share {share:.3}");
        }
    }

    #[test]
    fn grooves_too_fine_for_the_picture_make_no_pattern() {
        // The same reflector seen at an angle: under two pixels a ring.
        let mut r = metal(vec![sheet(0., 6401, |x| 0.03 * (x * 1150.).sin())], ten_lamps(), &[[0.17, 1.]]);
        if !r.has_hardware_rt() || !r.has_zero_copy_oidn() {
            return;
        }
        let [truth, s, v] = three_ways(&mut r).map(|px| fine(&px));
        for (name, px) in [("still", s), ("video", v)] {
            let wrong: Vec<f32> = px.iter().zip(&truth).map(|(a, b)| a - b).collect();
            let [wrong, ..] = against(&wrong, &wrong);
            assert!(wrong < 0.03, "{name}: {wrong:.4}");
        }
    }

    #[test]
    fn a_lamp_behind_another_shows_as_little_in_video_as_in_stills() {
        // Lamps stop bounced light and let shadow rays by, so what the hidden
        // one adds hangs on how the two are weighed. Stills pick one lamp a
        // ray, video picks from all.
        let mut lights = ten_lamps();
        lights.push(Softbox::aimed(Vec3::ZERO, 24., 18., 7., 1.8, 1.8, Vec3::splat(20.)));
        let mut r = metal(vec![sheet(0., 2, |_| 0.)], lights, &[[0.36, 1.]]);
        if !r.has_hardware_rt() || !r.has_zero_copy_oidn() {
            return;
        }
        let [truth, s, v] = three_ways(&mut r).map(|px| mean(&px));
        for (name, got) in [("still", s), ("video", v)] {
            assert!((got / truth - 1.).abs() < 0.04, "{name}: {got:.4} against {truth:.4}");
        }
    }

    #[test]
    fn a_stack_of_clear_layers_leaves_no_specks_in_video() {
        // A camera lens: coats that each hold a fifth of the light.
        let lens = |z: f32, bend: f32| sheet(z, 201, move |x| x * bend);
        let mut r = metal(
            vec![sheet(0., 2, |_| 0.), lens(0.1, 0.9), lens(0.2, -0.7), lens(0.3, 0.5)],
            ten_lamps(),
            &[[0.3, 1.], [0.14, 0.2], [0.14, 0.2], [0.14, 0.2]],
        );
        if !r.has_hardware_rt() || !r.has_zero_copy_oidn() {
            return;
        }
        let [truth, _, v] = three_ways(&mut r).map(|px| fine(&px));
        let wrong: Vec<f32> = v.iter().zip(&truth).map(|(a, b)| a - b).collect();
        let [specks, ..] = against(&wrong, &wrong);
        assert!(specks < 0.03, "specks {specks:.4}");
    }

    #[test]
    fn what_the_denoiser_took_out_comes_back_if_every_frame_had_it() {
        let mut r = blasted(1.);
        // The film as it was denoised, without a second look.
        r.refine = false;
        r.export_temporal = true;
        r.centred = true;
        r.set_time_seed(100);
        let (picture, _) = r.render_instant_cycles_texture(1, 8, Quality::Balanced, false).unwrap();
        let guide = r.take_film_guide().unwrap();
        let there = Some((&picture, &guide));
        let laid = r.lay_over((&picture, &guide), [there; 2], &[], false).unwrap();
        let (before, after) = (r.read_picture(&picture), r.read_picture(&laid));
        let bytes = u64::from(SIZE * SIZE) * 16;
        let (raw, clean, glow) = (r.read_f32(&r.accum, bytes), output(&r), r.read_f32(&r.ebuf, bytes));
        let display = |c: [f32; 3]| {
            let least = c[0].min(c[1]).min(c[2]);
            let toe = if least < 0.08 { least - 6.25 * least * least } else { 0.04 };
            c.map(|c| c - toe).map(|c| if c <= 0.0031308 { c * 12.92 } else { 1.055 * c.powf(1. / 2.4) - 0.055 })
        };
        let taken: Vec<_> = (0..(SIZE * SIZE) as usize)
            .map(|i| {
                let of = |px: &[f32]| std::array::from_fn(|c| px[i * 4 + c].max(0.) + glow[i * 4 + c]);
                (glow[i * 4 + 3] >= 1.).then(|| display(of(&raw))[0] - display(of(&clean))[0])
            })
            .collect();
        // Below the clean picture, and above it. What a whole patch lost alike is
        // no detail, and stays out: see gather() in window.wgsl.
        let mut sides = [[0f32; 2]; 2];
        let near = |at: usize| at.saturating_sub(7)..(at + 8).min(SIZE as usize);
        for (i, own) in taken.iter().enumerate().filter_map(|(i, own)| Some((i, (*own)?))) {
            let (x, y) = (i % SIZE as usize, i / SIZE as usize);
            let patch: Vec<f32> = near(y).flat_map(|y| near(x).map(move |x| y * SIZE as usize + x)).filter_map(|i| taken[i]).collect();
            let own = own - patch.iter().sum::<f32>() / patch.len() as f32;
            let side = &mut sides[usize::from(own > 0.)];
            side[0] += (after[i * 4] as f32 - before[i * 4] as f32) * own;
            side[1] += 255. * own * own;
        }
        let kept = sides.map(|s| s[0] / s[1]);
        assert!(kept.iter().all(|share| (0.9..1.1).contains(share)), "{kept:?}");
    }
}
