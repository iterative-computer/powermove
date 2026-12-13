//! Zero-copy Metal GPU Open Image Denoise sharing wgpu's exact MTLCommandQueue
//! via GPU-only Metal blits and private MTLBuffers. Zero CPU readback/upload.
use super::{Renderer, storage, uniform};
use std::{
    ffi::{CStr, CString, c_char, c_void},
    time::Instant,
};

type Device = *mut c_void;
type Filter = *mut c_void;
type Buffer = *mut c_void;

const FORMAT_FLOAT3: i32 = 3;

unsafe extern "C" {
    fn oidnNewMetalDevice(command_queues: *const *mut c_void, num_queues: i32) -> Device;
    fn oidnCommitDevice(device: Device);
    fn oidnReleaseDevice(device: Device);
    fn oidnGetDeviceError(device: Device, message: *mut *const c_char) -> i32;
    fn oidnNewSharedBufferFromMetal(device: Device, buffer: *mut c_void) -> Buffer;
    fn oidnReleaseBuffer(buffer: Buffer);
    fn oidnNewFilter(device: Device, kind: *const c_char) -> Filter;
    fn oidnSetFilterImage(
        filter: Filter,
        name: *const c_char,
        buffer: Buffer,
        format: i32,
        width: usize,
        height: usize,
        offset: usize,
        pixel_stride: usize,
        row_stride: usize,
    );
    fn oidnSetFilterBool(filter: Filter, name: *const c_char, value: bool);
    fn oidnSetFilterInt(filter: Filter, name: *const c_char, value: i32);
    fn oidnCommitFilter(filter: Filter);
    fn oidnExecuteFilterAsync(filter: Filter);
    fn oidnSyncDevice(device: Device);
    fn oidnReleaseFilter(filter: Filter);

    fn studio_oidn_metal_alloc_buffer(raw_device: *mut c_void, bytes: usize) -> *mut c_void;
    fn studio_oidn_metal_free_buffer(raw_buffer: *mut c_void);
    fn studio_oidn_metal_blit_in_one(
        raw_queue: *mut c_void,
        t: *mut c_void,
        b: *mut c_void,
        width: u32,
        height: u32,
    ) -> bool;
    fn studio_oidn_metal_blit_out(
        raw_queue: *mut c_void,
        b_out: *mut c_void,
        t_out: *mut c_void,
        width: u32,
        height: u32,
    ) -> bool;
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Pack {
    dims: [u32; 4],
    film_weight: f32,
    texture_only: u32,
    flip_y: u32,
    film_mode: u32,
    backdrop: [f32; 4],
}

fn cname(s: &str) -> CString {
    CString::new(s).unwrap()
}

fn raw_texture(t: &wgpu::Texture) -> Result<*mut c_void, String> {
    let hal = unsafe { t.as_hal::<wgpu::hal::api::Metal>() }.ok_or("not a Metal texture")?;
    Ok((hal.raw_handle() as *const _ as *mut c_void).cast())
}

const OIDN_FRAME_RING: usize = 3;

pub(super) struct ZeroCopyOidn {
    device: Device,
    filter: Filter,
    // 0: color (in-place output), 1: albedo, 2: normal — saves 1 full-frame
    // private MTLBuffer (~33 MB at 1080p) vs separate output buffer.
    mtl_buffers: [*mut c_void; 3],
    oidn_buffers: [Buffer; 3],
    // Single reused RGBA32F staging texture across all 3 input blits and the
    // denoised output blit (~100 MB GPU RAM saved at 1080p vs 4 textures).
    staging_tex: Option<wgpu::Texture>,
    bound_size: (u32, u32),
    bound_quality: i32,
    horizontal: wgpu::ComputePipeline,
    pack: wgpu::ComputePipeline,
    pack_layout: wgpu::BindGroupLayout,
    pack_params: wgpu::Buffer,
    pack_groups: [Option<wgpu::BindGroup>; OIDN_FRAME_RING],
    stage: Option<wgpu::ComputePipeline>,
    stage_layout: Option<wgpu::BindGroupLayout>,
    stage_groups: Option<[wgpu::BindGroup; 3]>,
    frame_images: [Option<wgpu::Texture>; OIDN_FRAME_RING],
    frame_slot: usize,
    frame_size: (u32, u32),
}

// SAFETY: Exclusive access through &mut Renderer.
unsafe impl Send for ZeroCopyOidn {}

impl Drop for ZeroCopyOidn {
    fn drop(&mut self) {
        unsafe {
            if !self.device.is_null() {
                oidnSyncDevice(self.device);
            }
            if !self.filter.is_null() {
                oidnReleaseFilter(self.filter);
            }
            for &b in &self.oidn_buffers {
                if !b.is_null() {
                    oidnReleaseBuffer(b);
                }
            }
            for &m in &self.mtl_buffers {
                if !m.is_null() {
                    studio_oidn_metal_free_buffer(m);
                }
            }
            if !self.device.is_null() {
                oidnReleaseDevice(self.device);
            }
        }
    }
}

impl ZeroCopyOidn {
    fn check_device(device: Device) -> Result<(), String> {
        let mut msg = std::ptr::null();
        let code = unsafe { oidnGetDeviceError(device, &mut msg) };
        if code == 0 {
            return Ok(());
        }
        let text = if msg.is_null() {
            format!("OIDN Metal error {code}")
        } else {
            unsafe { CStr::from_ptr(msg) }.to_string_lossy().into_owned()
        };
        Err(text)
    }

    fn new(r: &Renderer) -> Result<Self, String> {
        let queue_hal = unsafe { r.queue.as_hal::<wgpu::hal::api::Metal>() }
            .ok_or("Zero-copy OIDN requires Metal queue")?;
        let raw_queue: *mut c_void = (queue_hal.as_raw() as *const _ as *mut c_void).cast();
        let device = unsafe { oidnNewMetalDevice(&raw_queue, 1) };
        drop(queue_hal);
        if device.is_null() {
            return Err("OIDN Metal device unavailable (libOpenImageDenoise_device_metal missing)".into());
        }
        unsafe { oidnCommitDevice(device) };
        if let Err(e) = Self::check_device(device) {
            unsafe { oidnReleaseDevice(device) };
            return Err(e);
        }
        let filter = unsafe { oidnNewFilter(device, cname("RT").as_ptr()) };
        if filter.is_null() {
            unsafe { oidnReleaseDevice(device) };
            return Err("OIDN RT filter unavailable on Metal".into());
        }
        if let Err(e) = Self::check_device(device) {
            unsafe {
                oidnReleaseFilter(filter);
                oidnReleaseDevice(device);
            }
            return Err(e);
        }

        let pack_layout = r.device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("oidn zero-copy pack layout"),
            entries: &[
                uniform(0),
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                storage(2, true),
                storage(3, false),
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::StorageTexture {
                        access: wgpu::StorageTextureAccess::WriteOnly,
                        format: wgpu::TextureFormat::Rgba8Unorm,
                        view_dimension: wgpu::TextureViewDimension::D2,
                    },
                    count: None,
                },
                storage(5, false),
            ],
        });
        let module = r.device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("oidn-pack"),
            source: wgpu::ShaderSource::Wgsl(include_str!("../shaders/oidn-pack.wgsl").into()),
        });
        let pipeline_layout = r.device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("oidn-pack layout"),
            bind_group_layouts: &[Some(&pack_layout)],
            immediate_size: 0,
        });
        let horizontal = r.device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("horizontal floor light"),
            layout: Some(&pipeline_layout),
            module: &module,
            entry_point: Some("receiver_horizontal"),
            compilation_options: Default::default(),
            cache: None,
        });
        let pack = r.device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("oidn-pack"),
            layout: Some(&pipeline_layout),
            module: &module,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        });
        let pack_params = r.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("oidn-pack params"),
            size: std::mem::size_of::<Pack>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Ok(Self {
            device,
            filter,
            mtl_buffers: [std::ptr::null_mut(); 3],
            oidn_buffers: [std::ptr::null_mut(); 3],
            staging_tex: None,
            bound_size: (0, 0),
            bound_quality: -1,
            horizontal,
            pack,
            pack_layout,
            pack_params,
            pack_groups: std::array::from_fn(|_| None),
            stage: None,
            stage_layout: None,
            stage_groups: None,
            frame_images: std::array::from_fn(|_| None),
            frame_slot: OIDN_FRAME_RING - 1,
            frame_size: (r.width, r.height),
        })
    }

    fn make_frame_image(device: &wgpu::Device, w: u32, h: u32) -> wgpu::Texture {
        device.create_texture(&wgpu::TextureDescriptor {
            label: Some("oidn zero-copy frame"),
            size: wgpu::Extent3d {
                width: w.max(1),
                height: h.max(1),
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::STORAGE_BINDING
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        })
    }

    fn make_rgba32f_tex(device: &wgpu::Device, label: &str, w: u32, h: u32, usage: wgpu::TextureUsages) -> wgpu::Texture {
        device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: w.max(1),
                height: h.max(1),
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba32Float,
            usage,
            view_formats: &[],
        })
    }

    fn ensure_bound(
        &mut self,
        device: &wgpu::Device,
        w: u32,
        h: u32,
        quality: i32,
        emission: &wgpu::Buffer,
        packed: &wgpu::Buffer,
        scratch: &wgpu::Buffer,
    ) -> Result<bool, String> {
        let size_changed = self.bound_size != (w, h);
        if self.frame_size != (w, h) {
            self.frame_images = std::array::from_fn(|_| None);
            self.frame_size = (w, h);
            self.pack_groups = std::array::from_fn(|_| None);
        }
        if size_changed || self.staging_tex.is_none() {
            if size_changed {
                unsafe { oidnSyncDevice(self.device) };
                let bytes = (w as usize) * (h as usize) * 16;
                let hal = unsafe { device.as_hal::<wgpu::hal::api::Metal>() }
                    .ok_or("Zero-copy OIDN requires Metal device")?;
                let raw_dev: *mut c_void = (&**hal.raw_device() as *const _ as *mut c_void).cast();
                for i in 0..3 {
                    if !self.oidn_buffers[i].is_null() {
                        unsafe { oidnReleaseBuffer(self.oidn_buffers[i]) };
                        self.oidn_buffers[i] = std::ptr::null_mut();
                    }
                    if !self.mtl_buffers[i].is_null() {
                        unsafe { studio_oidn_metal_free_buffer(self.mtl_buffers[i]) };
                        self.mtl_buffers[i] = std::ptr::null_mut();
                    }
                    let mtl = unsafe { studio_oidn_metal_alloc_buffer(raw_dev, bytes) };
                    if mtl.is_null() {
                        return Err("Failed to allocate Metal buffer for OIDN".into());
                    }
                    let obuf = unsafe { oidnNewSharedBufferFromMetal(self.device, mtl) };
                    if obuf.is_null() {
                        unsafe { studio_oidn_metal_free_buffer(mtl) };
                        Self::check_device(self.device)?;
                        return Err("oidnNewSharedBufferFromMetal returned null".into());
                    }
                    self.mtl_buffers[i] = mtl;
                    self.oidn_buffers[i] = obuf;
                }
                drop(hal);
            }
            self.staging_tex = Some(Self::make_rgba32f_tex(
                device,
                "oidn staging",
                w,
                h,
                wgpu::TextureUsages::COPY_DST
                    | wgpu::TextureUsages::COPY_SRC
                    | wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::STORAGE_BINDING,
            ));
            self.pack_groups = std::array::from_fn(|_| None);
            self.stage_groups = None;
        }
        if size_changed || self.bound_quality != quality {
            let stride = 16usize;
            let row = (w as usize) * stride;
            // In-place OIDN filtering: output shares buffer 0 with color.
            let bindings = [
                ("color", self.oidn_buffers[0]),
                ("albedo", self.oidn_buffers[1]),
                ("normal", self.oidn_buffers[2]),
                ("output", self.oidn_buffers[0]),
            ];
            for (name, buf) in bindings {
                unsafe {
                    oidnSetFilterImage(
                        self.filter,
                        cname(name).as_ptr(),
                        buf,
                        FORMAT_FLOAT3,
                        w as usize,
                        h as usize,
                        0,
                        stride,
                        row,
                    );
                }
            }
            unsafe {
                oidnSetFilterBool(self.filter, cname("hdr").as_ptr(), true);
                oidnSetFilterBool(self.filter, cname("cleanAux").as_ptr(), true);
                oidnSetFilterInt(self.filter, cname("quality").as_ptr(), quality);
                oidnCommitFilter(self.filter);
            }
            Self::check_device(self.device)?;
            self.bound_size = (w, h);
            self.bound_quality = quality;
        }
        let _ = (emission, packed, scratch);
        Ok(size_changed)
    }

    pub(super) fn release_transient(&mut self) {
        if self.staging_tex.is_none()
            && self.frame_images.iter().all(Option::is_none)
            && self.pack_groups.iter().all(Option::is_none)
            && self.stage_groups.is_none()
        {
            return;
        }
        self.staging_tex = None;
        self.frame_images = std::array::from_fn(|_| None);
        self.pack_groups = std::array::from_fn(|_| None);
        self.stage_groups = None;
    }

    fn ensure_pack_slot(
        &mut self,
        device: &wgpu::Device,
        slot: usize,
        w: u32,
        h: u32,
        emission: &wgpu::Buffer,
        packed: &wgpu::Buffer,
        scratch: &wgpu::Buffer,
    ) {
        if self.frame_images[slot].is_none() {
            self.frame_images[slot] = Some(Self::make_frame_image(device, w, h));
            self.pack_groups[slot] = None;
        }
        if self.pack_groups[slot].is_none() {
            let out_view = self.staging_tex.as_ref().unwrap().create_view(&Default::default());
            let frame_view = self.frame_images[slot]
                .as_ref()
                .unwrap()
                .create_view(&Default::default());
            self.pack_groups[slot] = Some(device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("oidn zero-copy pack group"),
                layout: &self.pack_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: self.pack_params.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(&out_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: emission.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: packed.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: wgpu::BindingResource::TextureView(&frame_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 5,
                        resource: scratch.as_entire_binding(),
                    },
                ],
            }));
        }
    }

    fn ensure_stage(
        &mut self,
        device: &wgpu::Device,
        accum: &wgpu::Buffer,
        bgsum: &wgpu::Buffer,
        gbuf: &wgpu::Buffer,
    ) {
        if self.stage.is_none() {
            let rw_tex = |binding| wgpu::BindGroupLayoutEntry {
                binding,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::StorageTexture {
                    access: wgpu::StorageTextureAccess::WriteOnly,
                    format: wgpu::TextureFormat::Rgba32Float,
                    view_dimension: wgpu::TextureViewDimension::D2,
                },
                count: None,
            };
            let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("oidn stage layout"),
                entries: &[storage(0, true), rw_tex(1)],
            });
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("oidn stage"),
                source: wgpu::ShaderSource::Wgsl(
                    r#"
@group(0) @binding(0) var<storage, read> src: array<vec4f>;
@group(0) @binding(1) var dst: texture_storage_2d<rgba32float, write>;
@compute @workgroup_size(8, 8)
fn stage_one(@builtin(global_invocation_id) g: vec3u) {
  let d = textureDimensions(dst);
  if (g.x >= d.x || g.y >= d.y) { return; }
  textureStore(dst, vec2i(g.xy), src[g.y * d.x + g.x]);
}
"#
                    .into(),
                ),
            });
            let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("oidn stage pl"),
                bind_group_layouts: &[Some(&layout)],
                immediate_size: 0,
            });
            let pipe = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("oidn stage"),
                layout: Some(&pl),
                module: &module,
                entry_point: Some("stage_one"),
                compilation_options: Default::default(),
                cache: None,
            });
            self.stage_layout = Some(layout);
            self.stage = Some(pipe);
        }
        if self.stage_groups.is_none() {
            let view = self.staging_tex.as_ref().unwrap().create_view(&Default::default());
            let layout = self.stage_layout.as_ref().unwrap();
            let bufs = [accum, bgsum, gbuf];
            self.stage_groups = Some(std::array::from_fn(|i| {
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("oidn stage group"),
                    layout,
                    entries: &[
                        wgpu::BindGroupEntry { binding: 0, resource: bufs[i].as_entire_binding() },
                        wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&view) },
                    ],
                })
            }));
        }
    }
}

