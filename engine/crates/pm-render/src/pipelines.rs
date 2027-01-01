//! Compiled pipelines and the uniform layouts they read.

use std::sync::{Arc, Mutex, OnceLock};

/// A pipeline compiled on first use. The factory owns only handles from its
/// device; neither it nor the device keeps a reference to this wrapper.
pub(crate) struct LazyPipeline<P> {
    pipeline: OnceLock<P>,
    create: Mutex<Option<Box<dyn FnOnce() -> P + Send>>>,
}

pub(crate) type LazyRenderPipeline = LazyPipeline<wgpu::RenderPipeline>;
pub(crate) type LazyComputePipeline = LazyPipeline<wgpu::ComputePipeline>;
pub(crate) type LazyShaderModule = LazyPipeline<wgpu::ShaderModule>;

impl<P> LazyPipeline<P> {
    pub(crate) fn new(create: impl FnOnce() -> P + Send + 'static) -> Self {
        Self {
            pipeline: OnceLock::new(),
            create: Mutex::new(Some(Box::new(create))),
        }
    }

    pub(crate) fn get(&self) -> &P {
        self.pipeline.get_or_init(|| {
            // OnceLock admits one initializer. Take the factory before running
            // it so its captured device, module, and layout handles drop as
            // soon as the new pipeline has been installed.
            let create = self
                .create
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
                .expect("a lazy pipeline initializes only once");
            pm_perf::stall::stall(pm_perf::stall::Stage::Shader);
            create()
        })
    }

    pub(crate) fn is_built(&self) -> bool {
        self.pipeline.get().is_some()
    }
}

/// Dynamic uniform offsets are aligned to this (Metal's 256-byte rule).
pub const UNIFORM_STRIDE: u64 = 256;

/// `Quad` in `quad.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct QuadUniform {
    pub m: [[f32; 4]; 3],
    pub res: [f32; 4],
    pub uv: [f32; 4],
    pub color: [f32; 4],
    // Scene parameters, or physical source bounds in fs_draw_bounded.
    pub scene: [f32; 4],
}

/// `Fill` in `composite.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct FillUniform {
    pub stops: [[f32; 4]; 8],
    pub params: [f32; 4],
    pub view: [f32; 4],
    /// x: 1 when the working encoding is linear light.
    pub flags: [f32; 4],
}

/// `Params` in `source.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct SourceUniform {
    pub a: [u32; 4],
    pub b: [u32; 4],
    pub c: [u32; 4],
    pub origin: [f32; 4],
    pub m: [[f32; 4]; 3],
    pub p: [[f32; 4]; 3],
    pub matte: [f32; 4],
    /// HDR input tone mapping: x is the content peak in cd/m² (L_HDR).
    pub hdr: [f32; 4],
    /// An HDR source's tone mapping into an SDR project: x the
    /// `pm_color::cst::TONE_MAPPING` index, y Highlight Desaturation.
    pub tone: [f32; 4],
    /// Raw YUV normalization: sample maximum, luma offset and divisor,
    /// chroma offset. The next vector holds the chroma divisor.
    pub codes: [f32; 4],
    pub chroma_divisor: [f32; 4],
}

impl SourceUniform {
    /// The samples are working values as they stand: `identity` in
    /// `source.wgsl`'s `to_working`.
    fn is_identity(&self) -> bool {
        self.a[1] == 0 && self.a[2] == 0 && self.c[3] == 0
    }
}

/// `source.wgsl` and what it calls; the plain pass leaves out every transfer,
/// gamut and tone curve, which an identity reading never comes to.
fn source_code(plain: bool) -> String {
    let source = include_str!("shaders/source.wgsl");
    if !plain {
        return format!(
            "{}\n{}\n{}\n{}\n{source}",
            pm_color::wgsl::COLOR,
            pm_color::tonemap::wgsl(),
            pm_color::cst::tone_wgsl(),
            pm_color::camera_log::wgsl(),
        );
    }
    let mut code = format!("{}\n", pm_color::wgsl::COLOR);
    let mut color = false;
    for line in source.lines() {
        match line.trim() {
            "// COLOR" => color = true,
            "// END COLOR" => color = false,
            _ if !color => code.extend([line, "\n"]),
            _ => {}
        }
    }
    // The identity is all that is left of `to_working`.
    let left = "    if (identity) {\n        return c;\n    }\n}";
    assert!(code.contains(left), "source.wgsl's to_working changed");
    code.replace(left, "    return c;\n}")
}

