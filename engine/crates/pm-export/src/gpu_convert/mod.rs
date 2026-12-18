//! GPU encoder-input conversion pass (Wave 1a compact readback & Wave 1b
//! zero-copy IOSurface `CVPixelBuffer` output).
//!
//! Renders top-down premultiplied working RGBA textures (`Rgba8Unorm`,
//! `Rgba16Float`, `Rgba32Float`) directly into integer encoder-input planes
//! (`420v`, `x420`, `v0a8`, `v216`, `y416`) matching `crate::convert` and
//! `crate::hdr`, plus GPU HDR `FrameLight` reduction and GPU box-filter preview
//! downsampling.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::Error;
use crate::convert::{
    Chroma, ConvertParams, EncoderInput, FrameLight, Plane, PlaneData, WorkingFrame, convert_tagged,
};
use crate::settings::{AlphaOutput, ChromaLocation, ColorTags, InputFormat, WorkingEncoding};
use pm_color::dither;

/// Number of concurrent in-flight slots supported by [`GpuConverter`].
pub const SLOTS: usize = 2;

const CONVERT_WGSL: &str = include_str!("convert.wgsl");
const LIGHT_WGSL: &str = include_str!("light.wgsl");
const PREVIEW_WGSL: &str = include_str!("preview.wgsl");

