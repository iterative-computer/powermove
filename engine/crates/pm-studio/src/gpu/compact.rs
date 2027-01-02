//! GPU active-pixel stream compaction for adaptive path tracing.
use super::{Renderer, storage, trace_source, uniform};

pub(super) const RT_ENTRY_SOURCE: &str = concat!(
    "@group(2) @binding(0) var<storage, read> compact_pixels: array<u32>;\n",
    "@group(2) @binding(1) var<storage, read> compact_indirect: array<u32>;\n",
    "@compute @workgroup_size(64)\n",
    "fn main_compact(@builtin(global_invocation_id) gid: vec3u, @builtin(num_workgroups) groups: vec3u,\n",
    "                @builtin(local_invocation_index) lid: u32) {\n",
    "  // Match the regular tracer. All lanes must reach the light cache barrier.\n",
    "  load_wg_lights(lid);\n",
    "  // Word 7 is where this part of the list starts, 0 for all of it.\n",
    "  let slot = compact_indirect[7] + gid.x + gid.y * groups.x * 64u;\n",
    "  if (slot >= compact_indirect[3]) { return; }\n",
    "  let idx = compact_pixels[slot];\n",
    "  trace_pixel(vec2u(idx % P.dims.x, idx / P.dims.x), true);\n",
    "}\n",
);

/// Fixed four-sample product batches only. Construct the first list at
/// the requested minimum. After that, a pixel can leave the list
/// only at a coverage floor (16, 64, 128) or a specular floor (16, 24,
/// 32, 128). Flags and mixed coverage persist. The host caps this mode
/// at 128. Adaptive noise tests must still rebuild after every batch.
pub(super) fn refresh_product_list(completed: u32, minimum: u32) -> bool {
    completed == minimum.next_multiple_of(4)
        || (completed >= minimum && matches!(completed, 8 | 12 | 16 | 24 | 32 | 40 | 48 | 56 | 64 | 80 | 96))
}

const COMPACT_SW_ENTRY: &str = r#"
@group(1) @binding(0) var<storage, read> compact_pixels: array<u32>;
@group(1) @binding(1) var<storage, read> compact_indirect: array<u32>;
"#;

const COMPACT_MAIN: &str = r#"
@compute @workgroup_size(64)
fn main_compact(@builtin(global_invocation_id) gid: vec3u, @builtin(num_workgroups) groups: vec3u,
                @builtin(local_invocation_index) lid: u32) {
  // Match the regular tracer. All lanes must reach the light cache barrier.
  load_wg_lights(lid);
  // Word 7 is where this part of the list starts, 0 for all of it.
  let slot = compact_indirect[7] + gid.x + gid.y * groups.x * 64u;
  if (slot >= compact_indirect[3]) { return; }
  let idx = compact_pixels[slot];
  trace_pixel(vec2u(idx % P.dims.x, idx / P.dims.x), true);
}
"#;

/// A run of the active pixel list. A frame that gives way to input traces the
/// list in parts, so that it can stop between two of them.
#[derive(Clone, Copy)]
pub(super) struct Part {
    pub start: u32,
    pub count: u32,
}

/// How many pixels a part holds: as many as the GPU traces in [`Self::PART_MS`].
pub(super) struct Parts {
    pixel_samples: f64,
}

impl Parts {
    /// Long enough that waiting between parts costs little, and short enough
    /// that a frame made to wait for one is not noticed.
    const PART_MS: f64 = 24.0;

    pub(super) fn new() -> Self {
        Self { pixel_samples: 1_048_576.0 }
    }

    /// The part from `start` of a list of `total` pixels. A multiple of 64
    /// keeps the workgroups those of the undivided list.
    pub(super) fn next(&self, start: u32, total: u32, samples: u32) -> Part {
        let count = (self.pixel_samples / f64::from(samples.max(1)) / 64.0).clamp(64.0, 65_535.0) as u32 * 64;
        Part { start, count: count.min(total - start) }
    }

