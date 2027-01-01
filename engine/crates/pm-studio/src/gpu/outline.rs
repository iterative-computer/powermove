//! Outlines of a moving picture that has layers behind it.
//!
//! Its colours come from the scaler at full size, but how much of each pixel is
//! covered came from the coarse picture, so outlines had steps two pixels wide
//! that moved with every frame. See shaders/outline.wgsl.
use std::thread::JoinHandle;

use super::ink::{Program, picture_entry};
use super::{CAP_VOLUMES, Renderer, SPEC_SHADOW_CATCHER, named_pass, uniform};

#[derive(Default)]
pub(super) struct Outline {
    /// Whether the picture moves.
    wanted: bool,
    job: Option<JoinHandle<Program>>,
    program: Option<Program>,
    params: Option<wgpu::Buffer>,
    picture: Option<(wgpu::TextureView, (u32, u32))>,
}

impl Outline {
    pub fn view(&self) -> Option<&wgpu::TextureView> {
        self.picture.as_ref().map(|p| &p.0)
    }
}

impl Renderer {
    /// Draw outlines at the finished size from here on, or not. Call it for every
    /// frame, once its scene is here; `wait` for one that has to be right.
    pub fn sharpen_outlines(&mut self, wanted: bool, wait: bool) {
        let able = wanted && self.uses_hardware_rt() && self.backdrop[3] < 0.5
            && self.effective_scene_caps() & (CAP_VOLUMES | SPEC_SHADOW_CATCHER) == 0;
        self.outline.wanted = able && self.outline_program(wait);
    }

    pub(super) fn has_outlines(&self) -> bool {
        self.outline.wanted && self.backdrop[3] < 0.5
    }

    /// Whether the program is here. It is made beside the picture.
    fn outline_program(&mut self, wait: bool) -> bool {
        if self.outline.program.is_some() {
            return true;
        }
        if self.outline.job.is_none() {
            let (device, scene, rays) = (self.device.clone(), self.trace_layout.clone(), self.rt.as_ref().unwrap().layout.clone());
            self.outline.job = std::thread::Builder::new()
                .name("pm-studio-outline".into())
                .spawn(move || {
                    let entries = [uniform(0), super::metalfx::picture(1), picture_entry(2)];
                    Program::new(&device, &scene, &rays, &entries, "outline", include_str!("../shaders/outline.wgsl"), "draw_outline")
                })
                .ok();
        }
        if let Some(job) = self.outline.job.take_if(|job| wait || job.is_finished()) {
            self.outline.program = job.join().ok();
        }
        self.outline.program.is_some()
    }

    /// `masks` is the coarse picture's coverage, looked at from `offset`.
    pub(super) fn draw_outlines(&mut self, enc: &mut wgpu::CommandEncoder, masks: &wgpu::TextureView, offset: [f32; 2], size: (u32, u32)) {
        let (device, outline) = (&self.device, &mut self.outline);
        let program = outline.program.as_ref().expect("made before any was wanted");
        let params = outline.params.get_or_insert_with(|| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("outline"),
                size: 32,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        });
        self.queue.write_buffer(params, 0, bytemuck::cast_slice(&[size.0, size.1, self.width, self.height,
            offset[0].to_bits(), offset[1].to_bits(), 0, 0]));
        if outline.picture.as_ref().is_none_or(|p| p.1 != size) {
            let view = device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some("outline"),
                    size: wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba16Float,
                    usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                })
                .create_view(&Default::default());
            outline.picture = Some((view, size));
        }
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("outline"),
            layout: &program.layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: params.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(masks) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&outline.picture.as_ref().unwrap().0) },
            ],
        });
        let mut pass = enc.begin_compute_pass(&named_pass("studio outlines"));
        pass.set_pipeline(&program.pipeline);
        pass.set_bind_group(0, self.trace_group.as_ref().unwrap(), &[]);
        pass.set_bind_group(1, self.rt.as_ref().unwrap().group.as_ref(), &[]);
        pass.set_bind_group(2, &group, &[]);
        pass.dispatch_workgroups(size.0.div_ceil(8), size.1.div_ceil(8), 1);
    }
}
