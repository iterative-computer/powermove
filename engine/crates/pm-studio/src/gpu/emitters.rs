//! Find small luminous primitives that all four initial pinhole rays can miss.
//! Native traces more paths in marked pixels. Temporal resolves directly
//! visible emission with fixed pinhole samples. Both test real occlusion.
use super::{Renderer, RtGeometry, RtPlacement, TRACE_WGSL};
use crate::scene::Prepared;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Block {
    transform: [f32; 12],
    first: u32,
    count: u32,
    padding: [u32; 2],
}

#[derive(Default)]
pub(super) struct Emitters {
    blocks: Vec<Block>,
    pipeline: Option<wgpu::ComputePipeline>,
}

impl Emitters {
    pub(super) fn update(
        &mut self,
        scene: &Prepared,
        instances: Option<(&[RtGeometry], &[RtPlacement])>,
    ) {
        self.blocks.clear();
        if !scene
            .materials
            .iter()
            .any(|m| m.maps[1] < 0. && m.emit[..3].iter().any(|&v| v > 0.))
        {
            return;
        }
        // Four iterations per 64-thread group. Bound the optional work list to 1 MiB.
        let mut add = |first: u32, count: u32, transform: [f32; 12]| {
            if self.blocks.len() + count.div_ceil(256) as usize > 16_384 {
                self.blocks.clear();
                return false;
            }
            for i in (0..count).step_by(256) {
                self.blocks.push(Block {
                    transform,
                    first: first + i,
                    count: (count - i).min(256),
                    padding: [0; 2],
                });
            }
            true
        };
        if let Some((geometries, placements)) = instances {
            for p in placements {
                let g = &geometries[p.geometry];
                if !add(p.triangle_offset, g.vertex_count / 3, p.transform) {
                    return;
                }
            }
        } else {
            add(
                0,
                scene.tris.len() as u32,
                [1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0.],
            );
        }
    }

    pub(super) fn encode(
        &self,
        enc: &mut wgpu::CommandEncoder,
        group: &wgpu::BindGroup,
        accum: &wgpu::Buffer,
    ) {
        enc.clear_buffer(accum, 0, None);
        let mut pass = enc.begin_compute_pass(&super::named_pass("studio emitter bounds"));
        pass.set_pipeline(self.pipeline.as_ref().unwrap());
        pass.set_bind_group(0, group, &[]);
        pass.dispatch_workgroups(self.blocks.len() as u32, 1, 1);
    }
}

impl Renderer {
    // Only a single, fresh pinhole dispatch may borrow accum and ebuf. Other
    // paths need the previous sums, multi-layer owners or stochastic coverage.
    pub(super) fn prepare_motion_emitters(&mut self, mode: u32, reservoirs: bool) -> bool {
        mode == 2
            && !reservoirs
            && self.base.cam_pos[3] == 0.
            && self.base.opts[3] == 0
            && self.backdrop[3] >= 0.5
            && self.output_layer.is_none()
            && (!self.output_all_objects || self.output_include_void)
            && self.can_trace_opaque_native()
            && self.scene_caps & super::SPEC_INSTANCE_COLOR == 0
            && self.prepare_emitters()
    }