impl Renderer {
    /// Returns true if native zero-copy Metal GPU OIDN is available on this Mac.
    pub fn has_zero_copy_oidn(&mut self) -> bool {
        if self.oidn_zc.is_some() {
            return true;
        }
        match ZeroCopyOidn::new(self) {
            Ok(zc) => {
                self.oidn_zc = Some(zc);
                true
            }
            Err(_) => false,
        }
    }

    /// Native-resolution Cycles-quality render using adaptive R2 QMC path tracing
    /// + inline multi-sample AA guides + zero-copy Metal GPU OIDN.
    pub fn render_instant_cycles(
        &mut self,
        sample_scale: u32,
        bounces: u32,
        quality: crate::oidn::Quality,
    ) -> Result<(Vec<u8>, f64), String> {
        let (bytes, _, ms) = self.render_instant_cycles_impl(sample_scale, bounces, quality, false, false)?;
        Ok((bytes, ms))
    }

    /// Zero-copy GPU texture variant of `render_instant_cycles` for native compositor & export.
    pub fn render_instant_cycles_texture(
        &mut self,
        sample_scale: u32,
        bounces: u32,
        quality: crate::oidn::Quality,
        flip_y: bool,
    ) -> Result<(wgpu::Texture, f64), String> {
        let (_, tex, ms) = self.render_instant_cycles_impl(sample_scale, bounces, quality, true, flip_y)?;
        Ok((tex.unwrap(), ms))
    }