/// The bytes of a plain `repr(C)` value.
pub fn bytes_of<T: Copy>(value: &T) -> &[u8] {
    // SAFETY: only used with the repr(C) uniform structs above, which hold
    // f32 and u32 fields without padding.
    unsafe { std::slice::from_raw_parts((value as *const T).cast::<u8>(), size_of::<T>()) }
}

/// How a pass blends its draws into the target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PassBlend {
    /// Premultiplied source-over (`ONE, ONE_MINUS_SRC_ALPHA`).
    Over,
    /// Accumulation (`ONE, ONE`): motion-blur samples.
    Additive,
}

/// Every 2D pipeline, for both working formats.
pub struct Pipelines {
    pub(crate) direct_group_target: bool,
    pub(crate) direct_group_draws: std::sync::atomic::AtomicU64,
    pub(crate) effect_output_bounds: bool,
    pub quad_layout: wgpu::BindGroupLayout,
    pub texture_layout: wgpu::BindGroupLayout,
    pub fill_layout: wgpu::BindGroupLayout,
    pub source_layout: wgpu::BindGroupLayout,
    pub depth_layout: wgpu::BindGroupLayout,
    pub linear: wgpu::Sampler,
    id_draw: LazyRenderPipeline,
    id_solid: LazyRenderPipeline,
    id_3d: LazyRenderPipeline,
    /// The compositing passes (`crate::composite`).
    pub(crate) ops: crate::composite::gpu::OpPipelines,
    draw: [Arc<LazyRenderPipeline>; 3],
    draw_bounded: [Arc<LazyRenderPipeline>; 3],
    scene: [Arc<LazyRenderPipeline>; 3],
    scene_add: [Arc<LazyRenderPipeline>; 3],
    rect: [Arc<LazyRenderPipeline>; 3],
    solid: [Arc<LazyRenderPipeline>; 3],
    draw_add: [Arc<LazyRenderPipeline>; 3],
    rect_add: [Arc<LazyRenderPipeline>; 3],
    solid_add: [Arc<LazyRenderPipeline>; 3],
    background: [Arc<LazyRenderPipeline>; 3],
    flip: [Arc<LazyRenderPipeline>; 3],
    source: [Arc<LazyComputePipeline>; 3],
    plain_source: [Arc<LazyComputePipeline>; 3],
    /// See [`crate::Renderer::set_plain_sources`].
    pub(crate) plain_sources: bool,
    /// Level 2 sampling (`crate::sampling`).
    pub(crate) resample: crate::sampling::gpu::Resampler,
}

/// Formats a 2D target can have: the two working formats, and 8-bit
/// (the 3D pass resolves into it).
const TARGET_FORMATS: [wgpu::TextureFormat; 3] = [
    wgpu::TextureFormat::Rgba16Float,
    wgpu::TextureFormat::Rgba32Float,
    wgpu::TextureFormat::Rgba8Unorm,
];

fn format_index(format: wgpu::TextureFormat) -> usize {
    TARGET_FORMATS
        .iter()
        .position(|f| *f == format)
        .expect("a 2D target format")
}