#[repr(C)]
#[derive(Clone, Copy)]
struct ConvertUniforms {
    width: u32,
    height: u32,
    format: u32,
    working: u32,
    alpha_mode: u32,
    color_mode: u32,
    chroma_mode: u32,
    dither_on: u32,
    ox0: u32,
    oy0: u32,
    ox1: u32,
    oy1: u32,
    ox2: u32,
    oy2: u32,
    white_nits: f32,
    peak_nits: f32,
    hlg_gamma_exp: f32,
    luma_lo: f32,
    luma_hi: f32,
    chroma_lo: f32,
    chroma_hi: f32,
    _pad0: u32,
    _pad1: u32,
    _pad2: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct LightUniforms {
    width: u32,
    height: u32,
    working: u32,
    alpha_mode: u32,
    white_nits: f32,
    cap_nits: f32,
    groups_x: u32,
    _pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct PreviewUniforms {
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
}

fn bytes_of<T: Copy>(value: &T) -> &[u8] {
    // SAFETY: T is a repr(C) plain-old-data struct with no uninitialized padding.
    unsafe { std::slice::from_raw_parts((value as *const T).cast::<u8>(), size_of::<T>()) }
}

fn align_copy_bpr(bytes: u32) -> u32 {
    let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    bytes.div_ceil(align) * align
}

/// Plane layout on the GPU for one VideoToolbox encoder-input format:
/// `(width, height, texture_format, bytes_per_texel, samples_per_row, wide_u16)`.
#[derive(Clone, Copy, Debug)]
struct GpuPlaneDesc {
    width: u32,
    height: u32,
    format: wgpu::TextureFormat,
    bytes_per_texel: u32,
    row_samples: usize,
    wide: bool,
}

fn gpu_planes(format: InputFormat, width: u32, height: u32) -> Option<Vec<GpuPlaneDesc>> {
    let w = width as usize;
    Some(match format {
        InputFormat::V420 => vec![
            GpuPlaneDesc {
                width,
                height,
                format: wgpu::TextureFormat::R8Uint,
                bytes_per_texel: 1,
                row_samples: w,
                wide: false,
            },
            GpuPlaneDesc {
                width: width / 2,
                height: height / 2,
                format: wgpu::TextureFormat::Rg8Uint,
                bytes_per_texel: 2,
                row_samples: w,
                wide: false,
            },
        ],
        InputFormat::X420 => vec![
            GpuPlaneDesc {
                width,
                height,
                format: wgpu::TextureFormat::R16Uint,
                bytes_per_texel: 2,
                row_samples: w,
                wide: true,
            },
            GpuPlaneDesc {
                width: width / 2,
                height: height / 2,
                format: wgpu::TextureFormat::Rg16Uint,
                bytes_per_texel: 4,
                row_samples: w,
                wide: true,
            },
        ],
        InputFormat::V0a8 => vec![
            GpuPlaneDesc {
                width,
                height,
                format: wgpu::TextureFormat::R8Uint,
                bytes_per_texel: 1,
                row_samples: w,
                wide: false,
            },
            GpuPlaneDesc {
                width: width / 2,
                height: height / 2,
                format: wgpu::TextureFormat::Rg8Uint,
                bytes_per_texel: 2,
                row_samples: w,
                wide: false,
            },
            GpuPlaneDesc {
                width,
                height,
                format: wgpu::TextureFormat::R8Uint,
                bytes_per_texel: 1,
                row_samples: w,
                wide: false,
            },
        ],
        InputFormat::V216 => vec![GpuPlaneDesc {
            width: width / 2,
            height,
            format: wgpu::TextureFormat::Rgba16Uint,
            bytes_per_texel: 8,
            row_samples: w * 2,
            wide: true,
        }],
        InputFormat::Y416 => vec![GpuPlaneDesc {
            width,
            height,
            format: wgpu::TextureFormat::Rgba16Uint,
            bytes_per_texel: 8,
            row_samples: w * 4,
            wide: true,
        }],
        _ => return None,
    })
}

/// Parameters for one GPU encoder-input conversion.
#[derive(Clone, Copy, Debug)]
pub struct GpuConvertJob {
    pub format: InputFormat,
    pub width: u32,
    pub height: u32,
    pub working: WorkingEncoding,
    pub alpha: AlphaOutput,
    pub tags: ColorTags,
    pub chroma: Chroma,
    pub dither: bool,
    pub frame: u32,
}

impl GpuConvertJob {
    pub fn supported(format: InputFormat) -> bool {
        matches!(
            format,
            InputFormat::V420
                | InputFormat::X420
                | InputFormat::V0a8
                | InputFormat::V216
                | InputFormat::Y416
        )
    }

    fn uniforms(&self) -> Result<ConvertUniforms, Error> {
        let format_id = match self.format {
            InputFormat::V420 => 0,
            InputFormat::X420 => 1,
            InputFormat::V0a8 => 2,
            InputFormat::V216 => 3,
            InputFormat::Y416 => 4,
            other => {
                return Err(Error::InvalidSpec(format!(
                    "GPU encoder-input conversion does not support {other:?}"
                )));
            }
        };
        let working = match self.working {
            WorkingEncoding::Standard => 0,
            WorkingEncoding::Linear => 1,
        };
        let alpha_mode = match self.alpha {
            AlphaOutput::None => 0,
            AlphaOutput::Straight => 1,
            AlphaOutput::Premultiplied => 2,
        };
        let (color_mode, white_nits, peak_nits, hlg_gamma_exp) = match self.tags {
            ColorTags::Rec2100Pq { white_nits, .. } => (1u32, f32::from(white_nits), 10_000.0, 0.0),
            ColorTags::Rec2100Hlg {
                white_nits,
                peak_nits,
                ..
            } => {
                let gamma = 1.2 + 0.42 * (f64::from(peak_nits) / 1000.0).log10();
                (
                    2u32,
                    f32::from(white_nits),
                    f32::from(peak_nits),
                    ((1.0 - gamma) / gamma) as f32,
                )
            }
            _ => (0u32, 0.0, 0.0, 0.0),
        };
        let chroma_mode = match (self.chroma, self.tags.chroma_location()) {
            (Chroma::Footage, _) => 2u32,
            (Chroma::Filtered, ChromaLocation::TopLeft) => 1u32,
            (Chroma::Filtered, ChromaLocation::Left) => 0u32,
        };
        let shift = |ch: u32| -> (u32, u32) {
            let h = dither::hash_u32(self.frame.wrapping_mul(4).wrapping_add(ch));
            (h & 63, (h >> 6) & 63)
        };
        let (ox0, oy0) = shift(0);
        let (ox1, oy1) = shift(1);
        let (ox2, oy2) = shift(2);

        // Matches `convert.rs::codable`.
        let (luma, chroma) = match self.format {
            InputFormat::Y416 => (
                ((256.0 - 4096.0) / 56064.0, (65264.0 - 4096.0) / 56064.0),
                ((256.0 - 32768.0) / 57344.0, (65264.0 - 32768.0) / 57344.0),
            ),
            InputFormat::V216 | InputFormat::X420 => (
                ((4.0 - 64.0) / 876.0, (1019.0 - 64.0) / 876.0),
                ((4.0 - 512.0) / 896.0, (1019.0 - 512.0) / 896.0),
            ),
            _ => (
                ((1.0 - 16.0) / 219.0, (254.0 - 16.0) / 219.0),
                ((1.0 - 128.0) / 224.0, (254.0 - 128.0) / 224.0),
            ),
        };
        let (sl, sc) = (2.0 / 219.0, 2.0 / 224.0);
        Ok(ConvertUniforms {
            width: self.width,
            height: self.height,
            format: format_id,
            working,
            alpha_mode,
            color_mode,
            chroma_mode,
            dither_on: u32::from(self.dither),
            ox0,
            oy0,
            ox1,
            oy1,
            ox2,
            oy2,
            white_nits,
            peak_nits,
            hlg_gamma_exp,
            luma_lo: (luma.0 - sl) as f32,
            luma_hi: (luma.1 + sl) as f32,
            chroma_lo: (chroma.0 - sc) as f32,
            chroma_hi: (chroma.1 + sc) as f32,
            _pad0: 0,
            _pad1: 0,
            _pad2: 0,
        })
    }
}

struct CompactPlaneSlot {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    staging: wgpu::Buffer,
    padded_bpr: u32,
    desc: GpuPlaneDesc,
}

struct LightSlot {
    uniform: wgpu::Buffer,
    partials: Option<wgpu::Buffer>,
    staging: Option<wgpu::Buffer>,
    groups: u32,
}

struct PreviewSlot {
    uniform: wgpu::Buffer,
    texture: Option<(u32, u32, wgpu::Texture, wgpu::TextureView)>,
    staging: Option<(u32, u32, u32, wgpu::Buffer)>,
}

struct SlotBuffers {
    convert_uniform: wgpu::Buffer,
    /// The shader's `inexact` mark and its readback (`decided_exactly`).
    inexact: wgpu::Buffer,
    inexact_staging: wgpu::Buffer,
    compact_key: Option<(InputFormat, u32, u32)>,
    compact_planes: Vec<CompactPlaneSlot>,
    light: LightSlot,
    preview: PreviewSlot,
}

/// Optional GPU-downsampled preview readback attached to a submitted frame.
pub struct PreviewReadback {
    pub width: u32,
    pub height: u32,
    pub padded_bpr: u32,
}

/// Metadata for a submitted GPU conversion in slot `slot`.
pub struct SubmittedGpuConvert {
    pub slot: usize,
    pub format: InputFormat,
    pub width: u32,
    pub height: u32,
    pub hdr_light_groups: Option<u32>,
    pub preview: Option<PreviewReadback>,
    pub done: Arc<AtomicBool>,
}

/// Compiled GPU encoder-input pipelines and per-slot scratch resources.
pub struct GpuConverter {
    convert_layout: wgpu::BindGroupLayout,
    dither_buf: wgpu::Buffer,
    v420_luma: wgpu::RenderPipeline,
    v420_chroma: wgpu::RenderPipeline,
    x420_luma: wgpu::RenderPipeline,
    x420_chroma: wgpu::RenderPipeline,
    v0a8_luma_alpha: wgpu::RenderPipeline,
    v216: wgpu::RenderPipeline,
    y416: wgpu::RenderPipeline,
    light_layout: wgpu::BindGroupLayout,
    light_pipeline: wgpu::ComputePipeline,
    preview_layout: wgpu::BindGroupLayout,
    preview_pipeline: wgpu::RenderPipeline,
    slots: [SlotBuffers; SLOTS],
}

impl GpuConverter {
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Self {
        let convert_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("pm-export gpu convert"),
            source: wgpu::ShaderSource::Wgsl(CONVERT_WGSL.into()),
        });
        let convert_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("pm-export gpu convert"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: false },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let convert_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("pm-export gpu convert"),
            bind_group_layouts: &[Some(&convert_layout)],
            immediate_size: 0,
        });
        let make_rp = |label: &str, entry: &str, targets: &[Option<wgpu::ColorTargetState>]| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&convert_pl),
                vertex: wgpu::VertexState {
                    module: &convert_module,
                    entry_point: Some("vs_main"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &convert_module,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets,
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let target_state = |format: wgpu::TextureFormat| {
            Some(wgpu::ColorTargetState {
                format,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })
        };
        let v420_luma = make_rp(
            "pm-export v420 luma",
            "fs_v420_luma",
            &[target_state(wgpu::TextureFormat::R8Uint)],
        );
        let v420_chroma = make_rp(
            "pm-export v420 chroma",
            "fs_v420_chroma",
            &[target_state(wgpu::TextureFormat::Rg8Uint)],
        );
        let x420_luma = make_rp(
            "pm-export x420 luma",
            "fs_x420_luma",
            &[target_state(wgpu::TextureFormat::R16Uint)],
        );
        let x420_chroma = make_rp(
            "pm-export x420 chroma",
            "fs_x420_chroma",
            &[target_state(wgpu::TextureFormat::Rg16Uint)],
        );
        let v0a8_luma_alpha = make_rp(
            "pm-export v0a8 luma+alpha",
            "fs_v0a8_luma_alpha",
            &[
                target_state(wgpu::TextureFormat::R8Uint),
                target_state(wgpu::TextureFormat::R8Uint),
            ],
        );
        let v216 = make_rp(
            "pm-export v216",
            "fs_v216",
            &[target_state(wgpu::TextureFormat::Rgba16Uint)],
        );
        let y416 = make_rp(
            "pm-export y416",
            "fs_y416",
            &[target_state(wgpu::TextureFormat::Rgba16Uint)],
        );

        // Upload the pinned 64x64 void-and-cluster rank tile as f32 offsets once.
        let tile_offsets: Vec<f32> = dither::tile()
            .iter()
            .map(|&r| ((r as f64 + 0.5) / 4096.0 - 0.5) as f32)
            .collect();
        let tile_bytes: Vec<u8> = tile_offsets.iter().flat_map(|v| v.to_ne_bytes()).collect();
        let dither_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("pm-export dither tile"),
            size: tile_bytes.len() as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&dither_buf, 0, &tile_bytes);

        // HDR FrameLight reduction compute pipeline.
        let light_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("pm-export gpu light"),
            source: wgpu::ShaderSource::Wgsl(LIGHT_WGSL.into()),
        });
        let light_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("pm-export gpu light"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: false },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let light_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("pm-export gpu light"),
            bind_group_layouts: &[Some(&light_layout)],
            immediate_size: 0,
        });
        let light_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("pm-export gpu light"),
            layout: Some(&light_pl),
            module: &light_module,
            entry_point: Some("cs_light"),
            compilation_options: Default::default(),
            cache: None,
        });

        // Preview box-filter downsample pipeline.
        let preview_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("pm-export gpu preview"),
            source: wgpu::ShaderSource::Wgsl(PREVIEW_WGSL.into()),
        });
        let preview_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("pm-export gpu preview"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let preview_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("pm-export gpu preview"),
            bind_group_layouts: &[Some(&preview_layout)],
            immediate_size: 0,
        });
        let preview_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("pm-export gpu preview"),
            layout: Some(&preview_pl),
            vertex: wgpu::VertexState {
                module: &preview_module,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &preview_module,
                entry_point: Some("fs_preview"),
                compilation_options: Default::default(),
                targets: &[target_state(wgpu::TextureFormat::Rgba32Float)],
            }),
            multiview_mask: None,
            cache: None,
        });

        let make_slot = || SlotBuffers {
            convert_uniform: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("pm-export convert uniforms"),
                size: size_of::<ConvertUniforms>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            inexact: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("pm-export convert inexact"),
                size: 4,
                usage: wgpu::BufferUsages::STORAGE
                    | wgpu::BufferUsages::COPY_SRC
                    | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            inexact_staging: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("pm-export convert inexact staging"),
                size: 4,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            }),
            compact_key: None,
            compact_planes: Vec::new(),
            light: LightSlot {
                uniform: device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("pm-export light uniforms"),
                    size: size_of::<LightUniforms>() as u64,
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }),
                partials: None,
                staging: None,
                groups: 0,
            },
            preview: PreviewSlot {
                uniform: device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("pm-export preview uniforms"),
                    size: size_of::<PreviewUniforms>() as u64,
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }),
                texture: None,
                staging: None,
            },
        };

        Self {
            convert_layout,
            dither_buf,
            v420_luma,
            v420_chroma,
            x420_luma,
            x420_chroma,
            v0a8_luma_alpha,
            v216,
            y416,
            light_layout,
            light_pipeline,
            preview_layout,
            preview_pipeline,
            slots: [make_slot(), make_slot()],
        }
    }

    fn ensure_compact_slot(
        &mut self,
        device: &wgpu::Device,
        slot: usize,
        format: InputFormat,
        width: u32,
        height: u32,
    ) -> Result<(), Error> {
        let key = (format, width, height);
        if self.slots[slot].compact_key == Some(key) {
            return Ok(());
        }
        let descs = gpu_planes(format, width, height)
            .ok_or_else(|| Error::InvalidSpec(format!("unsupported GPU format {format:?}")))?;
        let mut planes = Vec::with_capacity(descs.len());
        for (i, desc) in descs.into_iter().enumerate() {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("pm-export compact plane"),
                size: wgpu::Extent3d {
                    width: desc.width,
                    height: desc.height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: desc.format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            let padded_bpr = align_copy_bpr(desc.width * desc.bytes_per_texel);
            let staging = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(match i {
                    0 => "pm-export staging plane 0",
                    1 => "pm-export staging plane 1",
                    _ => "pm-export staging plane 2",
                }),
                size: u64::from(padded_bpr) * u64::from(desc.height),
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            planes.push(CompactPlaneSlot {
                texture,
                view,
                staging,
                padded_bpr,
                desc,
            });
        }
        self.slots[slot].compact_planes = planes;
        self.slots[slot].compact_key = Some(key);
        Ok(())
    }

    fn record_convert_passes(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        slot: usize,
        src_view: &wgpu::TextureView,
        job: &GpuConvertJob,
        plane_views: &[&wgpu::TextureView],
    ) -> Result<(), Error> {
        let uniforms = job.uniforms()?;
        queue.write_buffer(&self.slots[slot].convert_uniform, 0, bytes_of(&uniforms));
        let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("pm-export gpu convert"),
            layout: &self.convert_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(src_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: self.slots[slot].convert_uniform.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: self.dither_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: self.slots[slot].inexact.as_entire_binding(),
                },
            ],
        });
        encoder.clear_buffer(&self.slots[slot].inexact, 0, None);
        let clear = wgpu::Operations {
            load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
            store: wgpu::StoreOp::Store,
        };
        let draw_one = |enc: &mut wgpu::CommandEncoder,
                        label: &str,
                        pipeline: &wgpu::RenderPipeline,
                        views: &[&wgpu::TextureView]| {
            let attachments: Vec<Option<wgpu::RenderPassColorAttachment<'_>>> = views
                .iter()
                .map(|v| {
                    Some(wgpu::RenderPassColorAttachment {
                        view: v,
                        depth_slice: None,
                        resolve_target: None,
                        ops: clear,
                    })
                })
                .collect();
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some(label),
                color_attachments: &attachments,
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &bg, &[]);
            pass.draw(0..3, 0..1);
        };
        match job.format {
            InputFormat::V420 => {
                draw_one(encoder, "v420 luma", &self.v420_luma, &[plane_views[0]]);
                draw_one(encoder, "v420 chroma", &self.v420_chroma, &[plane_views[1]]);
            }
            InputFormat::X420 => {
                draw_one(encoder, "x420 luma", &self.x420_luma, &[plane_views[0]]);
                draw_one(encoder, "x420 chroma", &self.x420_chroma, &[plane_views[1]]);
            }
            InputFormat::V0a8 => {
                draw_one(
                    encoder,
                    "v0a8 luma+alpha",
                    &self.v0a8_luma_alpha,
                    &[plane_views[0], plane_views[2]],
                );
                draw_one(encoder, "v0a8 chroma", &self.v420_chroma, &[plane_views[1]]);
            }
            InputFormat::V216 => {
                draw_one(encoder, "v216", &self.v216, &[plane_views[0]]);
            }
            InputFormat::Y416 => {
                draw_one(encoder, "y416", &self.y416, &[plane_views[0]]);
            }
            other => {
                return Err(Error::InvalidSpec(format!(
                    "unsupported GPU convert format {other:?}"
                )));
            }
        }
        encoder.copy_buffer_to_buffer(
            &self.slots[slot].inexact,
            0,
            &self.slots[slot].inexact_staging,
            0,
            4,
        );
        Ok(())
    }

    fn record_hdr_light(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        slot: usize,
        src_view: &wgpu::TextureView,
        job: &GpuConvertJob,
    ) -> Option<u32> {
        let (white_nits, cap_nits) = match job.tags {
            ColorTags::Rec2100Pq { white_nits, .. } => (f32::from(white_nits), 10_000.0f32),
            ColorTags::Rec2100Hlg {
                white_nits,
                peak_nits,
                ..
            } => (f32::from(white_nits), f32::from(peak_nits)),
            _ => return None,
        };
        let gx = job.width.div_ceil(64);
        let gy = job.height.div_ceil(64);
        let groups = gx * gy;
        let ls = &mut self.slots[slot].light;
        if ls.groups < groups || ls.partials.is_none() {
            let bytes = u64::from(groups) * 8;
            ls.partials = Some(device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("pm-export light partials"),
                size: bytes,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            }));
            ls.staging = Some(device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("pm-export light staging"),
                size: bytes,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            }));
            ls.groups = groups;
        }
        let u = LightUniforms {
            width: job.width,
            height: job.height,
            working: u32::from(job.working == WorkingEncoding::Linear),
            alpha_mode: match job.alpha {
                AlphaOutput::None => 0,
                AlphaOutput::Straight => 1,
                AlphaOutput::Premultiplied => 2,
            },
            white_nits,
            cap_nits,
            groups_x: gx,
            _pad: 0,
        };
        queue.write_buffer(&ls.uniform, 0, bytes_of(&u));
        let partials = ls.partials.as_ref().unwrap();
        let staging = ls.staging.as_ref().unwrap();
        let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("pm-export gpu light"),
            layout: &self.light_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(src_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: ls.uniform.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: partials.as_entire_binding(),
                },
            ],
        });
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("pm-export hdr light"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.light_pipeline);
            pass.set_bind_group(0, &bg, &[]);
            pass.dispatch_workgroups(gx, gy, 1);
        }
        encoder.copy_buffer_to_buffer(partials, 0, staging, 0, u64::from(groups) * 8);
        Some(groups)
    }

    fn record_preview(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        slot: usize,
        src_view: &wgpu::TextureView,
        src_w: u32,
        src_h: u32,
        max_edge: u32,
    ) -> PreviewReadback {
        let scale = (f64::from(max_edge) / f64::from(src_w.max(src_h))).min(1.0);
        let pw = ((f64::from(src_w) * scale).round() as u32).max(1);
        let ph = ((f64::from(src_h) * scale).round() as u32).max(1);
        let padded_bpr = align_copy_bpr(pw * 16);
        let ps = &mut self.slots[slot].preview;
        if ps.texture.as_ref().is_none_or(|(w, h, _, _)| *w != pw || *h != ph) {
            let tex = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("pm-export preview"),
                size: wgpu::Extent3d {
                    width: pw,
                    height: ph,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba32Float,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
            ps.texture = Some((pw, ph, tex, view));
        }
        if ps.staging.as_ref().is_none_or(|(w, h, b, _)| *w != pw || *h != ph || *b != padded_bpr) {
            let buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("pm-export preview staging"),
                size: u64::from(padded_bpr) * u64::from(ph),
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            ps.staging = Some((pw, ph, padded_bpr, buf));
        }
        let u = PreviewUniforms {
            src_w,
            src_h,
            dst_w: pw,
            dst_h: ph,
        };
        queue.write_buffer(&ps.uniform, 0, bytes_of(&u));
        let (_, _, tex, view) = ps.texture.as_ref().unwrap();
        let (_, _, _, staging) = ps.staging.as_ref().unwrap();
        let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("pm-export gpu preview"),
            layout: &self.preview_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(src_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: ps.uniform.as_entire_binding(),
                },
            ],
        });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("pm-export preview"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.preview_pipeline);
            pass.set_bind_group(0, &bg, &[]);
            pass.draw(0..3, 0..1);
        }
        encoder.copy_texture_to_buffer(
            tex.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: staging,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded_bpr),
                    rows_per_image: Some(ph),
                },
            },
            wgpu::Extent3d {
                width: pw,
                height: ph,
                depth_or_array_layers: 1,
            },
        );
        PreviewReadback {
            width: pw,
            height: ph,
            padded_bpr,
        }
    }

    /// Wave 1a: submits GPU conversion into compact plane textures + staging
    /// copy (works for every sink including `MemorySink` and fallback).
    pub fn submit_compact(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        slot: usize,
        src_view: &wgpu::TextureView,
        job: &GpuConvertJob,
        preview_max_edge: Option<u32>,
    ) -> Result<SubmittedGpuConvert, Error> {
        self.ensure_compact_slot(device, slot, job.format, job.width, job.height)?;
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("pm-export compact convert"),
        });
        {
            let views: Vec<&wgpu::TextureView> = self.slots[slot]
                .compact_planes
                .iter()
                .map(|p| &p.view)
                .collect();
            self.record_convert_passes(device, queue, &mut encoder, slot, src_view, job, &views)?;
            for p in &self.slots[slot].compact_planes {
                encoder.copy_texture_to_buffer(
                    p.texture.as_image_copy(),
                    wgpu::TexelCopyBufferInfo {
                        buffer: &p.staging,
                        layout: wgpu::TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(p.padded_bpr),
                            rows_per_image: Some(p.desc.height),
                        },
                    },
                    wgpu::Extent3d {
                        width: p.desc.width,
                        height: p.desc.height,
                        depth_or_array_layers: 1,
                    },
                );
            }
        }
        let hdr_light_groups = self.record_hdr_light(device, queue, &mut encoder, slot, src_view, job);
        let preview = preview_max_edge.map(|edge| {
            self.record_preview(device, queue, &mut encoder, slot, src_view, job.width, job.height, edge)
        });
        queue.submit([encoder.finish()]);
        let done = Arc::new(AtomicBool::new(false));
        let signal = done.clone();
        queue.on_submitted_work_done(move || {
            signal.store(true, Ordering::Release);
        });
        Ok(SubmittedGpuConvert {
            slot,
            format: job.format,
            width: job.width,
            height: job.height,
            hdr_light_groups,
            preview,
            done,
        })
    }

    /// Wave 1b: submits GPU conversion directly into the `IOSurface` planes of
    /// `pixel_buffer` (zero CPU readback of frame pixels, zero CPU memcpy).
    pub fn submit_iosurface(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        slot: usize,
        src_view: &wgpu::TextureView,
        job: &GpuConvertJob,
        pixel_buffer: &crate::mac::pixbuf::PixelBuffer,
        preview_max_edge: Option<u32>,
    ) -> Result<SubmittedGpuConvert, Error> {
        let descs = gpu_planes(job.format, job.width, job.height)
            .ok_or_else(|| Error::InvalidSpec(format!("unsupported GPU format {:?}", job.format)))?;
        let iosurface = pixel_buffer
            .iosurface()
            .ok_or_else(|| Error::Encode("CVPixelBuffer has no IOSurface".into()))?;
        let mut adopted = Vec::with_capacity(descs.len());
        let mut views = Vec::with_capacity(descs.len());
        for (plane_idx, desc) in descs.iter().enumerate() {
            let tex = pm_gpu::bridge_out::surface::adopt_iosurface_plane(
                device,
                &iosurface,
                plane_idx,
                desc.width,
                desc.height,
                desc.format,
                wgpu::TextureUsages::RENDER_ATTACHMENT,
            )
            .map_err(|e| Error::Encode(format!("adopt IOSurface plane {plane_idx}: {e}")))?;
            let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
            adopted.push(tex);
            views.push(view);
        }
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("pm-export iosurface convert"),
        });
        {
            let view_refs: Vec<&wgpu::TextureView> = views.iter().collect();
            self.record_convert_passes(
                device,
                queue,
                &mut encoder,
                slot,
                src_view,
                job,
                &view_refs,
            )?;
        }
        let hdr_light_groups = self.record_hdr_light(device, queue, &mut encoder, slot, src_view, job);
        let preview = preview_max_edge.map(|edge| {
            self.record_preview(device, queue, &mut encoder, slot, src_view, job.width, job.height, edge)
        });
        // Drop adopted wrapper views/textures right after finishing the command
        // buffer so Metal retains only the command-buffer references and the
        // CVPixelBuffer pool can recycle buffers cleanly once complete.
        let cmd = encoder.finish();
        drop(views);
        drop(adopted);
        queue.submit([cmd]);
        let done = Arc::new(AtomicBool::new(false));
        let signal = done.clone();
        queue.on_submitted_work_done(move || {
            signal.store(true, Ordering::Release);
        });
        Ok(SubmittedGpuConvert {
            slot,
            format: job.format,
            width: job.width,
            height: job.height,
            hdr_light_groups,
            preview,
            done,
        })
    }

    fn read_mapped_buffer(
        device: &wgpu::Device,
        buffer: &wgpu::Buffer,
        len: u64,
    ) -> Result<Vec<u8>, Error> {
        let slice = buffer.slice(0..len);
        let mapped = Arc::new(AtomicBool::new(false));
        let err = Arc::new(std::sync::Mutex::new(None::<String>));
        let m2 = mapped.clone();
        let e2 = err.clone();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            if let Err(e) = res {
                *e2.lock().unwrap() = Some(e.to_string());
            }
            m2.store(true, Ordering::Release);
        });
        while !mapped.load(Ordering::Acquire) {
            let _ = device.poll(wgpu::PollType::Wait {
                submission_index: None,
                timeout: Some(std::time::Duration::from_millis(1)),
            });
        }
        if let Some(msg) = err.lock().unwrap().take() {
            return Err(Error::Encode(format!("map GPU staging buffer: {msg}")));
        }
        let bytes = slice
            .get_mapped_range()
            .map_err(|e| Error::Encode(format!("read GPU staging buffer: {e}")))?
            .to_vec();
        buffer.unmap();
        Ok(bytes)
    }

    /// Reads the compact staging planes from a completed `submit_compact`.
    pub fn finish_compact(
        &self,
        device: &wgpu::Device,
        sub: &SubmittedGpuConvert,
    ) -> Result<(EncoderInput, Option<Vec<f32>>), Error> {
        let mut planes = Vec::with_capacity(self.slots[sub.slot].compact_planes.len());
        for p in &self.slots[sub.slot].compact_planes {
            let total_bytes = u64::from(p.padded_bpr) * u64::from(p.desc.height);
            let raw = Self::read_mapped_buffer(device, &p.staging, total_bytes)?;
            let row_bytes = p.desc.width as usize * p.desc.bytes_per_texel as usize;
            let bpr = p.padded_bpr as usize;
            let rows = p.desc.height as usize;
            let data = if p.desc.wide {
                let mut out = vec![0u16; p.desc.row_samples * rows];
                for y in 0..rows {
                    let src = &raw[y * bpr..y * bpr + row_bytes];
                    let dst = &mut out[y * p.desc.row_samples..(y + 1) * p.desc.row_samples];
                    #[cfg(target_endian = "little")]
                    // SAFETY: dst has row_bytes bytes of initialized u16 storage.
                    unsafe {
                        std::slice::from_raw_parts_mut(dst.as_mut_ptr().cast::<u8>(), row_bytes)
                            .copy_from_slice(src);
                    }
                    #[cfg(not(target_endian = "little"))]
                    for (d, c) in dst.iter_mut().zip(src.chunks_exact(2)) {
                        *d = u16::from_le_bytes([c[0], c[1]]);
                    }
                }
                PlaneData::U16(out)
            } else {
                let mut out = vec![0u8; p.desc.row_samples * rows];
                for y in 0..rows {
                    let src = &raw[y * bpr..y * bpr + row_bytes];
                    let dst = &mut out[y * p.desc.row_samples..(y + 1) * p.desc.row_samples];
                    dst.copy_from_slice(src);
                }
                PlaneData::U8(out)
            };
            planes.push(Plane {
                data,
                row_samples: p.desc.row_samples,
                rows,
            });
        }
        let light = self.finish_light(device, sub)?;
        let preview = self.finish_preview(device, sub)?;
        Ok((
            EncoderInput {
                format: sub.format,
                width: sub.width,
                height: sub.height,
                planes,
                light,
            },
            preview,
        ))
    }

    /// Whether every SDR fit decision of a completed submission was made
    /// exactly as the CPU makes it. `false`: some value lay within f32 error
    /// of a codable bound, and the frame must be converted again on the CPU
    /// ([`convert_on_cpu`]) instead of encoding what the GPU wrote.
    pub fn decided_exactly(
        &self,
        device: &wgpu::Device,
        sub: &SubmittedGpuConvert,
    ) -> Result<bool, Error> {
        let raw = Self::read_mapped_buffer(device, &self.slots[sub.slot].inexact_staging, 4)?;
        Ok(raw.iter().all(|&b| b == 0))
    }

    /// Reads the tiny HDR `FrameLight` partial-sum buffer (if HDR) and optional
    /// preview thumbnail buffer from a completed `submit_iosurface`.
    pub fn finish_iosurface_aux(
        &self,
        device: &wgpu::Device,
        sub: &SubmittedGpuConvert,
    ) -> Result<(Option<FrameLight>, Option<Vec<f32>>), Error> {
        let light = self.finish_light(device, sub)?;
        let preview = self.finish_preview(device, sub)?;
        Ok((light, preview))
    }

    fn finish_light(
        &self,
        device: &wgpu::Device,
        sub: &SubmittedGpuConvert,
    ) -> Result<Option<FrameLight>, Error> {
        let Some(groups) = sub.hdr_light_groups else {
            return Ok(None);
        };
        let staging = self.slots[sub.slot]
            .light
            .staging
            .as_ref()
            .ok_or_else(|| Error::Encode("missing HDR light staging buffer".into()))?;
        let raw = Self::read_mapped_buffer(device, staging, u64::from(groups) * 8)?;
        let (mut peak, mut sum) = (0.0f64, 0.0f64);
        for chunk in raw.chunks_exact(8) {
            let p = f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]) as f64;
            let s = f32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]) as f64;
            if p.is_finite() {
                peak = peak.max(p);
            }
            if s.is_finite() {
                sum += s;
            }
        }
        let pixels = (sub.width as usize * sub.height as usize).max(1) as f64;
        let nits = |v: f64| v.round().clamp(0.0, f64::from(u16::MAX)) as u16;
        Ok(Some(FrameLight {
            peak: nits(peak),
            average: nits(sum / pixels),
        }))
    }

    fn finish_preview(
        &self,
        device: &wgpu::Device,
        sub: &SubmittedGpuConvert,
    ) -> Result<Option<Vec<f32>>, Error> {
        let Some(prev) = &sub.preview else {
            return Ok(None);
        };
        let (_, _, _, staging) = self.slots[sub.slot]
            .preview
            .staging
            .as_ref()
            .ok_or_else(|| Error::Encode("missing preview staging buffer".into()))?;
        let total = u64::from(prev.padded_bpr) * u64::from(prev.height);
        let raw = Self::read_mapped_buffer(device, staging, total)?;
        let row_floats = prev.width as usize * 4;
        let row_bytes = row_floats * 4;
        let bpr = prev.padded_bpr as usize;
        let mut out = vec![0.0f32; row_floats * prev.height as usize];
        for y in 0..prev.height as usize {
            let src = &raw[y * bpr..y * bpr + row_bytes];
            let dst = &mut out[y * row_floats..(y + 1) * row_floats];
            #[cfg(target_endian = "little")]
            // SAFETY: every 4 bytes is a valid f32 and dst matches row_bytes.
            unsafe {
                std::slice::from_raw_parts_mut(dst.as_mut_ptr().cast::<u8>(), row_bytes)
                    .copy_from_slice(src);
            }
            #[cfg(not(target_endian = "little"))]
            for (d, c) in dst.iter_mut().zip(src.chunks_exact(4)) {
                *d = f32::from_le_bytes([c[0], c[1], c[2], c[3]]);
            }
        }
        Ok(Some(out))
    }

    /// Startup self-test (per format and size): renders a small known pattern
    /// through the GPU IOSurface path into a pooled `CVPixelBuffer`, reads it
    /// back with `pb.read(format)`, and checks every sample is within 1 code of
    /// the CPU reference `convert_tagged`. Returns `Ok(true)` when safe to use
    /// zero-copy IOSurface output for this pool, `Ok(false)` to fall back to
    /// compact GPU readback.
    pub fn probe_iosurface(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        pool: &crate::mac::pixbuf::PoolHandle,
        format: InputFormat,
        width: u32,
        height: u32,
    ) -> bool {
        if !GpuConvertJob::supported(format) {
            return false;
        }
        // Probe at the pool's exact size so IOSurface stride/plane alignment is
        // verified for this export's real buffers.
        let Ok(pb) = pool.buffer() else {
            return false;
        };
        let (pw, ph) = (width, height);
        // Build a fast deterministic pattern on a tiny upload? Wait: uploading a
        // full 4K Rgba32Float texture on every export start would waste ~10 ms.
        // Instead, render a tiny test pattern on a small probe pool OR check a
        // 16x16 probe pool of the same format + verify IOSurface plane adoption
        // succeeds on the real pool buffer!
        // Step 1: verify every plane of the real-size pool buffer adopts cleanly.
        let Some(descs) = gpu_planes(format, pw, ph) else {
            return false;
        };
        let Some(iosurface) = pb.iosurface() else {
            return false;
        };
        for (plane_idx, desc) in descs.iter().enumerate() {
            if pm_gpu::bridge_out::surface::adopt_iosurface_plane(
                device,
                &iosurface,
                plane_idx,
                desc.width,
                desc.height,
                desc.format,
                wgpu::TextureUsages::RENDER_ATTACHMENT,
            )
            .is_err()
            {
                return false;
            }
        }
        drop(pb);

        // Step 2: run a 16x16 functional round-trip through a tiny probe pool
        // of the same format and verify readback matches `convert_tagged`.
        let Ok(probe_pool) = crate::mac::pixbuf::PoolHandle::new(format, 16, 16) else {
            return false;
        };
        let Ok(probe_pb) = probe_pool.buffer() else {
            return false;
        };
        let mut rgba = Vec::with_capacity(16 * 16 * 4);
        for y in 0..16u32 {
            for x in 0..16u32 {
                let u = x as f32 / 15.0;
                let v = y as f32 / 15.0;
                rgba.extend([0.15 + 0.7 * u, 0.2 + 0.6 * v, 0.8 - 0.5 * u, 1.0]);
            }
        }
        let tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("pm-export probe src"),
            size: wgpu::Extent3d {
                width: 16,
                height: 16,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba32Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let raw_bytes: Vec<u8> = rgba.iter().flat_map(|v| v.to_ne_bytes()).collect();
        queue.write_texture(
            tex.as_image_copy(),
            &raw_bytes,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(16 * 16),
                rows_per_image: Some(16),
            },
            wgpu::Extent3d {
                width: 16,
                height: 16,
                depth_or_array_layers: 1,
            },
        );
        let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
        let job = GpuConvertJob {
            format,
            width: 16,
            height: 16,
            working: WorkingEncoding::Standard,
            alpha: AlphaOutput::None,
            tags: ColorTags::Rec709QuickTime,
            chroma: Chroma::Filtered,
            dither: false,
            frame: 0,
        };
        let Ok(sub) = self.submit_iosurface(device, queue, 0, &view, &job, &probe_pb, None) else {
            return false;
        };
        while !sub.done.load(Ordering::Acquire) {
            let _ = device.poll(wgpu::PollType::Wait {
                submission_index: None,
                timeout: Some(std::time::Duration::from_millis(1)),
            });
        }
        let Ok(got) = probe_pb.read(format) else {
            return false;
        };
        let Ok(expected) = convert_tagged(
            &WorkingFrame {
                width: 16,
                height: 16,
                rgba: &rgba,
            },
            format,
            &ConvertParams {
                working: job.working,
                alpha: job.alpha,
                tags: job.tags,
                dither: job.dither,
                frame: job.frame,
            },
            job.tags,
            job.chroma,
        ) else {
            return false;
        };
        planes_within_tol(&got, &expected, 1)
    }
}