    fn render_instant_cycles_impl(
        &mut self,
        sample_scale: u32,
        bounces: u32,
        quality: crate::oidn::Quality,
        texture_only: bool,
        flip_y: bool,
    ) -> Result<(Vec<u8>, Option<wgpu::Texture>, f64), String> {
        let start = Instant::now();
        #[cfg(all(feature = "metalfx", target_os = "macos"))]
        if let Some(fx) = &mut self.metalfx {
            fx.park(&self.device);
        }
        if self.oidn_zc.is_none() {
            self.oidn_zc = Some(ZeroCopyOidn::new(self)?);
        }
        // 1. Native-resolution adaptive QMC trace + inline AA guides (opts.x == 3).
        let prev_live = self.live;
        let prev_instant = self.instant_neural;
        let prev_cycles = self.instant_cycles;
        self.live = false;
        self.instant_neural = false;
        self.instant_cycles = true;
        let ic_timings = std::env::var_os("STUDIO_IC_TIMINGS").is_some();
        let t_trace = Instant::now();
        self.trace_impl(sample_scale.max(1), bounces, true, 64, 0, 0, &|| false, ic_timings, None);
        let trace_gpu_ms = t_trace.elapsed().as_secs_f64() * 1000.0;
        self.live = prev_live;
        self.instant_neural = prev_instant;
        self.instant_cycles = prev_cycles;

        // 2. Bind and GPU-blit accum/bgsum/gbuf -> Metal OIDN private buffers.
        let oidn_start = Instant::now();
        // Spend the saved shadow traversal time on the higher-quality
        // denoiser for simple opaque scenes with the native RT pipeline.
        let opaque_native = self.can_trace_opaque_native();
        let use_guides = self.use_native_guides();
        let q_int = match quality {
            _ if opaque_native && self.base.cam_pos[3] <= 0.0 && self.light_count >= 3 && self.base.opts[1] & 1 == 0 => 6,
            crate::oidn::Quality::Fast => 4,
            crate::oidn::Quality::Balanced => 5,
            crate::oidn::Quality::High => 6,
        };
        let (w, h) = (self.width, self.height);
        if !texture_only {
            let packed_resized = self.ensure_packed_buffer();
            self.ensure_readback_buffer();
            if packed_resized {
                self.oidn_zc.as_mut().unwrap().pack_groups = std::array::from_fn(|_| None);
            }
        }
        let directional_film = opaque_native
            && !use_guides
            && self.pixel_filter == crate::film::PixelFilter::default();
        let _size_changed = {
            let zc = self.oidn_zc.as_mut().unwrap();
            zc.ensure_bound(&self.device, w, h, q_int, &self.ebuf, &self.packed, &self.bgsum)?
        };

        // wgpu copy_buffer_to_texture requires bytes_per_row % 256 == 0 (w % 16 == 0).
        // Reuse a single RGBA32F staging texture across color, albedo, normal,
        // and denoised output so 1080p OIDN avoids allocating 100 MB of extra
        // staging textures.
        let bpr = w * 16;
        let aligned = bpr % 256 == 0;
        if !aligned {
            self.oidn_zc
                .as_mut()
                .unwrap()
                .ensure_stage(&self.device, &self.accum, &self.bgsum, &self.gbuf);
        }
        let t_guides = Instant::now();
        if use_guides {
            let mut enc = self.device.create_command_encoder(&Default::default());
            // Only the densest tiles use this ceiling. Keep lower tiers
            // unchanged for flat surfaces, textures and ordinary edges.
            self.encode_guides_native(&mut enc, if q_int == 6 { 128 } else { 64 });
            self.queue.submit([enc.finish()]);
        }
        let queue_hal = unsafe { self.queue.as_hal::<wgpu::hal::api::Metal>() }
            .ok_or("Zero-copy OIDN requires Metal queue")?;
        let raw_queue: *mut c_void = (queue_hal.as_raw() as *const _ as *mut c_void).cast();
        let zc = self.oidn_zc.as_ref().unwrap();
        let staging_tex = zc.staging_tex.as_ref().unwrap();
        let raw_stage = raw_texture(staging_tex)?;
        let extent = wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 };
        let layout = wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(bpr),
            rows_per_image: Some(h),
        };
        let src_bufs = [&self.accum, &self.bgsum, &self.gbuf];
        for (i, buf) in src_bufs.iter().enumerate() {
            let mut enc = self.device.create_command_encoder(&Default::default());
            if aligned {
                enc.copy_buffer_to_texture(
                    wgpu::TexelCopyBufferInfo { buffer: buf, layout },
                    wgpu::TexelCopyTextureInfo { texture: staging_tex, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
                    extent,
                );
            } else {
                let mut pass = enc.begin_compute_pass(&Default::default());
                pass.set_pipeline(zc.stage.as_ref().unwrap());
                pass.set_bind_group(0, &zc.stage_groups.as_ref().unwrap()[i], &[]);
                pass.dispatch_workgroups(w.div_ceil(8), h.div_ceil(8), 1);
            }
            self.queue.submit([enc.finish()]);
            let ok = unsafe {
                studio_oidn_metal_blit_in_one(raw_queue, raw_stage, zc.mtl_buffers[i], w, h)
            };
            if !ok {
                drop(queue_hal);
                return Err("OIDN Metal blit_in failed".into());
            }
        }
        if ic_timings { self.wait(); }
        let guides_gpu_ms = t_guides.elapsed().as_secs_f64() * 1000.0;
        let t_oidn = Instant::now();

        // 3. Execute Intel OIDN in-place directly on wgpu's Metal command queue (zero CPU stall).
        unsafe { oidnExecuteFilterAsync(zc.filter) };
        ZeroCopyOidn::check_device(zc.device)?;

        let ok_out = unsafe {
            studio_oidn_metal_blit_out(raw_queue, zc.mtl_buffers[0], raw_stage, w, h)
        };
        if ic_timings { unsafe { oidnSyncDevice(zc.device) }; }
        let oidn_gpu_ms = t_oidn.elapsed().as_secs_f64() * 1000.0;
        drop(queue_hal);
        if !ok_out {
            return Err("OIDN Metal blit_out failed".into());
        }
        let t_pack = Instant::now();

        // 4. GPU tone-map + pack into rgba8unorm texture & packed buffer.
        // Radius of the aperture blur at infinity, in pixels. A wide
        // shadow kernel on a nearly focused shot erases contact lines.
        let (contact_radius, shadow_radius) = if use_guides && self.base.backdrop[3] > 0.0 && self.backdrop[3] > 0.5 {
            let blur = self.base.cam_pos[3] * h as f32
                / (2.0 * self.base.cam_up[3] * self.base.cam_fwd[3]).max(1e-6);
            let contact = (blur / 3.0).round().clamp(2.0, 6.0) as u32;
            let broad = (blur / 6.0).round().clamp(4.0, 20.0) as u32;
            (contact, broad.max(contact))
        } else {
            (0, 0)
        };
        let pack_params = Pack {
            dims: [w, h, contact_radius, shadow_radius],
            film_weight: if use_guides { 0.0 } else { self.pixel_filter.neighbour_weight() },
            texture_only: u32::from(texture_only),
            flip_y: u32::from(flip_y),
            // 0 = ordinary filter, 1 = directional emitter footprint,
            // 2 = residual lens sampling noise on opaque interiors.
            film_mode: if use_guides && self.base.backdrop[3] == 0.0 && self.base.cam_pos[3] > 0.0 {
                2
            } else {
                u32::from(directional_film)
            },
            backdrop: self.backdrop,
        };
        let slot = {
            let zc_mut = self.oidn_zc.as_mut().unwrap();
            zc_mut.frame_slot = (zc_mut.frame_slot + 1) % OIDN_FRAME_RING;
            let s = zc_mut.frame_slot;
            zc_mut.ensure_pack_slot(&self.device, s, w, h, &self.ebuf, &self.packed, &self.bgsum);
            s
        };
        let zc = self.oidn_zc.as_ref().unwrap();
        let pack_group = zc.pack_groups[slot].as_ref().unwrap();
        self.queue.write_buffer(&zc.pack_params, 0, bytemuck::bytes_of(&pack_params));
        let mut enc = self.device.create_command_encoder(&Default::default());
        if shadow_radius != 0 {
            // OIDN already consumed the albedo guide. Reuse its storage for
            // the horizontal light sums, without allocating a new frame.
            let mut pass = enc.begin_compute_pass(&Default::default());
            pass.set_pipeline(&zc.horizontal);
            pass.set_bind_group(0, pack_group, &[]);
            pass.dispatch_workgroups(w.div_ceil(8), h.div_ceil(8), 1);
        }
        {
            let mut pass = enc.begin_compute_pass(&Default::default());
            pass.set_pipeline(&zc.pack);
            pass.set_bind_group(0, pack_group, &[]);
            pass.dispatch_workgroups(w.div_ceil(8), h.div_ceil(8), 1);
        }
        if texture_only {
            self.queue.submit([enc.finish()]);
            self.timings.denoise_ms += oidn_start.elapsed().as_secs_f64() * 1000.0;
            let tex = self.oidn_zc.as_ref().unwrap().frame_images[slot].as_ref().unwrap().clone();
            return Ok((Vec::new(), Some(tex), start.elapsed().as_secs_f64() * 1000.0));
        }
        let readback_bytes = u64::from(w) * u64::from(h) * 4;
        enc.copy_buffer_to_buffer(&self.packed, 0, &self.readback, 0, readback_bytes);
        self.queue.submit([enc.finish()]);
        let slice = self.readback.slice(..readback_bytes);
        slice.map_async(wgpu::MapMode::Read, |_| {});
        self.wait();
        let bytes = slice.get_mapped_range().unwrap().to_vec();
        self.readback.unmap();
        if ic_timings {
            let pack_gpu_ms = t_pack.elapsed().as_secs_f64() * 1000.0;
            eprintln!("  [IC_TIMINGS] opaque_native={opaque_native} q={q_int} trace={trace_gpu_ms:.1}ms guides+copy={guides_gpu_ms:.1}ms oidn={oidn_gpu_ms:.1}ms pack+rb={pack_gpu_ms:.1}ms");
        }
        self.timings.denoise_ms += oidn_start.elapsed().as_secs_f64() * 1000.0;
        Ok((bytes, None, start.elapsed().as_secs_f64() * 1000.0))
    }
}

