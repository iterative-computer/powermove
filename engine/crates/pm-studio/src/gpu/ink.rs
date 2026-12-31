//! Flat lettering and shapes of a moving picture, drawn over it at full size.
//!
//! A moving frame has one path for every few pixels of the picture, and the
//! scaler makes up the rest from the frames before. That works for surfaces.
//! Thin bright strokes come out frayed, and smeared where a lens blurs what is
//! around them. But such lettering takes no light and gives none: see
//! shaders/ink.wgsl.
use super::{
    CAP_HIDDEN_PRIMARY, CAP_IMPORTED_MAPS, CAP_TEXTURE_COLOR_ALPHA, CAP_VALID, CAP_VOLUMES, Renderer, SPEC_ALPHA_CUTOUT,
    SPEC_IMPORTED_EXT_MAPS, SPEC_LEGACY_MAPS, SPEC_SHADOW_CATCHER, SPEC_VERTEX_COLOR, named_pass, own_query_kernel, rt_source,
    uniform,
};
use crate::math::{Vec3, v3};
use crate::scene::GpuMaterial;
use std::thread::JoinHandle;

/// All that decides whether something is in the way. The shader checks for each
/// as it runs, so one pipeline serves every scene.
const CAPS: u32 = CAP_VALID | CAP_HIDDEN_PRIMARY | CAP_IMPORTED_MAPS | CAP_TEXTURE_COLOR_ALPHA | SPEC_SHADOW_CATCHER
    | SPEC_LEGACY_MAPS | SPEC_IMPORTED_EXT_MAPS | SPEC_VERTEX_COLOR | SPEC_ALPHA_CUTOUT;
/// Sixteen rays show the grain of a wider blur, in pixels of the picture.
const WIDEST_BLUR: f32 = 6.;
/// Rectangles drawn on their own.
const RECTANGLES: usize = 16;
const STRIDE: u64 = 256;

/// Whether nothing but its own colour shows of a material: unlit, two-sided,
/// unseen by other surfaces, and without pictures.
pub(super) fn is_ink(m: &GpuMaterial) -> bool {
    const FLAT: u32 = 4 | 8 | 32;
    m.policy[1] as u32 & FLAT == FLAT
        && m.policy[1] as u32 & 1 == 0
        && m.policy[2] <= 0.
        && m.policy[3] == 0.
        && m.spec[1] == 0.
        && m.spec[3] == 0.
        && m.imported[5][3] <= 0.5
        && m.maps.iter().chain(&m.maps2[..3]).all(|&map| map < 0.)
}

struct Program {
    pipeline: wgpu::ComputePipeline,
    layout: wgpu::BindGroupLayout,
}

#[derive(Default)]
pub(super) struct Ink {
    job: Option<JoinHandle<Program>>,
    program: Option<Program>,
    params: Option<wgpu::Buffer>,
    picture: Option<(wgpu::TextureView, wgpu::BindGroup, (u32, u32))>,
    /// First pixel and the one past the last, of the finished picture.
    rectangles: Vec<[u32; 4]>,
    /// How far the lens blurs any of it, in pixels.
    blur: f32,
}

impl Ink {
    pub fn view(&self) -> Option<&wgpu::TextureView> {
        self.picture.as_ref().map(|p| &p.0)
    }
}