    pub(super) fn note(&mut self, part: Part, samples: u32, ms: f64) {
        let done = f64::from(part.count) * f64::from(samples);
        let fits = done * Self::PART_MS / ms.max(0.1);
        self.pixel_samples = fits.clamp(self.pixel_samples * 0.25, self.pixel_samples * 2.0);
    }
}

/// What a tracing pipeline is compiled for: the scene's two feature masks and
/// whether its rays may pass for opaque ones.
type RtKey = (Option<u32>, u32, bool);

fn rt_trace_pipeline(
    device: &wgpu::Device,
    module: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    (cap_mask, cap_mask2, opaque_native): RtKey,
) -> wgpu::ComputePipeline {
    super::expect_cut_down(cap_mask.is_some());
    let constants = cap_mask.map(|mask| [
        ("cap_mask", f64::from(mask)),
        ("cap_mask2", f64::from(cap_mask2)),
        ("trace_mode", 0.0),
        ("opaque_native", f64::from(u8::from(opaque_native))),
    ]);
    device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some("trace rt compact"),
        layout: Some(layout),
        module,
        entry_point: Some("main_compact"),
        compilation_options: match &constants {
            Some(c) => wgpu::PipelineCompilationOptions {
                constants: c,
                ..Default::default()
            },
            None => Default::default(),
        },
        cache: None,
    })
}

pub(super) struct Compaction {
    compact_layout: wgpu::BindGroupLayout,
    read_layout: wgpu::BindGroupLayout,
    reset: wgpu::ComputePipeline,
    count: wgpu::ComputePipeline,
    pixels: wgpu::ComputePipeline,
    finalize: wgpu::ComputePipeline,
    rt_pl: Option<wgpu::PipelineLayout>,
    rt_trace: std::collections::HashMap<RtKey, wgpu::ComputePipeline>,
    /// One on its way on another thread: see [`Renderer::compact_pipeline_comes`].
    rt_ahead: Option<(RtKey, std::thread::JoinHandle<wgpu::ComputePipeline>)>,
    sw_trace: Option<wgpu::ComputePipeline>,
    active_pixels: wgpu::Buffer,
    pub(super) indirect: wgpu::Buffer,
    count_readback: wgpu::Buffer,
    read_group: wgpu::BindGroup,
    capacity: u64,
}