impl Pipelines {
    pub fn new(device: &wgpu::Device) -> Pipelines {
        // Keep polygon coverage out of textured draws and circle math out of rectangles.
        const QUAD: &str = include_str!("shaders/quad.wgsl");
        const SAMPLE: &str = include_str!("shaders/sample_quad.wgsl");
        const VERTEX: &str = include_str!("shaders/solid_vertex.wgsl");
        const POLYGON: &str = include_str!("shaders/polygon.wgsl");
        const FULL: &str = "fn store_color(c: vec4<f32>) -> vec4<f32> { return c; }";
        const HALF: &str =
            "fn store_color(c: vec4<f32>) -> vec4<f32> { return pm_scene_half_color(c); }";
        let lazy_module = |label: &'static str, code: String| {
            let device = device.clone();
            Arc::new(LazyShaderModule::new(move || {
                device.create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some(label),
                    source: wgpu::ShaderSource::Wgsl(code.into()),
                })
            }))
        };
        let composite = format!(
            "{}\n{QUAD}{SAMPLE}{}",
            pm_color::wgsl::COLOR,
            include_str!("shaders/composite.wgsl")
        );
        let solid = format!(
            "{QUAD}{VERTEX}{POLYGON}{}",
            include_str!("shaders/rounded.wgsl")
        );
        let rect = format!("{QUAD}{POLYGON}{}", include_str!("shaders/rect.wgsl"));
        let rect_vertex = lazy_module("pm-render rectangle vertex", format!("{QUAD}{VERTEX}"));
        let variants = |label, source: String| {
            let full = lazy_module(label, format!("{source}\n{FULL}"));
            let device = device.clone();
            let half = Arc::new(LazyShaderModule::new(move || {
                let code = format!(
                    "{}\n{source}\n{HALF}",
                    crate::nearest_half::NEAREST_HALF_WGSL
                );
                device.create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some("pm-render half-float 2D"),
                    source: wgpu::ShaderSource::Wgsl(code.into()),
                })
            }));
            [full, half]
        };
        let [composite, composite_half] = variants("pm-render composite", composite);
        let [solid, solid_half] = variants("pm-render analytic solid", solid);
        let [rect, rect_half] = variants("pm-render rectangle fragment", rect);
        let uniform = |binding, visibility, dynamic, size: u64| wgpu::BindGroupLayoutEntry {
            binding,
            visibility,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: dynamic,
                min_binding_size: wgpu::BufferSize::new(size),
            },
            count: None,
        };
        let resample = crate::sampling::gpu::Resampler::new(device);
        let quad_layout = wgpu::BindGroupLayout::clone(resample.uniform_layout());
        let texture_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("pm texture"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let fill_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("pm fill"),
            entries: &[uniform(
                2,
                wgpu::ShaderStages::FRAGMENT,
                true,
                size_of::<FillUniform>() as u64,
            )],
        });
        // Today's texture parameters: LINEAR min and mag, CLAMP_TO_EDGE, no mipmaps.
        let linear = device.create_sampler(&crate::effects::program::sampler_descriptor());
        let layout_with = |groups: &[&wgpu::BindGroupLayout]| {
            let groups: Vec<Option<&wgpu::BindGroupLayout>> =
                groups.iter().map(|g| Some(*g)).collect();
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: None,
                bind_group_layouts: &groups,
                immediate_size: 0,
            })
        };
        let draw_layout = layout_with(&[&quad_layout, &texture_layout]);
        let solid_layout = layout_with(&[&quad_layout]);
        let background_layout = layout_with(&[&quad_layout, &fill_layout]);
        let over = wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                operation: wgpu::BlendOperation::Add,
            },
        };
        let add = wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
        };
        let scene_module = Arc::new(OnceLock::<wgpu::ShaderModule>::new());
        let blended = |layout: &wgpu::PipelineLayout,
                       entry: &'static str,
                       format: wgpu::TextureFormat,
                       blend: wgpu::BlendState| {
            let device = device.clone();
            let half = format == wgpu::TextureFormat::Rgba16Float;
            let (vertex_shader, fragment_shader, vertex_entry) = match entry {
                "fs_solid" => (&solid, if half { &solid_half } else { &solid }, "vs_solid"),
                "fs_rect" => (
                    &rect_vertex,
                    if half { &rect_half } else { &rect },
                    "vs_solid",
                ),
                _ => (
                    &composite,
                    if half { &composite_half } else { &composite },
                    "vs",
                ),
            };
            let (vertex_shader, fragment_shader) = (vertex_shader.clone(), fragment_shader.clone());
            let layout = layout.clone();
            let scene_module = scene_module.clone();
            LazyRenderPipeline::new(move || {
                // A linear 3D source compiles the scene output curve; an
                // RGBA16F target stores the nearest half of each value.
                let fragment_shader = if entry == "fs_scene" {
                    scene_module
                        .get_or_init(|| {
                            device.create_shader_module(wgpu::ShaderModuleDescriptor {
                                label: Some("pm-render scene composite"),
                                source: wgpu::ShaderSource::Wgsl(
                                    format!(
                                        "{}\n{}\n{}\n{}{}\n{}",
                                        pm_color::wgsl::COLOR,
                                        crate::nearest_half::NEAREST_HALF_WGSL,
                                        include_str!("shaders/scene_output.wgsl"),
                                        QUAD,
                                        SAMPLE,
                                        include_str!("shaders/scene_quad.wgsl")
                                    )
                                    .into(),
                                ),
                            })
                        })
                        .clone()
                } else {
                    fragment_shader.get().clone()
                };
                let vertex_shader = if entry == "fs_scene" {
                    fragment_shader.clone()
                } else {
                    vertex_shader.get().clone()
                };
                device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some(entry),
                    layout: Some(&layout),
                    vertex: wgpu::VertexState {
                        module: &vertex_shader,
                        entry_point: Some(vertex_entry),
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
                        module: &fragment_shader,
                        entry_point: Some(if half && entry == "fs_scene" {
                            "fs_scene_half"
                        } else {
                            entry
                        }),
                        compilation_options: Default::default(),
                        targets: &[Some(wgpu::ColorTargetState {
                            format,
                            blend: Some(blend),
                            write_mask: wgpu::ColorWrites::ALL,
                        })],
                    }),
                    multiview_mask: None,
                    cache: None,
                })
            })
        };
        let pipeline =
            |layout: &wgpu::PipelineLayout, entry: &'static str, format: wgpu::TextureFormat| {
                blended(layout, entry, format, over)
            };
        let draw = TARGET_FORMATS.map(|f| pipeline(&draw_layout, "fs_draw", f));
        let draw_bounded = TARGET_FORMATS.map(|f| pipeline(&draw_layout, "fs_draw_bounded", f));
        let scene = TARGET_FORMATS.map(|f| pipeline(&draw_layout, "fs_scene", f));
        let scene_add = TARGET_FORMATS.map(|f| blended(&draw_layout, "fs_scene", f, add));
        let rect = TARGET_FORMATS.map(|f| pipeline(&solid_layout, "fs_rect", f));
        let solid = TARGET_FORMATS.map(|f| pipeline(&solid_layout, "fs_solid", f));
        let draw_add = TARGET_FORMATS.map(|f| blended(&draw_layout, "fs_draw", f, add));
        let rect_add = TARGET_FORMATS.map(|f| blended(&solid_layout, "fs_rect", f, add));
        let solid_add = TARGET_FORMATS.map(|f| blended(&solid_layout, "fs_solid", f, add));
        let background = TARGET_FORMATS.map(|f| pipeline(&background_layout, "fs_background", f));
        let flip_pipeline = |format: wgpu::TextureFormat| {
            let device = device.clone();
            let composite = composite.clone();
            let draw_layout = draw_layout.clone();
            LazyRenderPipeline::new(move || {
                let composite = composite.get();
                device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some("fs_flip"),
                    layout: Some(&draw_layout),
                    vertex: wgpu::VertexState {
                        module: composite,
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
                        module: composite,
                        entry_point: Some("fs_flip"),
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
            })
        };
        let flip = TARGET_FORMATS.map(flip_pipeline);

        let tex = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let storage = |format| wgpu::BindGroupLayoutEntry {
            binding: 3,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::StorageTexture {
                access: wgpu::StorageTextureAccess::WriteOnly,
                format,
                view_dimension: wgpu::TextureViewDimension::D2,
            },
            count: None,
        };
        let source_entries = |format| {
            [
                tex(0),
                tex(1),
                uniform(
                    2,
                    wgpu::ShaderStages::COMPUTE,
                    false,
                    size_of::<SourceUniform>() as u64,
                ),
                storage(format),
                tex(4),
            ]
        };
        let source_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("pm source f16"),
            entries: &source_entries(wgpu::TextureFormat::Rgba16Float),
        });
        let source_layout_f32 = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("pm source f32"),
            entries: &source_entries(wgpu::TextureFormat::Rgba32Float),
        });
        let source_layout_rgba8 =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("pm source rgba8"),
                entries: &source_entries(wgpu::TextureFormat::Rgba8Unorm),
            });
        let sources = [
            (
                wgpu::TextureFormat::Rgba16Float,
                "rgba16float",
                "16u",
                &source_layout,
            ),
            (
                wgpu::TextureFormat::Rgba32Float,
                "rgba32float",
                "32u",
                &source_layout_f32,
            ),
            (
                wgpu::TextureFormat::Rgba8Unorm,
                "rgba8unorm",
                "8u",
                &source_layout_rgba8,
            ),
        ];
        let source_pass = |plain: bool, (_, name, bits, layout)| {
            let device = device.clone();
            let pipeline_layout = layout_with(&[layout]);
            LazyComputePipeline::new(move || {
                let code = source_code(plain)
                    .replace("OUT_FORMAT", name)
                    .replace("OUT_BITS", bits);
                let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some("pm-render source"),
                    source: wgpu::ShaderSource::Wgsl(code.into()),
                });
                device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some("pm-render source"),
                    layout: Some(&pipeline_layout),
                    module: &module,
                    entry_point: Some("main"),
                    compilation_options: Default::default(),
                    cache: None,
                })
            })
        };
        let source = sources.map(|of| source_pass(false, of));
        let plain_source = sources.map(|of| source_pass(true, of));
        // The depth and id surface (compiled lazily on first depth_id request).
        let id_module = lazy_module("pm-render id", include_str!("shaders/id.wgsl").to_owned());
        let depth_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("pm depth"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            }],
        });
        let id_pipeline = |layout: &wgpu::PipelineLayout, entry: &'static str| {
            let device = device.clone();
            let layout = layout.clone();
            let id_module = id_module.clone();
            LazyRenderPipeline::new(move || {
                let id_module = id_module.get();
                device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some(entry),
                    layout: Some(&layout),
                    vertex: wgpu::VertexState {
                        module: id_module,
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
                        module: id_module,
                        entry_point: Some(entry),
                        compilation_options: Default::default(),
                        targets: &[Some(wgpu::ColorTargetState {
                            format: wgpu::TextureFormat::Rgba16Float,
                            blend: None,
                            write_mask: wgpu::ColorWrites::ALL,
                        })],
                    }),
                    multiview_mask: None,
                    cache: None,
                })
            })
        };
        let id_draw = id_pipeline(&draw_layout, "fs_id_draw");
        let id_solid = id_pipeline(&solid_layout, "fs_id_solid");
        let id_3d = id_pipeline(
            &layout_with(&[&quad_layout, &texture_layout, &depth_layout]),
            "fs_id_3d",
        );
        Pipelines {
            ops: crate::composite::gpu::OpPipelines::new(device),
            resample,
            depth_layout,
            id_draw,
            id_solid,
            id_3d,
            quad_layout,
            texture_layout,
            fill_layout,
            source_layout,
            linear,
            draw: draw.map(Arc::new),
            direct_group_target: std::env::var_os("PM_DIRECT_GROUP_TARGET")
                .is_none_or(|v| v != "0"),
            direct_group_draws: Default::default(),
            effect_output_bounds: std::env::var_os("PM_EFFECT_OUTPUT_BOUNDS")
                .is_none_or(|v| v != "0"),
            draw_bounded: draw_bounded.map(Arc::new),
            scene: scene.map(Arc::new),
            scene_add: scene_add.map(Arc::new),
            rect: rect.map(Arc::new),
            solid: solid.map(Arc::new),
            draw_add: draw_add.map(Arc::new),
            rect_add: rect_add.map(Arc::new),
            solid_add: solid_add.map(Arc::new),
            background: background.map(Arc::new),
            flip: flip.map(Arc::new),
            source: source.map(Arc::new),
            plain_source: plain_source.map(Arc::new),
            plain_sources: false,
        }
    }

    pub fn draw(&self, format: wgpu::TextureFormat) -> &wgpu::RenderPipeline {
        self.draw[format_index(format)].get()
    }

    pub fn draw_bounded(&self, format: wgpu::TextureFormat) -> &wgpu::RenderPipeline {
        self.draw_bounded[format_index(format)].get()
    }

    pub fn solid(&self, format: wgpu::TextureFormat) -> &wgpu::RenderPipeline {
        self.solid[format_index(format)].get()
    }

    /// [`Self::draw`] with a pass's blending.
    pub fn draw_with(
        &self,
        format: wgpu::TextureFormat,
        blend: PassBlend,
    ) -> &wgpu::RenderPipeline {
        match blend {
            PassBlend::Over => self.draw[format_index(format)].get(),
            PassBlend::Additive => self.draw_add[format_index(format)].get(),
        }
    }

    /// The scene output curve is compiled only when a linear 3D source draws.
    pub fn scene_with(
        &self,
        format: wgpu::TextureFormat,
        blend: PassBlend,
    ) -> &wgpu::RenderPipeline {
        match blend {
            PassBlend::Over => self.scene[format_index(format)].get(),
            PassBlend::Additive => self.scene_add[format_index(format)].get(),
        }
    }

    /// [`Self::solid`] with a pass's blending.
    pub fn solid_with(
        &self,
        format: wgpu::TextureFormat,
        blend: PassBlend,
    ) -> &wgpu::RenderPipeline {
        match blend {
            PassBlend::Over => self.solid[format_index(format)].get(),
            PassBlend::Additive => self.solid_add[format_index(format)].get(),
        }
    }

    /// Exact area coverage for square-corner solids, without the disk shader.
    pub fn rect_with(
        &self,
        format: wgpu::TextureFormat,
        blend: PassBlend,
    ) -> &wgpu::RenderPipeline {
        match blend {
            PassBlend::Over => self.rect[format_index(format)].get(),
            PassBlend::Additive => self.rect_add[format_index(format)].get(),
        }
    }

    pub fn background(&self, format: wgpu::TextureFormat) -> &wgpu::RenderPipeline {
        self.background[format_index(format)].get()
    }

    /// The exact row flip from GL row order into a top-down target.
    pub fn flip(&self, format: wgpu::TextureFormat) -> &wgpu::RenderPipeline {
        self.flip[format_index(format)].get()
    }

    /// Compiles the deferred 2D pipelines every drawn frame at `format`
    /// uses (quads, solids, the row flip, the background), ahead of the
    /// frame that would otherwise compile them.
    pub fn prewarm(&self, format: wgpu::TextureFormat) {
        let i = format_index(format);
        for pipeline in [
            &self.draw[i],
            &self.rect[i],
            &self.flip[i],
            &self.background[i],
        ] {
            pipeline.get();
        }
    }

    /// Working-format pipelines that can first appear after a cut, until it
    /// is told to stop.
    pub(crate) fn prewarm_variants(
        &self,
        format: wgpu::TextureFormat,
    ) -> impl FnOnce(&std::sync::atomic::AtomicBool) + Send + use<> {
        let i = format_index(format);
        let pipelines = [
            &self.draw[i],
            &self.rect[i],
            &self.flip[i],
            &self.background[i],
            &self.draw_bounded[i],
            &self.draw_add[i],
            &self.solid[i],
            &self.solid_add[i],
            &self.rect_add[i],
            &self.scene[i],
            &self.scene_add[i],
        ]
        .map(Arc::clone);
        move |stop| {
            for pipeline in pipelines {
                if stop.load(std::sync::atomic::Ordering::Relaxed) {
                    return;
                }
                pipeline.get();
            }
        }
    }

    pub fn id_draw(&self) -> &wgpu::RenderPipeline {
        self.id_draw.get()
    }

    pub fn id_solid(&self) -> &wgpu::RenderPipeline {
        self.id_solid.get()
    }

    pub fn id_3d(&self) -> &wgpu::RenderPipeline {
        self.id_3d.get()
    }

    /// The pass that does `reading` into `format`.
    pub(crate) fn source(
        &self,
        format: wgpu::TextureFormat,
        reading: &SourceUniform,
    ) -> &wgpu::ComputePipeline {
        let passes = if self.plain_sources && reading.is_identity() {
            &self.plain_source
        } else {
            &self.source
        };
        passes[format_index(format)].get()
    }

    /// Makes the source pass for `format`, unless it is there. It reads every
    /// transfer, gamut and tone curve, and a Vulkan driver takes seconds over
    /// it: a host has it made before a picture needs it. The plain pass comes
    /// first if it is used.
    pub(crate) fn prewarm_source(
        &self,
        format: wgpu::TextureFormat,
    ) -> Option<impl FnOnce() + Send + use<>> {
        let source = self.source[format_index(format)].clone();
        let plain = self.plain_sources.then(|| self.plain_source[format_index(format)].clone());
        (!source.is_built()).then_some(move || {
            if let Some(plain) = plain {
                plain.get();
            }
            source.get();
        })
    }

    #[cfg(test)]
    fn initialized_2d_pipelines(&self) -> usize {
        [
            &self.draw,
            &self.rect,
            &self.solid,
            &self.draw_add,
            &self.rect_add,
            &self.solid_add,
            &self.background,
            &self.flip,
        ]
        .into_iter()
        .flat_map(|variants| variants.iter())
        .filter(|pipeline| pipeline.is_built())
        .count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn fixed_2d_variants_compile_once_on_demand() {
        let gpu = pm_gpu::Gpu::new("lazy pipeline probe").unwrap();
        let start = Instant::now();
        let pipelines = Pipelines::new(&gpu.device);
        let construction = start.elapsed();
        assert_eq!(pipelines.initialized_2d_pipelines(), 0);

        let start = Instant::now();
        let first = pipelines.solid(wgpu::TextureFormat::Rgba16Float);
        let first_use = start.elapsed();
        assert_eq!(pipelines.initialized_2d_pipelines(), 1);
        let start = Instant::now();
        let again = pipelines.solid(wgpu::TextureFormat::Rgba16Float);
        let repeat = start.elapsed();
        assert!(std::ptr::eq(first, again));
        assert_eq!(pipelines.initialized_2d_pipelines(), 1);

        pipelines.solid_with(wgpu::TextureFormat::Rgba32Float, PassBlend::Additive);
        assert_eq!(pipelines.initialized_2d_pipelines(), 2);
        eprintln!(
            "lazy 2D pipelines: construct={construction:?} first={first_use:?} repeat={repeat:?} built=2/24"
        );

        let captured = std::sync::Arc::new(());
        let weak = std::sync::Arc::downgrade(&captured);
        let handle = first.clone();
        let one_shot = LazyRenderPipeline::new(move || {
            std::hint::black_box(&captured);
            handle
        });
        assert!(weak.upgrade().is_some());
        let cached = one_shot.get();
        assert!(
            weak.upgrade().is_none(),
            "the finished factory kept its captures"
        );
        assert!(std::ptr::eq(cached, one_shot.get()));
    }

    #[test]
    fn prewarm_compiles_one_formats_frame_pipelines_only() {
        let gpu = pm_gpu::Gpu::new("lazy pipeline prewarm").unwrap();
        let pipelines = Pipelines::new(&gpu.device);
        pipelines.prewarm(wgpu::TextureFormat::Rgba16Float);
        assert_eq!(pipelines.initialized_2d_pipelines(), 4);
        pipelines.draw(wgpu::TextureFormat::Rgba16Float);
        pipelines.flip(wgpu::TextureFormat::Rgba16Float);
        assert_eq!(
            pipelines.initialized_2d_pipelines(),
            4,
            "a frame recompiled them"
        );
        pipelines.prewarm(wgpu::TextureFormat::Rgba16Float);
        assert_eq!(pipelines.initialized_2d_pipelines(), 4);
    }

    #[test]
    fn probe_first_use_of_every_deferred_render_pipeline() {
        let gpu = pm_gpu::Gpu::new("lazy pipeline family probe").unwrap();
        let pipelines = Pipelines::new(&gpu.device);
        let text = crate::text::gpu::TextGpu::new(&gpu.device);
        let built = || {
            pipelines.initialized_2d_pipelines()
                + pipelines.ops.built_count()
                + pipelines.ops.path_masks.built_count()
                + pipelines.resample.built_count()
                + text.built_count()
        };
        assert_eq!(built(), 0, "constructors compiled a deferred pipeline");
        let mut times: Vec<(String, std::time::Duration)> = Vec::new();
        macro_rules! timed {
            ($name:expr, $pipeline:expr) => {{
                let start = Instant::now();
                std::hint::black_box($pipeline);
                times.push(($name, start.elapsed()));
            }};
        }
        for format in TARGET_FORMATS {
            timed!(format!("2D draw {format:?}"), pipelines.draw(format));
            timed!(
                format!("2D rectangle {format:?}"),
                pipelines.rect_with(format, PassBlend::Over)
            );
            timed!(format!("2D solid {format:?}"), pipelines.solid(format));
            timed!(
                format!("2D draw additive {format:?}"),
                pipelines.draw_with(format, PassBlend::Additive)
            );
            timed!(
                format!("2D rectangle additive {format:?}"),
                pipelines.rect_with(format, PassBlend::Additive)
            );
            timed!(
                format!("2D solid additive {format:?}"),
                pipelines.solid_with(format, PassBlend::Additive)
            );
            timed!(
                format!("2D background {format:?}"),
                pipelines.background(format)
            );
            timed!(format!("2D flip {format:?}"), pipelines.flip(format));
        }
        assert_eq!(pipelines.initialized_2d_pipelines(), 24);
        times.extend(pipelines.ops.probe_all());
        times.extend(pipelines.ops.path_masks.probe_all());
        times.extend(pipelines.resample.probe_all());
        times.extend(text.probe_all());
        // 24 2D, 24 composite (8 ops, including 2.5D DOF), 6 resample draws
        // and nine mip writers (four batch sizes for each float format,
        // one for RGBA8), plus path masks and six text pipelines.
        assert_eq!(times.len(), 82);
        assert_eq!(built(), times.len());
        for (name, duration) in times {
            eprintln!("lazy pipeline first use: {name}={duration:?}");
        }
    }
}