/// The part of a picture that a box in space covers, or None behind the camera.
fn rectangle(p: &super::Params, m: &[f32; 12], (low, high): (Vec3, Vec3), size: (u32, u32)) -> Option<([f32; 4], f32)> {
    let axis = |v: [f32; 4]| v3(v[0], v[1], v[2]);
    let (eye, forward, right, up) = (axis(p.cam_pos), axis(p.cam_fwd), axis(p.cam_right), axis(p.cam_up));
    let flat = p.opts[3] & 1 != 0;
    let mut out = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
    let mut blur = 0f32;
    for corner in 0..8 {
        let q = [0, 1, 2].map(|k| if corner >> k & 1 == 0 { [low.x, low.y, low.z][k] } else { [high.x, high.y, high.z][k] });
        let row = |r: usize| m[r] * q[0] + m[r + 1] * q[1] + m[r + 2] * q[2] + m[r + 3];
        let to = v3(row(0), row(4), row(8)) - eye;
        let depth = to.dot(forward);
        if !flat && depth <= 1e-4 * to.length() {
            return None;
        }
        let scale = if flat { 1. } else { depth };
        let x = (to.dot(right) / (scale * p.cam_right[3]) * 0.5 + 0.5) * size.0 as f32;
        let y = (-to.dot(up) / (scale * p.cam_up[3]) * 0.5 + 0.5) * size.1 as f32;
        out = [out[0].min(x), out[1].min(y), out[2].max(x), out[3].max(y)];
        // As blur_radius_pixels() has it.
        blur = blur.max(p.cam_pos[3] * p.iris[3].max(1.) * (1. - depth / p.cam_fwd[3].max(1e-5)).abs() / scale.max(1e-5)
            * size.1 as f32 / (2. * p.cam_up[3]).max(1e-6));
    }
    out.iter().chain([&blur]).all(|v| v.is_finite()).then_some((out, blur))
}

impl Renderer {
    /// Take flat lettering out of the traced picture and draw it over, or put it
    /// back. `size` is the finished picture's. Call it for every frame, once
    /// its scene and camera are here; `wait` for one that has to be right.
    pub fn lift_ink(&mut self, wanted: Option<(u32, u32)>, wait: bool) {
        let rectangles = wanted
            .filter(|_| self.uses_hardware_rt() && self.scene_caps & CAP_VOLUMES == 0)
            .and_then(|size| self.ink_rectangles(size))
            .filter(|(found, _)| !found.is_empty() && self.ink_program(wait));
        let lifted = rectangles.is_some();
        let (rectangles, blur) = rectangles.unwrap_or_default();
        self.ink.rectangles = rectangles;
        self.ink.blur = blur;
        if self.solids.lift(lifted) {
            self.rebuild_instances();
            // The scaler remembers a picture with them, or without.
            self.history_valid = false;
        }
    }

    /// Whether this frame's lettering is still to be drawn over it.
    pub(super) fn has_ink(&self) -> bool {
        !self.ink.rectangles.is_empty()
    }

    fn ink_rectangles(&self, size: (u32, u32)) -> Option<(Vec<[u32; 4]>, f32)> {
        let tlas = self.rt.as_ref()?.tlas.as_ref()?;
        let mut found: Vec<[u32; 4]> = Vec::new();
        let mut widest = 0f32;
        for (i, slot) in self.solids.ink().iter().zip(tlas.get()).enumerate().filter(|(_, (ink, _))| **ink).map(|(i, (_, slot))| (i, slot)) {
            let (first, count) = self.solids.span(i);
            let bounds = self.focus.bounds(first, count)?;
            let (r, blur) = rectangle(&self.base, &slot.as_ref()?.transform, bounds, size)
                .unwrap_or(([0., 0., size.0 as f32, size.1 as f32], 0.));
            if blur > WIDEST_BLUR {
                return None;
            }
            widest = widest.max(blur);
            let edge = blur + 1.;
            let within = |v: f32, most: u32| v.clamp(0., most as f32) as u32;
            let mut r = [within((r[0] - edge).floor(), size.0), within((r[1] - edge).floor(), size.1),
                within((r[2] + edge).ceil(), size.0), within((r[3] + edge).ceil(), size.1)];
            // Drawn once where they overlap.
            while let Some(at) = found.iter().position(|o| o[0] < r[2] && r[0] < o[2] && o[1] < r[3] && r[1] < o[3]) {
                let o = found.swap_remove(at);
                r = [r[0].min(o[0]), r[1].min(o[1]), r[2].max(o[2]), r[3].max(o[3])];
            }
            if found.len() == RECTANGLES {
                r = found.drain(..).fold(r, |r, o| [r[0].min(o[0]), r[1].min(o[1]), r[2].max(o[2]), r[3].max(o[3])]);
            }
            found.push(r);
        }
        // Out of the picture it is not worth a pass, but it stays lifted.
        if !found.is_empty() {
            found.retain(|r| r[0] < r[2] && r[1] < r[3]);
            if found.is_empty() {
                found.push([0; 4]);
            }
        }
        Some((found, widest))
    }

