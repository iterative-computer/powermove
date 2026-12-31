//! A moving picture lights one pixel in four of a matte surface.
//!
//! What such a surface receives hardly changes from one pixel to the next, and
//! the scaler smooths it over many more. What it looks like does change, and
//! costs next to nothing to find. So each pixel still sends its own ray, but
//! three of four stop where it lands and take the light their neighbours on the
//! same surface got (shaders/share-light.wgsl). The frames take turns. What is
//! smooth, clear, glowing or far out of focus is traced in full, and so is a
//! pixel with no neighbour like it.
use super::{CAP_VOLUMES, Renderer, TraceKernel, named_pass, own_kernel, storage};

/// `P.opts.y` in trace.wgsl.
pub(super) const SHARED_LIGHT: u32 = 1 << 20;

pub(super) struct Share {
    pipeline: wgpu::ComputePipeline,
    left: wgpu::Buffer,
    group: wgpu::BindGroup,
}

impl Renderer {
    /// Whether the next step may share its light. It has one sample a pixel and
    /// begins a picture.
    pub(super) fn can_share_light(&self, kernel: &TraceKernel, mapped: bool) -> bool {
        self.lean_paths && kernel.mode_opt == 2 && kernel.use_rt && kernel.mask.is_some() && !mapped
            // These take each pixel's own light apart.
            && !kernel.uses_reservoirs() && kernel.aniso_split.is_none() && kernel.glow_add.is_none()
            && self.effective_scene_caps() & CAP_VOLUMES == 0
    }

    pub(super) fn ensure_share(&mut self) {
        // The list lies in the second half.
        self.ensure_full_ebuf();
        if self.share.is_some() {
            return;
        }
        let device = &self.device;
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("share light"),
            entries: &[storage(0, false)],
        });
        let module = own_kernel(device, wgpu::ShaderModuleDescriptor {
            label: Some("share-light.wgsl"),
            source: wgpu::ShaderSource::Wgsl(concat!(
                include_str!("../shaders/share-order.wgsl"),
                include_str!("../shaders/share-light.wgsl"),
            ).into()),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("share light"),
            layout: Some(&device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("share light"),
                bind_group_layouts: &[Some(&self.trace_layout), Some(&layout)],
                immediate_size: 0,
            })),
            module: &module,
            entry_point: Some("share_light"),
            compilation_options: Default::default(),
            cache: None,
        });
        let left = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("pixels left"),
            size: 16,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::INDIRECT | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("share light"),
            layout: &layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: left.as_entire_binding() }],
        });
        self.share = Some(Share { pipeline, left, group });
    }

    /// In place of encode_trace(), with SHARED_LIGHT in its parameters.
    pub(super) fn encode_shared_trace(&self, enc: &mut wgpu::CommandEncoder, kernel: &TraceKernel, group: &wgpu::BindGroup) {
        let share = self.share.as_ref().expect("ensure_share");
        let (w, h) = (self.width, self.height);
        enc.clear_buffer(&self.ebuf, u64::from(w) * u64::from(h) * 16, Some(16));
        self.queue.write_buffer(&share.left, 0, bytemuck::cast_slice(&[8u32, 0, 1, 0]));
        let rt = self.rt.as_ref().unwrap();
        let pipeline = &rt.trace_specialized[&(kernel.mask.unwrap(), kernel.caps2, kernel.mode_opt)];
        {
            let mut pass = enc.begin_compute_pass(&named_pass("studio trace"));
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, group, &[]);
            pass.set_bind_group(1, rt.group.as_ref(), &[]);
            // As shared_pixel() in trace.wgsl has it.
            pass.dispatch_workgroups(w.div_ceil(2).div_ceil(8), 4 * h.div_ceil(2).div_ceil(8), 1);
        }
        {
            let mut pass = enc.begin_compute_pass(&named_pass("studio share light"));
            pass.set_pipeline(&share.pipeline);
            pass.set_bind_group(0, group, &[]);
            pass.set_bind_group(1, &share.group, &[]);
            pass.dispatch_workgroups(w.div_ceil(8), h.div_ceil(8), 1);
        }
        let mut pass = enc.begin_compute_pass(&named_pass("studio trace left"));
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, group, &[]);
        pass.set_bind_group(1, rt.group.as_ref(), &[]);
        pass.dispatch_workgroups_indirect(&share.left, 0);
    }
}
