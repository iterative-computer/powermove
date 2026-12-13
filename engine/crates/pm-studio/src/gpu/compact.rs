//! GPU active-pixel stream compaction for adaptive path tracing.
use super::{Renderer, rt_source, storage, trace_source, uniform};

const COMPACT_RT_ENTRY: &str = r#"
@group(2) @binding(0) var<storage, read> compact_pixels: array<u32>;
@group(2) @binding(1) var<storage, read> compact_indirect: array<u32>;
@compute @workgroup_size(64)
fn main_compact(@builtin(global_invocation_id) gid: vec3u) {
  if (gid.x >= compact_indirect[3]) { return; }
  let idx = compact_pixels[gid.x];
  trace_pixel(vec2u(idx % P.dims.x, idx / P.dims.x), true);
}
"#;

const COMPACT_SW_ENTRY: &str = r#"
@group(1) @binding(0) var<storage, read> compact_pixels: array<u32>;
@group(1) @binding(1) var<storage, read> compact_indirect: array<u32>;
@compute @workgroup_size(64)
fn main_compact(@builtin(global_invocation_id) gid: vec3u) {
  if (gid.x >= compact_indirect[3]) { return; }
  let idx = compact_pixels[gid.x];
  trace_pixel(vec2u(idx % P.dims.x, idx / P.dims.x), true);
}
"#;

pub(super) struct Compaction {
    compact_layout: wgpu::BindGroupLayout,
    read_layout: wgpu::BindGroupLayout,
    reset: wgpu::ComputePipeline,
    pixels: wgpu::ComputePipeline,
    finalize: wgpu::ComputePipeline,
    rt_src: Option<(wgpu::ShaderModule, wgpu::PipelineLayout)>,
    rt_trace: std::collections::HashMap<Option<u32>, wgpu::ComputePipeline>,
    sw_trace: Option<wgpu::ComputePipeline>,
    active_pixels: wgpu::Buffer,
    pub(super) indirect: wgpu::Buffer,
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
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("compact.wgsl"),
            source: wgpu::ShaderSource::Wgsl(include_str!("../shaders/compact.wgsl").into()),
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
            size: 16,
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::INDIRECT
                | wgpu::BufferUsages::COPY_SRC,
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
            pixels: make("compact_pixels"),
            finalize: make("compact_finalize"),
            rt_src: None,
            rt_trace: std::collections::HashMap::new(),
            sw_trace: None,
            active_pixels,
            indirect,
            read_group,
            capacity,
        }
    }

    pub(super) fn ensure_size(&mut self, device: &wgpu::Device, width: u32, height: u32) {
        let needed = u64::from(width) * u64::from(height);
        if needed <= self.capacity {
            return;
        }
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

    fn ensure_rt_trace(
        &mut self,
        device: &wgpu::Device,
        trace_layout: &wgpu::BindGroupLayout,
        rt_layout: &wgpu::BindGroupLayout,
        cap_mask: Option<u32>,
    ) -> &wgpu::ComputePipeline {
        let (module, pl) = self.rt_src.get_or_insert_with(|| {
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("trace rt compact"),
                source: wgpu::ShaderSource::Wgsl(
                    format!("{}\n{COMPACT_RT_ENTRY}", rt_source()).into(),
                ),
            });
            let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("trace rt compact"),
                bind_group_layouts: &[Some(trace_layout), Some(rt_layout), Some(&self.read_layout)],
                immediate_size: 0,
            });
            (module, pl)
        });
        if !self.rt_trace.contains_key(&cap_mask) {
            if self.rt_trace.len() >= 16 {
                self.rt_trace.clear();
            }
            let constants = cap_mask.map(|mask| [("cap_mask", f64::from(mask)), ("trace_mode", 0.0)]);
            let pipe = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("trace rt compact"),
                layout: Some(pl),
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
            });
            self.rt_trace.insert(cap_mask, pipe);
        }
        &self.rt_trace[&cap_mask]
    }

    fn ensure_sw_trace(
        &mut self,
        device: &wgpu::Device,
        trace_layout: &wgpu::BindGroupLayout,
    ) -> &wgpu::ComputePipeline {
        if self.sw_trace.is_none() {
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("trace sw compact"),
                source: wgpu::ShaderSource::Wgsl(
                    format!("{}\n{COMPACT_SW_ENTRY}", trace_source()).into(),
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

impl Renderer {
    pub(super) fn encode_compact_step(
        &mut self,
        enc: &mut wgpu::CommandEncoder,
        trace_group: &wgpu::BindGroup,
        run_compact: bool,
        specialize_mask: Option<u32>,
    ) {
        let (w, h) = (self.width, self.height);
        let use_rt = self.uses_hardware_rt();
        if self.compaction.is_none() {
            self.compaction = Some(Compaction::new(&self.device, w, h));
        }
        let compact = self.compaction.as_mut().unwrap();
        compact.ensure_size(&self.device, w, h);
        if run_compact {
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
            // Separate compute passes guarantee Metal storage-buffer barriers
            // between reset -> pixel compaction -> indirect arg finalization.
            {
                let mut pass = enc.begin_compute_pass(&Default::default());
                pass.set_bind_group(0, &group, &[]);
                pass.set_pipeline(&compact.reset);
                pass.dispatch_workgroups(1, 1, 1);
            }
            {
                let mut pass = enc.begin_compute_pass(&Default::default());
                pass.set_bind_group(0, &group, &[]);
                pass.set_pipeline(&compact.pixels);
                pass.dispatch_workgroups(w.div_ceil(8), h.div_ceil(8), 1);
            }
            {
                let mut pass = enc.begin_compute_pass(&Default::default());
                pass.set_bind_group(0, &group, &[]);
                pass.set_pipeline(&compact.finalize);
                pass.dispatch_workgroups(1, 1, 1);
            }
        }
        if use_rt {
            let rt = self.rt.as_ref().unwrap();
            let pipe = compact.ensure_rt_trace(&self.device, &self.trace_layout, &rt.layout, specialize_mask);
            let mut pass = enc.begin_compute_pass(&Default::default());
            pass.set_pipeline(pipe);
            pass.set_bind_group(0, trace_group, &[]);
            pass.set_bind_group(1, rt.group.as_ref(), &[]);
            pass.set_bind_group(2, &compact.read_group, &[]);
            pass.dispatch_workgroups_indirect(&compact.indirect, 0);
        } else {
            let pipe = compact.ensure_sw_trace(&self.device, &self.trace_layout);
            let mut pass = enc.begin_compute_pass(&Default::default());
            pass.set_pipeline(pipe);
            pass.set_bind_group(0, trace_group, &[]);
            pass.set_bind_group(1, &compact.read_group, &[]);
            pass.dispatch_workgroups_indirect(&compact.indirect, 0);
        }
    }
}

#[cfg(test)]
mod tests {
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
            relative_error: 0.02,
            absolute_error: 0.002,
        };
        r.set_scene(&scene, &prepared);
        assert!(r.uses_hardware_rt());
        r.set_adaptive_sampling(adaptive);
        r.trace(16, 4, true, 64);
        let specialized = r.finish(0).0;

        // Clear CAP_VALID so specialized_cap_mask returns None (unspecialized path).
        r.scene_caps = 0;
        r.set_adaptive_sampling(adaptive);
        r.trace(16, 4, true, 64);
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