/// Lightweight canary for the zero-copy IOSurface path: reads back a tiny
/// even-aligned 16×16 center patch from the working render target (4 KiB),
/// runs the CPU reference on it, and verifies the interior 12×12 pixels in the
/// GPU-written `CVPixelBuffer` agree. Called only on the 3 sampled frames so
/// GPU conversion bugs cannot slip past self-referential `Evidence`.
pub fn verify_iosurface_canary(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    src_texture: &wgpu::Texture,
    pb: &crate::mac::pixbuf::PixelBuffer,
    job: &GpuConvertJob,
) -> Result<(), Error> {
    if job.width < 16 || job.height < 16 {
        return Ok(());
    }
    let rx = ((job.width / 2).saturating_sub(8)) & !1;
    let ry = ((job.height / 2).saturating_sub(8)) & !1;
    let (rw, rh) = (16u32, 16u32);
    let patch = pm_gpu::readback::read_f32_region(device, queue, src_texture, [rx, ry, rw, rh])
        .map_err(|e| Error::Encode(format!("canary readback: {e}")))?;
    let expected = convert_tagged(
        &WorkingFrame {
            width: rw,
            height: rh,
            rgba: &patch,
        },
        job.format,
        &ConvertParams {
            working: job.working,
            alpha: job.alpha,
            tags: job.tags,
            dither: false,
            frame: job.frame,
        },
        job.tags,
        job.chroma,
    )?;
    let got_patch = pb.sample_region(job.format, rx, ry, rw, rh)?;
    // Allow ±1 LSB for f32 vs f64 plus ±1 LSB when dither is enabled (canary
    // runs the CPU reference undithered because the crop has a different origin).
    let tol = match job.format {
        InputFormat::Y416 => if job.dither { 32.0 / 56064.0 } else { 4.0 / 56064.0 },
        InputFormat::V216 => if job.dither { 128.0 / 56064.0 } else { 8.0 / 56064.0 },
        InputFormat::X420 => if job.dither { 3.0 / 876.0 } else { 2.0 / 876.0 },
        _ => if job.dither { 3.0 / 219.0 } else { 2.0 / 219.0 },
    };
    // Compare interior pixels (away from the 2-px crop filter margin). Every
    // interior pixel must match within `tol`, those at the SDR codable bounds
    // too: a frame whose fit decisions were not exact is converted on the CPU
    // (`GpuConverter::decided_exactly`) and never reaches this check, so a
    // difference at a bound is a real one.
    let mut worst = 0.0f64;
    let mut mismatched = 0usize;
    let mut checked = 0usize;
    for y in 4..12usize {
        for x in 4..12usize {
            let a = got_patch[y * rw as usize + x];
            let b = crate::convert::sample_ycbcra(&expected, x, y);
            let diff = (0..4)
                .map(|k| (a[k] - b[k]).abs())
                .fold(0.0f64, f64::max);
            worst = worst.max(diff);
            if diff > tol {
                mismatched += 1;
            }
            checked += 1;
        }
    }
    if mismatched > 0 {
        return Err(Error::GpuCanary(format!(
            "GPU encoder-input canary failed on frame {} ({mismatched}/{checked} pixels > tol {tol:.4}, worst {worst:.4})",
            job.frame
        )));
    }
    Ok(())
}