impl Compaction {
    pub(super) fn new(device: &wgpu::Device, width: u32, height: u32) -> Self {
        let compact_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("studio compact"),
            entries: &[
                uniform(0),
                storage(1, true),
                storage(2, true),
                storage(3, true),
                storage(4, true),
                storage(5, false),
                storage(6, false),
            ],
        });
        let read_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("studio compact read"),
            entries: &[storage(0, true), storage(1, true)],
        });
        let module = super::own_kernel(device, wgpu::ShaderModuleDescriptor {
            label: Some("compact.wgsl"),
            source: wgpu::ShaderSource::Wgsl(concat!(
                include_str!("../shaders/queue-grid.wgsl"),
                include_str!("../shaders/compact.wgsl"),
            ).into()),
        });
        let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("studio compact"),
            bind_group_layouts: &[Some(&compact_layout)],
            immediate_size: 0,
        });
        let make = |entry: &str| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: Some(&pl),
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        let capacity = u64::from(width) * u64::from(height);
        let active_pixels = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("active pixels"),
            size: (capacity.max(1) * 4),
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let indirect = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("compact indirect"),
            size: 48,
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::INDIRECT
                | wgpu::BufferUsages::COPY_SRC
                | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let count_readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("compact active count readback"),
            size: 16,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let read_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("compact read"),
            layout: &read_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: active_pixels.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: indirect.as_entire_binding(),
                },
            ],
        });
        Self {
            compact_layout,
            read_layout,
            reset: make("compact_reset"),
            count: make("compact_count"),
            pixels: make("compact_pixels"),
            finalize: make("compact_finalize"),
            rt_pl: None,
            rt_trace: std::collections::HashMap::new(),
            rt_ahead: None,
            sw_trace: None,
            active_pixels,
            indirect,
            count_readback,
            read_group,
            capacity,
        }
    }

    pub(super) fn ensure_size(&mut self, device: &wgpu::Device, width: u32, height: u32) {
        let needed = u64::from(width) * u64::from(height);
        if needed > self.capacity {
            self.make_room(device, needed);
        }
    }

    /// The list is made again for the next trace.
    pub(super) fn release(&mut self, device: &wgpu::Device) {
        self.make_room(device, 0);
    }

    fn make_room(&mut self, device: &wgpu::Device, needed: u64) {
        self.active_pixels = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("active pixels"),
            size: needed.max(1) * 4,
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        self.read_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("compact read"),
            layout: &self.read_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.active_pixels.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: self.indirect.as_entire_binding(),
                },
            ],
        });
        self.capacity = needed;
    }

    fn rt_trace_layout(
        &mut self,
        device: &wgpu::Device,
        trace_layout: &wgpu::BindGroupLayout,
        rt_layout: &wgpu::BindGroupLayout,
    ) -> wgpu::PipelineLayout {
        self.rt_pl.get_or_insert_with(|| {
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("trace rt compact"),
                bind_group_layouts: &[Some(trace_layout), Some(rt_layout), Some(&self.read_layout)],
                immediate_size: 0,
            })
        }).clone()
    }

    fn ensure_rt_trace(
        &mut self,
        device: &wgpu::Device,
        module: &wgpu::ShaderModule,
        trace_layout: &wgpu::BindGroupLayout,
        rt_layout: &wgpu::BindGroupLayout,
        cap_mask: Option<u32>,
        cap_mask2: u32,
        opaque_native: bool,
    ) -> &wgpu::ComputePipeline {
        let key = (cap_mask, cap_mask2, opaque_native);
        if !self.rt_trace.contains_key(&key) {
            let pipe = match self.rt_ahead.take_if(|(ahead, _)| *ahead == key) {
                Some((_, job)) => job.join().expect("compact pipeline"),
                None => rt_trace_pipeline(device, module, &self.rt_trace_layout(device, trace_layout, rt_layout), key),
            };
            if self.rt_trace.len() >= 16 {
                self.rt_trace.clear();
            }
            self.rt_trace.insert(key, pipe);
        }
        &self.rt_trace[&key]
    }

    #[cfg(test)]
    pub(super) fn is_cut_down(&self) -> bool {
        self.sw_trace.is_none() && !self.rt_trace.is_empty() && self.rt_trace.keys().all(|(mask, ..)| mask.is_some())
    }

    fn ensure_sw_trace(
        &mut self,
        device: &wgpu::Device,
        trace_layout: &wgpu::BindGroupLayout,
    ) -> &wgpu::ComputePipeline {
        if self.sw_trace.is_none() {
            let module = super::own_kernel(device, wgpu::ShaderModuleDescriptor {
                label: Some("trace sw compact"),
                source: wgpu::ShaderSource::Wgsl(
                    format!("{}\n{COMPACT_SW_ENTRY}{COMPACT_MAIN}", trace_source()).into(),
                ),
            });
            let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("trace sw compact"),
                bind_group_layouts: &[Some(trace_layout), Some(&self.read_layout)],
                immediate_size: 0,
            });
            self.sw_trace = Some(device.create_compute_pipeline(
                &wgpu::ComputePipelineDescriptor {
                    label: Some("trace sw compact"),
                    layout: Some(&pl),
                    module: &module,
                    entry_point: Some("main_compact"),
                    compilation_options: Default::default(),
                    cache: None,
                },
            ));
        }
        self.sw_trace.as_ref().unwrap()
    }
}