    pub(super) fn prepare_emitters(&mut self) -> bool {
        let blocks = &self.emitters.blocks;
        if blocks.is_empty()
            || std::mem::size_of_val(&blocks[..]) as u64
                > u64::from(self.width) * u64::from(self.height) * 16
        {
            return false;
        }
        self.emitters.pipeline.get_or_insert_with(|| {
            // Reuse the ray tracer's uniform, triangle and material layouts.
            let (types, _) = TRACE_WGSL
                .split_once("fn imported_defaults(")
                .expect("trace.wgsl record declarations");
            let src = format!(
                "{types}\n{}",
                include_str!("../shaders/emitter-bounds.wgsl")
            );
            let module = self
                .device
                .create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some("emitter bounds"),
                    source: wgpu::ShaderSource::Wgsl(src.into()),
                });
            let layout = self
                .device
                .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("emitter bounds"),
                    bind_group_layouts: &[Some(&self.trace_layout)],
                    immediate_size: 0,
                });
            self.device
                .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some("emitter bounds"),
                    module: &module,
                    layout: Some(&layout),
                    entry_point: Some("project_emitters"),
                    compilation_options: Default::default(),
                    cache: None,
                })
        });
        // Both buffers are overwritten by the immediately following one-pass trace.
        self.queue
            .write_buffer(&self.ebuf, 0, bytemuck::cast_slice(blocks));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        math::{Vec3, v3},
        mesh::load_obj,
        scatter::Instance,
        scene::{Camera, Material, Object},
    };

    #[test]
    fn projection_jobs_follow_live_materials_and_limit_large_instance_lists() {
        let mut scene = crate::scene::preset("hero", "starlight", 0.).unwrap();
        scene.objects.truncate(1);
        scene.objects[0].material = 0;
        scene.materials = vec![Material::display(1.)];
        let mut prepared = scene.prepare();
        let mut emitters = Emitters::default();
        emitters.update(&prepared, None);
        assert!(
            emitters.blocks.is_empty(),
            "mapped display uses its existing sampler"
        );
        prepared.materials[0].maps[1] = -1.;
        let mut mesh = [RtGeometry {
            first_vertex: 6,
            vertex_count: 3 * 257,
        }];
        let placements = [RtPlacement {
            geometry: 0,
            transform: Instance::default().matrix(),
            triangle_offset: 2,
        }];
        emitters.update(&prepared, Some((&mesh, &placements)));
        assert_eq!(emitters.blocks.len(), 2);
        assert_eq!(
            (emitters.blocks[1].first, emitters.blocks[1].count),
            (258, 1)
        );
        mesh[0].vertex_count = 3 * (16_384 * 256 + 1);
        emitters.update(&prepared, Some((&mesh, &placements)));
        assert!(emitters.blocks.is_empty(), "never reuse a partial list");
        prepared.materials[0].emit = [0.; 4];
        emitters.update(&prepared, None);
        assert!(emitters.blocks.is_empty());
    }

    #[test]
    fn thin_emitter_survives_four_misses_and_respects_occlusion() {
        let Ok(mut renderer) = Renderer::new(32, 32) else {
            return;
        };
        if !renderer.hardware_rt {
            return;
        }
        // Unit pixel pitch at Z=0. Only the fifth of the 16 pinhole
        // positions sees this narrow strip, at x = 3.5 / 16.
        let mut scene = crate::scene::preset("hero", "starlight", 0.).unwrap();
        scene.camera = Camera::lens(v3(0., 0., 16.), Vec3::ZERO, 12., 0.);
        scene.exposure = 1.;
        scene.shadow_catcher = false;
        scene.lights.clear();
        let matte = Material::dielectric(Vec3::ZERO, 1.);
        scene.materials = vec![
            matte.clone(),
            Material {
                // Keep luminance below glow::LIMIT (0.5) so the scene stays on
                // the stripped opaque_native path and exercises EMITTER_BOUNDS.
                emission: Vec3::splat(0.4),
                ..matte
            },
        ];
        scene.objects = vec![
            Object {
                mesh: load_obj(
                    "v -20 -20 -1\nv 20 -20 -1\nv 20 20 -1\nv -20 20 -1\nf 1 2 3 4",
                    1.,
                ),
                material: 0,
            },
            Object {
                mesh: load_obj(
                    "v .19 -1 0\nv .24 -1 0\nv .24 0 0\nv .19 0 0\nf 1 2 3 4",
                    1.,
                ),
                material: 1,
            },
        ];
        let check = |r: &mut Renderer, expected: Option<usize>| {
            r.instant_cycles = true;
            assert!(r.can_trace_opaque_native() && !r.use_native_guides());
            r.trace(1, 1, true, 64);
            let emission = r.read_f32(&r.ebuf, 32 * 32 * 16);
            for (i, p) in emission.chunks_exact(4).enumerate() {
                let want = if Some(i) == expected { 0.4 / 16. } else { 0. };
                assert!(
                    (p[0] - want).abs() < 1e-5,
                    "pixel {i}: {p:?}, expected {want}"
                );
            }
        };
        renderer.set_scene(&scene, &scene.prepare());
        check(&mut renderer, Some(16 * 32 + 16));
        scene.instances = vec![
            Instance::default(),
            Instance {
                object: 1,
                position: v3(3., 0., 0.),
                ..Default::default()
            },
        ];
        renderer.set_scene(&scene, &scene.prepare());
        check(&mut renderer, Some(16 * 32 + 19));
        scene.instances[1].position = v3(-2., 0., 0.);
        renderer.update_instance_placements(&scene, &scene.prepare());
        check(&mut renderer, Some(16 * 32 + 14));
        scene.instances[1].position.z = -2.;
        renderer.update_instance_placements(&scene, &scene.prepare());
        check(&mut renderer, None);

        // In the central pixel only ray five intersects this diagonal:
        // (3.5 + 0.625 * 4.5) / 16 = 0.39453. Its box is too large for
        // the small-emitter path, so the strip walk must mark the pixel.
        scene.instances.clear();
        scene.objects[1].mesh = load_obj(
            "v -4.62 -8 0\nv -4.59 -8 0\nv 5.41 8 0\nv 5.38 8 0\nf 1 2 3 4",
            1.,
        );
        renderer.set_scene(&scene, &scene.prepare());
        renderer.trace(1, 1, true, 64);
        let emission = renderer.read_f32(&renderer.ebuf, 32 * 32 * 16);
        let center = emission[4 * (16 * 32 + 16)];
        assert!((center - 0.4 / 16.).abs() < 1e-5, "diagonal: {center}");
    }
}