#[cfg(test)]
#[test]
fn native_guides_match_mapped_normals_and_instance_tint() {
    use crate::{
        math::{Vec3, v3},
        mesh::Mesh,
        scene::{self, Camera, Material, Object},
    };

    let mut r = Renderer::new(32, 32).expect("GPU");
    if !r.has_hardware_rt() {
        return;
    }
    r.hardware_rt = true;
    let mut scene = scene::preset("hero", "blue", 0.).unwrap();
    scene.camera = Camera::lens(v3(0., 0., 100.), Vec3::ZERO, 48., 4.);
    scene.shadow_catcher = false;
    scene.lights.clear();
    scene.materials = vec![Material {
        emission: Vec3::splat(1.),
        ..Material::dielectric(Vec3::splat(0.8), 0.8)
    }];
    scene.objects = vec![Object {
        material: 0,
        mesh: Mesh {
            positions: vec![v3(-50., -50., 0.), v3(50., -50., 0.), v3(0., 50., 0.)],
            normals: vec![v3(0., 0., 1.); 3],
            uvs: vec![[0., 0.], [1., 0.], [0.5, 1.]],
            indices: vec![[0, 1, 2]],
            ..Default::default()
        },
    }];
    scene.exposure = 1.;
    let mut p = scene.prepare();
    p.materials[0].maps[3] = 0.;
    p.materials[0].policy[1] = 15.; // Unlit emission inherits instance color.
    let offset = 4 * p.lights.len();
    p.sdata[offset + 4][3] = 1.;
    for (i, channel) in [0.25, 0.5, 1.].into_iter().enumerate() {
        p.sdata[offset + 6 + i][3] = channel;
    }
    r.set_scene(&scene, &p);
    r.set_maps(&[255, 128, 255, 255], 1, 1, 1);
    assert!(r.use_native_guides());
    let mut encoder = r.device.create_command_encoder(&Default::default());
    r.encode_guides_native(&mut encoder, 64);
    r.queue.submit([encoder.finish()]);
    let center = (16 * 32 + 16) * 4;
    let diagonal = std::f32::consts::FRAC_1_SQRT_2;
    for (buffer, expected) in [
        (&r.gbuf, [diagonal, 0., diagonal]),
        (&r.bgsum, [0.2, 0.4, 0.8]),
        (&r.ebuf, [0.25, 0.5, 1.]),
    ] {
        let values = r.read_f32(buffer, 32 * 32 * 16);
        let actual = &values[center..center + 3];
        assert!(
            actual.iter().zip(expected).all(|(a, b)| (a - b).abs() < 0.005),
            "guide {actual:?} vs {expected:?}"
        );
    }
}