/// The rays a pixel gets from each of the `moments` of an exposure, every time
/// they are gone through: twice as many in all each time, from about `least` to
/// about `most`.
pub(super) fn exposure_shares(moments: u32, least: u32, most: u32) -> Vec<u32> {
    let mut shares = vec![(least / moments).max(1)];
    loop {
        let each: u32 = shares.iter().sum();
        let left = (most / moments).saturating_sub(each);
        let more = if left < 2 * each { left } else { each };
        if more == 0 {
            return shares;
        }
        shares.push(more);
    }
}

#[test]
fn an_exposure_spends_what_a_sharp_frame_may() {
    assert_eq!(exposure_shares(8, 32, 256), [4, 4, 8, 16]);
    assert_eq!(exposure_shares(5, 32, 256), [6, 6, 12, 27]);
    assert_eq!(exposure_shares(31, 32, 256), [1, 1, 2, 4]);
    assert_eq!(exposure_shares(2, 32, 32), [16]);
}

impl Renderer {
    #[cfg_attr(not(feature = "oidn"), allow(dead_code))]
    pub(super) fn ensure_compact_pipeline(
        &mut self,
        specialize_mask: Option<u32>,
        cap_mask2: u32,
        opaque_native: bool,
    ) {
        let (w, h) = (self.width, self.height);
        let use_rt = self.uses_hardware_rt();
        if self.compaction.is_none() {
            self.compaction = Some(Compaction::new(&self.device, w, h));
        }
        let compact = self.compaction.as_mut().unwrap();
        compact.ensure_size(&self.device, w, h);
        if use_rt {
            let rt = self.rt.as_ref().unwrap();
            let _ = compact.ensure_rt_trace(
                &self.device,
                &rt.module,
                &self.trace_layout,
                &rt.layout,
                specialize_mask,
                cap_mask2,
                opaque_native,
            );
        } else {
            let _ = compact.ensure_sw_trace(&self.device, &self.trace_layout);
        }
    }

    /// Has the pipeline of [`Self::ensure_compact_pipeline`] compiled on another
    /// thread: whether it is there. It can take a second after an update, and a
    /// frame that gives way to input must not wait that long.
    pub(super) fn compact_pipeline_comes(&mut self, mask: Option<u32>, cap_mask2: u32, opaque_native: bool) -> bool {
        if !self.uses_hardware_rt() {
            return true;
        }
        let (w, h) = (self.width, self.height);
        let compact = self.compaction.get_or_insert_with(|| Compaction::new(&self.device, w, h));
        let key = (mask, cap_mask2, opaque_native);
        if compact.rt_trace.contains_key(&key) {
            return true;
        }
        if compact.rt_ahead.as_ref().is_none_or(|(ahead, _)| *ahead != key) {
            let rt = self.rt.as_ref().unwrap();
            let layout = compact.rt_trace_layout(&self.device, &self.trace_layout, &rt.layout);
            let (device, module) = (self.device.clone(), rt.module.clone());
            let job = std::thread::Builder::new()
                .name(super::programs::THREAD.into())
                .spawn(move || rt_trace_pipeline(&device, &module, &layout, key));
            let Ok(job) = job else { return true };
            compact.rt_ahead = Some((key, job));
        }
        compact.rt_ahead.as_ref().is_none_or(|(_, job)| job.is_finished())
    }