/// The CPU conversion (`convert_tagged`) of the whole working texture
/// `src_texture`, for a frame whose GPU conversion did not decide exactly
/// ([`GpuConverter::decided_exactly`]).
pub fn convert_on_cpu(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    src_texture: &wgpu::Texture,
    job: &GpuConvertJob,
) -> Result<EncoderInput, Error> {
    let rgba = pm_gpu::readback::read_f32_region(
        device,
        queue,
        src_texture,
        [0, 0, job.width, job.height],
    )
    .map_err(|e| Error::Encode(format!("working frame readback: {e}")))?;
    convert_tagged(
        &WorkingFrame {
            width: job.width,
            height: job.height,
            rgba: &rgba,
        },
        job.format,
        &ConvertParams {
            working: job.working,
            alpha: job.alpha,
            tags: job.tags,
            dither: job.dither,
            frame: job.frame,
        },
        job.tags,
        job.chroma,
    )
}

/// Checks whether two `EncoderInput` frames have identical geometry and every
/// sample within `max_delta` native codes.
pub fn planes_within_tol(a: &EncoderInput, b: &EncoderInput, max_delta: u32) -> bool {
    if a.format != b.format || a.width != b.width || a.height != b.height || a.planes.len() != b.planes.len() {
        return false;
    }
    let shift = if a.format == InputFormat::X420 { 6 } else { 0 };
    for (pa, pb) in a.planes.iter().zip(&b.planes) {
        if pa.row_samples != pb.row_samples || pa.rows != pb.rows {
            return false;
        }
        match (&pa.data, &pb.data) {
            (PlaneData::U8(va), PlaneData::U8(vb)) => {
                if va.len() != vb.len() {
                    return false;
                }
                for (&x, &y) in va.iter().zip(vb) {
                    if u32::from(x.abs_diff(y)) > max_delta {
                        return false;
                    }
                }
            }
            (PlaneData::U16(va), PlaneData::U16(vb)) => {
                if va.len() != vb.len() {
                    return false;
                }
                for (&x, &y) in va.iter().zip(vb) {
                    let dx = u32::from(x >> shift);
                    let dy = u32::from(y >> shift);
                    if dx.abs_diff(dy) > max_delta {
                        return false;
                    }
                }
            }
            _ => return false,
        }
    }
    true
}
