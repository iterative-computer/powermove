//! The compositing pipelines (`ops.wgsl`) and their uniform.

use crate::pipelines::bytes_of;

/// `Op` in `ops.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct OpUniform {
    pub m: [[f32; 4]; 3],
    pub res: [f32; 4],
    pub off: [i32; 4],
    pub f: [f32; 4],
    pub i: [i32; 4],
    pub inv: [[f32; 4]; 3],
    pub g: [[f32; 4]; 8],
    pub q: [[f32; 4]; 8],
}

pub(crate) const FLAG_MASKS: i32 = 1;
pub(crate) const FLAG_MATTE: i32 = 2;
pub(crate) const FLAG_MATTE_LUMA: i32 = 4;
pub(crate) const FLAG_MATTE_INVERTED: i32 = 8;
pub(crate) const FLAG_LINEAR: i32 = 16;
pub(crate) const FLAG_BLEND_IN_E: i32 = 32;
pub(crate) const FLAG_SRGB8: i32 = 64;
pub(crate) const FLAG_PATH_MASKS: i32 = 128;
pub(crate) const FLAG_FLIP: i32 = 256;
pub(crate) const FLAG_TONE_MAP: i32 = 512;
/// Which fragment entry point.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Op {
    /// Masks and the track matte on a layer.
    Layer,
    /// `FRAG_COMPOSITE`.
    Composite,
    /// Blend one unmasked solid directly over a bounded destination snapshot.
    SolidComposite,
    /// A rectangle copy.
    Copy,
    /// Decode an encoded raster before filtering in linear light.
    DecodeSource,
    /// Resolve scene-linear 3D into the project working encoding.
    SceneOutput,
    /// The final row flip, encoding linear light with E.
    EncodeFlip,
    /// 2.5D depth-of-field bokeh pass.
    Dof,
    /// A share of an exposure as it is behind the shares drawn over it.
    Uncover,
}

const FORMATS: [wgpu::TextureFormat; 3] = [
    wgpu::TextureFormat::Rgba8Unorm,
    wgpu::TextureFormat::Rgba16Float,
    wgpu::TextureFormat::Rgba32Float,
];

pub(crate) struct OpPipelines {
    pub layout: wgpu::BindGroupLayout,
    pipelines: Vec<(
        Op,
        wgpu::TextureFormat,
        crate::pipelines::LazyRenderPipeline,
    )>,
    /// Bound when a pass has no path mask coverage canvas.
    no_coverage: wgpu::TextureView,
    /// Today's coverage texture filtering (`texFor`: linear, clamp).
    coverage_sampler: wgpu::Sampler,
    /// The path mask coverage passes (`super::path_masks`).
    pub path_masks: super::path_masks::PathMaskPipelines,
}