    pub(super) fn encode_compact_prepare(
        &mut self,
        enc: &mut wgpu::CommandEncoder,
        copy_count: bool,
    ) {
        let (w, h) = (self.width, self.height);
        if self.compaction.is_none() {
            self.compaction = Some(Compaction::new(&self.device, w, h));
        }
        let compact = self.compaction.as_mut().unwrap();
        compact.ensure_size(&self.device, w, h);
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("compact"),
            layout: &compact.compact_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.params.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: self.scene_buffers[3].as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: self.accum.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: self.bgsum.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: self.ebuf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: compact.active_pixels.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: compact.indirect.as_entire_binding(),
                },
            ],
        });
        // Separate compute passes guarantee Metal storage-buffer barriers:
        // reset -> bucket count -> prefix/indirect finalize -> ordered bucket scatter.
        {
            let mut pass = enc.begin_compute_pass(&Default::default());
            pass.set_bind_group(0, &group, &[]);
            pass.set_pipeline(&compact.reset);
            pass.dispatch_workgroups(1, 1, 1);
        }
        {
            let mut pass = enc.begin_compute_pass(&Default::default());
            pass.set_bind_group(0, &group, &[]);
            pass.set_pipeline(&compact.count);
            pass.dispatch_workgroups(w.div_ceil(8), h.div_ceil(8), 1);
        }
        {
            let mut pass = enc.begin_compute_pass(&Default::default());
            pass.set_bind_group(0, &group, &[]);
            pass.set_pipeline(&compact.finalize);
            pass.dispatch_workgroups(1, 1, 1);
        }
        {
            let mut pass = enc.begin_compute_pass(&Default::default());
            pass.set_bind_group(0, &group, &[]);
            pass.set_pipeline(&compact.pixels);
            pass.dispatch_workgroups(w.div_ceil(8), h.div_ceil(8), 1);
        }
        if copy_count {
            enc.copy_buffer_to_buffer(&compact.indirect, 0, &compact.count_readback, 0, 16);
        }
    }

    #[cfg_attr(not(feature = "oidn"), allow(dead_code))]
    pub(super) fn read_compact_active_count(&self) -> Result<u32, String> {
        let Some(compact) = self.compaction.as_ref() else { return Ok(0); };
        let slice = compact.count_readback.slice(..16);
        let status = std::sync::Arc::new(std::sync::Mutex::new(None::<Result<(), wgpu::BufferAsyncError>>));
        let status_cb = status.clone();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            *status_cb.lock().unwrap() = Some(res);
        });
        self.wait();
        match status.lock().unwrap().take() {
            Some(Ok(())) => {}
            Some(Err(e)) => return Err(format!("GPU compaction readback failed: {e}")),
            None => return Err("GPU compaction readback did not complete".into()),
        }
        let count = {
            let mapped = slice
                .get_mapped_range()
                .map_err(|e| format!("GPU compaction range error: {e}"))?;
            let words: &[u32] = bytemuck::cast_slice(&mapped);
            words[3]
        };
        compact.count_readback.unmap();
        Ok(count)
    }

    pub(super) fn encode_compact_step(
        &mut self,
        enc: &mut wgpu::CommandEncoder,
        trace_group: &wgpu::BindGroup,
        run_compact: bool,
        specialize_mask: Option<u32>,
        cap_mask2: u32,
        opaque_native: bool,
        part: Option<Part>,
    ) {
        let (w, h) = (self.width, self.height);
        let use_rt = self.uses_hardware_rt();
        if run_compact {
            self.encode_compact_prepare(enc, false);
        } else {
            if self.compaction.is_none() {
                self.compaction = Some(Compaction::new(&self.device, w, h));
            }
            self.compaction.as_mut().unwrap().ensure_size(&self.device, w, h);
        }
        let compact = self.compaction.as_mut().unwrap();
        self.queue.write_buffer(&compact.indirect, 28, &part.map_or(0, |p| p.start).to_ne_bytes());
        let indirect = compact.indirect.clone();
        let dispatch = |pass: &mut wgpu::ComputePass<'_>| match part {
            Some(part) => pass.dispatch_workgroups(part.count.div_ceil(64), 1, 1),
            None => pass.dispatch_workgroups_indirect(&indirect, 0),
        };
        if use_rt {
            let rt = self.rt.as_ref().unwrap();
            let pipe = compact.ensure_rt_trace(
                &self.device,
                &rt.module,
                &self.trace_layout,
                &rt.layout,
                specialize_mask,
                cap_mask2,
                opaque_native,
            );
            let mut pass = enc.begin_compute_pass(&Default::default());
            pass.set_pipeline(pipe);
            pass.set_bind_group(0, trace_group, &[]);
            pass.set_bind_group(1, rt.group.as_ref(), &[]);
            pass.set_bind_group(2, &compact.read_group, &[]);
            dispatch(&mut pass);
        } else {
            let pipe = compact.ensure_sw_trace(&self.device, &self.trace_layout);
            let mut pass = enc.begin_compute_pass(&Default::default());
            pass.set_pipeline(pipe);
            pass.set_bind_group(0, trace_group, &[]);
            pass.set_bind_group(1, &compact.read_group, &[]);
            dispatch(&mut pass);
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn product_lists_refresh_at_every_possible_stop() {
        for minimum in 16u32..=128 {
            for floor in [16, 24, 32, 64, 128] {
                let mut active = true;
                for completed in (0..128).step_by(4) {
                    let needed = completed < minimum.max(floor);
                    if super::refresh_product_list(completed, minimum) {
                        active = needed;
                    }
                    assert_eq!(active, needed, "minimum={minimum} floor={floor} after={completed}");
                }
            }
        }
    }

    // Even a two-triangle material can cover every pixel. Use an odd extent
    // above 65,535 * 64 so the second dispatch row has inactive lanes.
    #[test]
    #[ignore = "requires a hardware RT adapter and large storage buffers"]
    fn large_anisotropic_and_adaptive_queues_cover_every_pixel() {
        use crate::math::{Vec3, v3};
        use crate::scene::{Material, Object};

        let extent = 2049;
        let mut r = super::Renderer::new(extent, extent).unwrap();
        let mut scene = crate::scene::preset("hero", "starlight", 0.).unwrap();
        scene.camera.position = v3(0., 0., 5.);
        scene.camera.target = Vec3::ZERO;
        scene.camera.f_stop = 0.;
        scene.camera.fov = 45.;
        scene.materials = vec![
            Material { anisotropy: 0.6, ..Material::metal(Vec3::splat(0.6), 0.4) },
            Material::dielectric(Vec3::splat(0.5), 0.5),
        ];
        scene.objects = vec![
            Object {
                mesh: crate::mesh::load_obj(
                    "v -8 -8 0\nv 8 -8 0\nv 8 8 0\nv -8 8 0\nf 1 2 3\nf 1 3 4",
                    1.,
                ),
                material: 0,
            },
            Object { mesh: crate::mesh::sphere(v3(20., 0., 0.), 1., 4, 8), material: 1 },
        ];
        r.set_scene(&scene, &scene.prepare());
        assert!(r.uses_hardware_rt());
        assert!(r.use_aniso_split(r.specialized_cap_mask(false)).is_some());
        r.set_adaptive_sampling(crate::environment::AdaptiveSampling {
            enabled: true,
            min_samples: 4,
            relative_error: 0.,
            absolute_error: 0.,
        });
        r.trace(4, 1, true, 64);
        assert!(r.rt.as_ref().unwrap().aniso_split.is_some());
        assert!(r.sample_counts().iter().all(|&n| n == 4.));

        // Zero error tolerances keep every pixel active after the four-sample floor.
        r.trace(1, 1, false, 64);
        let indirect = &r.compaction.as_ref().unwrap().indirect;
        let args: Vec<_> = r.read_f32(indirect, 16).into_iter().map(f32::to_bits).collect();
        assert_eq!(args, [32801, 2, 1, extent * extent]);
        assert!(r.sample_counts().iter().all(|&n| n == 5.));
    }

    #[test]
    fn a_list_is_covered_by_its_parts() {
        let mut parts = super::Parts::new();
        for (total, ms) in [(1u32, 0.01), (64, 500.), (2049 * 2049, 24.), (3840 * 2160, 90.), (3840 * 2160, 1.)] {
            let mut start = 0;
            while start < total {
                let part = parts.next(start, total, 4);
                assert!(part.start == start && part.count > 0 && part.count.div_ceil(64) <= 65_535);
                parts.note(part, 4, ms);
                start += part.count;
                assert!(start == total || start % 64 == 0);
            }
            assert_eq!(start, total);
        }
    }

    #[cfg(feature = "oidn")]
    #[test]
    fn a_frame_that_can_stop_early_is_the_same_picture() {
        let scene = crate::scene::preset("hero", "starlight", 0.).unwrap();
        let prepared = scene.prepare();
        let Ok(mut r) = super::Renderer::new(320, 200) else { return };
        if !r.hardware_rt {
            return;
        }
        r.set_scene(&scene, &prepared);
        let config = super::super::AdaptiveConfig {
            min_samples: 8, max_samples: 48, relative_error: 0.05, absolute_error: 0.01,
            budget_ms: 0, fast_adaptive: true,
        };
        let whole = r.trace_adaptive_variable(config, 6, 64, false, None).unwrap();
        let expected = (r.linear_beauty(), r.sample_counts());
        let asked = std::cell::Cell::new(0);
        let never = || { asked.set(asked.get() + 1); false };
        let parts = r.trace_adaptive_variable(config, 6, 64, false, Some(&never)).unwrap();
        assert_eq!((whole.1, whole.2, whole.3), (parts.1, parts.2, parts.3));
        assert!(expected == (r.linear_beauty(), r.sample_counts()), "the parts drew another picture");

        // Stopped between any two parts, it says so and leaves nothing behind.
        for stop in 0..asked.get() {
            asked.set(0);
            let at = || { asked.set(asked.get() + 1); asked.get() > stop };
            let stopped = r.trace_adaptive_variable(config, 6, 64, false, Some(&at));
            assert_eq!(stopped.unwrap_err(), crate::SUPERSEDED);
        }
        r.trace_adaptive_variable(config, 6, 64, false, None).unwrap();
        assert!(expected == (r.linear_beauty(), r.sample_counts()), "a stopped frame left a trace");
    }

    #[test]
    fn specialized_compact_matches_unspecialized_pixels() {
        let scene = crate::scene::preset("hero", "starlight", 0.).unwrap();
        let prepared = scene.prepare();
        let Ok(mut r) = super::Renderer::new(48, 32) else { return };
        // The RT bind group only exists after set_scene.
        if !r.hardware_rt {
            return;
        }
        let adaptive = crate::environment::AdaptiveSampling {
            enabled: true,
            min_samples: 4,
            relative_error: 0.,
            absolute_error: 0.,
        };
        // The two kernels round differently, and which way a borderline path
        // turns differs with the GPU: at 16 samples one path is worth 24
        // levels. Compare converged pictures, where only a real difference
        // between the kernels is left.
        const SAMPLES: u32 = 2048;
        r.set_scene(&scene, &prepared);
        assert!(r.uses_hardware_rt());
        r.set_adaptive_sampling(adaptive);
        r.trace(SAMPLES, 4, true, 64);
        assert!(r.compaction.is_some());
        let specialized = r.finish(0).0;

        // Clear CAP_VALID so specialized_cap_mask returns None (unspecialized path).
        r.scene_caps = 0;
        r.set_adaptive_sampling(adaptive);
        r.trace(SAMPLES, 4, true, 64);
        let unspecialized = r.finish(0).0;

        assert_eq!(specialized.len(), unspecialized.len());
        let max_diff = specialized
            .iter()
            .zip(&unspecialized)
            .map(|(&a, &b)| a.abs_diff(b))
            .max()
            .unwrap_or(0);
        assert!(max_diff <= 1, "specialized compact diverged: max_diff={max_diff}");
    }
}