    /// Whether the program is here. It is made beside the picture.
    fn ink_program(&mut self, wait: bool) -> bool {
        if self.ink.program.is_some() {
            return true;
        }
        if self.ink.job.is_none() {
            let (device, scene, rays) = (self.device.clone(), self.trace_layout.clone(), self.rt.as_ref().unwrap().layout.clone());
            self.ink.job = std::thread::Builder::new().name("pm-studio-ink".into()).spawn(move || program(&device, &scene, &rays)).ok();
        }
        if let Some(job) = self.ink.job.take_if(|job| wait || job.is_finished()) {
            self.ink.program = job.join().ok();
        }
        self.ink.program.is_some()
    }

    /// The lettering of the layer that is about to be packed.
    pub(super) fn draw_ink(&mut self, enc: &mut wgpu::CommandEncoder, size: (u32, u32)) {
        // As set_temporal_geometry_mask() has it, all of them.
        let layer = self.output_layer.filter(|&l| !self.output_all_objects && l != u32::MAX - 1).map_or(0, |l| l + 1);
        let (device, queue, ink) = (&self.device, &self.queue, &mut self.ink);
        let program = ink.program.as_ref().expect("made before anything was lifted");
        let params = ink.params.get_or_insert_with(|| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("ink rectangles"),
                size: STRIDE * RECTANGLES as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        });
        if ink.picture.as_ref().is_none_or(|p| p.2 != size) {
            let view = device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some("ink"),
                    size: wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba16Float,
                    usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT,
                    view_formats: &[],
                })
                .create_view(&Default::default());
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("ink"),
                layout: &program.layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding { buffer: params, offset: 0, size: wgpu::BufferSize::new(32) }),
                    },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&view) },
                ],
            });
            ink.picture = Some((view, group, size));
        }
        let (view, group, _) = ink.picture.as_ref().unwrap();
        drop(enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("clear ink"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
            })],
            ..Default::default()
        }));
        let mut pass = enc.begin_compute_pass(&named_pass("studio ink"));
        pass.set_pipeline(&program.pipeline);
        pass.set_bind_group(0, self.trace_group.as_ref().unwrap(), &[]);
        pass.set_bind_group(1, self.rt.as_ref().unwrap().group.as_ref(), &[]);
        for (i, r) in ink.rectangles.iter().enumerate().filter(|(_, r)| r[0] < r[2]) {
            let at = i as u64 * STRIDE;
            queue.write_buffer(params, at, bytemuck::cast_slice(&[size.0, size.1, r[0], r[1], r[2], r[3], ink.blur.to_bits(), layer]));
            pass.set_bind_group(2, group, &[at as u32]);
            pass.dispatch_workgroups((r[2] - r[0]).div_ceil(8), (r[3] - r[1]).div_ceil(8), 1);
        }
    }
}

fn program(device: &wgpu::Device, scene: &wgpu::BindGroupLayout, rays: &wgpu::BindGroupLayout) -> Program {
    let mut place = uniform(0);
    if let wgpu::BindingType::Buffer { has_dynamic_offset, .. } = &mut place.ty {
        *has_dynamic_offset = true;
    }
    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("ink"),
        entries: &[place, wgpu::BindGroupLayoutEntry {
            binding: 1,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::StorageTexture {
                access: wgpu::StorageTextureAccess::WriteOnly,
                format: wgpu::TextureFormat::Rgba16Float,
                view_dimension: wgpu::TextureViewDimension::D2,
            },
            count: None,
        }],
    });
    let module = own_query_kernel(device, wgpu::ShaderModuleDescriptor {
        label: Some("ink"),
        source: wgpu::ShaderSource::Wgsl(format!("{}\n{}", rt_source(), include_str!("../shaders/ink.wgsl")).into()),
    });
    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some("ink"),
        layout: Some(&device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("ink"),
            bind_group_layouts: &[Some(scene), Some(rays), Some(&layout)],
            immediate_size: 0,
        })),
        module: &module,
        entry_point: Some("draw_ink"),
        compilation_options: wgpu::PipelineCompilationOptions {
            constants: &[("cap_mask", f64::from(CAPS)), ("trace_mode", 2.)],
            zero_initialize_workgroup_memory: false,
        },
        cache: None,
    });
    Program { pipeline, layout }
}