impl OpPipelines {
    pub fn new(device: &wgpu::Device) -> OpPipelines {
        let module = {
            let device = device.clone();
            std::sync::Arc::new(crate::pipelines::LazyShaderModule::new(move || {
                let code = format!(
                    "{}\n{}\n{}\n{}\n{}\n{}\n{}",
                    pm_color::wgsl::COLOR,
                    pm_color::wgsl::BLEND,
                    pm_color::wgsl::CSS_GAMUT,
                    pm_color::tonemap::wgsl(),
                    crate::nearest_half::NEAREST_HALF_WGSL,
                    include_str!("../shaders/scene_output.wgsl"),
                    include_str!("ops.wgsl")
                );
                device.create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some("pm-render composite ops"),
                    source: wgpu::ShaderSource::Wgsl(code.into()),
                })
            }))
        };
        let texture = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("pm composite op"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(size_of::<OpUniform>() as u64),
                    },
                    count: None,
                },
                texture(1),
                texture(2),
                // The path mask coverage canvas (`u_cov`) and its sampler.
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("pm composite op"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let mut pipelines = Vec::new();
        for op in [
            Op::Layer,
            Op::Composite,
            Op::SolidComposite,
            Op::Copy,
            Op::DecodeSource,
            Op::SceneOutput,
            Op::EncodeFlip,
            Op::Dof,
            Op::Uncover,
        ] {
            let entry = match op {
                Op::Layer => "fs_layer",
                Op::Composite => "fs_composite",
                Op::SolidComposite => "fs_solid_composite",
                Op::Copy => "fs_copy",
                Op::SceneOutput => "fs_scene_output",
                Op::DecodeSource => "fs_decode_source",
                Op::EncodeFlip => "fs_encode_flip",
                Op::Dof => "fs_dof",
                Op::Uncover => "fs_uncover",
            };
            for format in FORMATS {
                let device = device.clone();
                let module = module.clone();
                let pipeline_layout = pipeline_layout.clone();
                let p = crate::pipelines::LazyRenderPipeline::new(move || {
                    let module = module.get();
                    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                        label: Some(entry),
                        layout: Some(&pipeline_layout),
                        vertex: wgpu::VertexState {
                            module,
                            entry_point: Some("vs"),
                            compilation_options: Default::default(),
                            buffers: &[],
                        },
                        primitive: wgpu::PrimitiveState {
                            topology: wgpu::PrimitiveTopology::TriangleStrip,
                            cull_mode: None,
                            ..Default::default()
                        },
                        depth_stencil: None,
                        multisample: wgpu::MultisampleState::default(),
                        fragment: Some(wgpu::FragmentState {
                            module,
                            entry_point: Some(&if format == wgpu::TextureFormat::Rgba16Float {
                                format!("{entry}_half")
                            } else {
                                entry.to_owned()
                            }),
                            compilation_options: Default::default(),
                            targets: &[Some(wgpu::ColorTargetState {
                                format,
                                blend: None,
                                write_mask: wgpu::ColorWrites::ALL,
                            })],
                        }),
                        multiview_mask: None,
                        cache: None,
                    })
                });
                pipelines.push((op, format, p));
            }
        }
        let no_coverage = device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("pm no coverage"),
                size: wgpu::Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: super::path_masks::FORMAT,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
            .create_view(&Default::default());
        let coverage_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("pm coverage"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        OpPipelines {
            layout,
            pipelines,
            no_coverage,
            coverage_sampler,
            path_masks: super::path_masks::PathMaskPipelines::new(device),
        }
    }

    pub fn get(&self, op: Op, format: wgpu::TextureFormat) -> &wgpu::RenderPipeline {
        self.pipelines
            .iter()
            .find(|(o, f, _)| *o == op && *f == format)
            .expect("a working format")
            .2
            .get()
    }

    #[cfg(test)]
    pub(crate) fn built_count(&self) -> usize {
        self.pipelines
            .iter()
            .filter(|(_, _, pipeline)| pipeline.is_built())
            .count()
    }

    #[cfg(test)]
    pub(crate) fn probe_all(&self) -> Vec<(String, std::time::Duration)> {
        self.pipelines
            .iter()
            .map(|(op, format, pipeline)| {
                let start = std::time::Instant::now();
                pipeline.get();
                (format!("composite {op:?} {format:?}"), start.elapsed())
            })
            .collect()
    }

    /// Records one full-screen pass of `op` into `target`. The uniform goes
    /// into the frame's uniform pool (sent before the submission that reads
    /// it), not a buffer of its own written through a staging copy.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn run(
        &self,
        device: &wgpu::Device,
        uniforms: &mut crate::exec::UniformPool,
        encoder: &mut wgpu::CommandEncoder,
        op: Op,
        uniform: &OpUniform,
        a: &wgpu::TextureView,
        b: Option<&wgpu::TextureView>,
        target: &wgpu::TextureView,
        format: wgpu::TextureFormat,
        viewport: Option<[f32; 4]>,
    ) {
        self.run_with_coverage(
            device, uniforms, encoder, op, uniform, a, b, None, target, format, viewport, None,
        );
    }

    /// [`Self::run`] with a path mask coverage canvas bound.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn run_with_coverage(
        &self,
        device: &wgpu::Device,
        uniforms: &mut crate::exec::UniformPool,
        encoder: &mut wgpu::CommandEncoder,
        op: Op,
        uniform: &OpUniform,
        a: &wgpu::TextureView,
        b: Option<&wgpu::TextureView>,
        coverage: Option<&wgpu::TextureView>,
        target: &wgpu::TextureView,
        format: wgpu::TextureFormat,
        viewport: Option<[f32; 4]>,
        scissor: Option<[u32; 4]>,
    ) {
        // A 256-byte-aligned range of a pooled chunk (`UniformPool::put`),
        // the same bytes the op's own buffer held.
        let (buffer, offset) = uniforms.put(device, bytes_of(uniform));
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("pm composite op"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &buffer,
                        offset,
                        size: wgpu::BufferSize::new(size_of::<OpUniform>() as u64),
                    }),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(a),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(b.unwrap_or(a)),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(
                        coverage.unwrap_or(&self.no_coverage),
                    ),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::Sampler(&self.coverage_sampler),
                },
            ],
        });
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("pm composite op"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: if scissor.is_some() {
                        wgpu::LoadOp::Load
                    } else {
                        wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT)
                    },
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        if let Some([x, y, w, h]) = viewport {
            pass.set_viewport(x, y, w, h, 0.0, 1.0);
        }
        if let Some([x, y, w, h]) = scissor {
            pass.set_scissor_rect(x, y, w, h);
        }
        pass.set_pipeline(self.get(op, format));
        pass.set_bind_group(0, &bind, &[]);
        pass.draw(0..4, 0..1);
    }
}
