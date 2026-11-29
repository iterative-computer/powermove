//! Bind groups kept across frames (docs/engine/perfbench.md).
//!
//! A composition pass bound its quads' uniform buffer and every textured
//! draw's view through a bind group made for that frame: about a hundred
//! bind group creations a frame on the 500-layer synthetic project, where
//! today's WebGL viewer binds the same textures and buffers again without
//! creating anything. The buffers come from the frame-to-frame uniform pool
//! and the views from long-lived targets and caches (the target pool, the
//! media and vector caches), so the same groups are made frame after frame.
//!
//! A group is a pure function of its layout and resources, and wgpu views
//! and buffers compare by identity, so a group made for a view or buffer is
//! the group any later frame would make for it. A group keeps its resources
//! alive, so entries a frame did not use are dropped when it ends, and
//! [`BindCache::clear`] drops all of them (the renderer's trim).

use std::collections::{HashMap, HashSet};

type ResampleKey = (wgpu::TextureView, wgpu::TextureView);

/// Every resource a compositing pass' bind group names. Its uniform's bytes
/// are not part of the key: the group names the buffer range, which the
/// frame's ordered uniform upload fills before the submission that reads it.
#[derive(Clone, PartialEq, Eq, Hash)]
struct OpKey {
    buffer: wgpu::Buffer,
    offset: u64,
    size: u64,
    a: wgpu::TextureView,
    b: wgpu::TextureView,
    coverage: wgpu::TextureView,
}

pub(crate) struct BindCache {
    textures: HashMap<wgpu::TextureView, (wgpu::BindGroup, u64)>,
    quads: HashMap<(wgpu::Buffer, u64), (wgpu::BindGroup, u64)>,
    resamples: HashMap<ResampleKey, (wgpu::BindGroup, u64)>,
    /// `resamples` grouped by their mip tail's backing texture. A recycled
    /// tail retires only the handful of keys under that texture; without the
    /// index every level-2 draw scanned every resample binding to find them.
    resample_tails: HashMap<wgpu::Texture, Vec<ResampleKey>>,
    ops: HashMap<OpKey, (wgpu::BindGroup, u64)>,
    /// Compatibility rasters' textures on this renderer's device, kept while
    /// frames draw them ([`crate::compat::Uploads`]).
    pub compat: crate::compat::Uploads,
    frame: u64,
    budget: u64,
    /// [`Self::retained_bytes`] as last measured, while no binding changed
    /// since (`None` once one did). Measuring builds two sets over every
    /// group; the engine reads it once a loop pass and every frame's end
    /// trims by it.
    retained: Option<u64>,
}

impl Default for BindCache {
    fn default() -> Self {
        Self {
            textures: HashMap::new(),
            quads: HashMap::new(),
            resamples: HashMap::new(),
            resample_tails: HashMap::new(),
            ops: HashMap::new(),
            compat: Default::default(),
            frame: 0,
            budget: 32 << 20,
            retained: Some(0),
        }
    }
}

impl BindCache {
    /// A frame starts.
    pub fn begin_frame(&mut self) {
        self.frame += 1;
    }

    /// A frame ended: groups it did not use go (and with them the
    /// resources only they kept alive).
    pub fn end_frame(&mut self) {
        let frame = self.frame;
        let before = self.len();
        let resamples_before = self.resamples.len();
        self.textures.retain(|_, (_, used)| *used == frame);
        self.quads.retain(|_, (_, used)| *used == frame);
        self.resamples.retain(|_, (_, used)| *used == frame);
        self.ops.retain(|_, (_, used)| *used == frame);
        if self.resamples.len() != resamples_before {
            self.rebuild_resample_tails();
        }
        if self.len() != before {
            self.retained = None;
        }
        self.compat.end_frame(frame);
        self.trim();
    }

    /// The texture of a compatibility raster this frame draws.
    pub fn compat_view(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        raster: &std::sync::Arc<crate::compat::CompatRaster>,
        precision: pm_protocol::color::Precision,
    ) -> wgpu::TextureView {
        self.compat
            .view(device, queue, raster, precision, self.frame)
    }

    pub fn clear(&mut self) {
        self.clear_bindings();
        self.compat.clear();
    }

    pub(crate) fn drop_textures(&mut self, views: &[wgpu::TextureView]) {
        for view in views {
            self.textures.remove(view);
        }
        // A wide vector trim can carry hundreds of views while the frame has
        // hundreds of groups: identity-set membership keeps the retain pass
        // linear in groups rather than groups × views.
        let dropped: HashSet<_> = views.iter().cloned().collect();
        let resamples_before = self.resamples.len();
        self.resamples.retain(|(image, intermediate), _| {
            !dropped.contains(image) && !dropped.contains(intermediate)
        });
        if self.resamples.len() != resamples_before {
            self.rebuild_resample_tails();
        }
        self.ops.retain(|key, _| {
            !dropped.contains(&key.a)
                && !dropped.contains(&key.b)
                && !dropped.contains(&key.coverage)
        });
        self.retained = None;
    }

    fn clear_bindings(&mut self) {
        self.textures.clear();
        self.quads.clear();
        self.resamples.clear();
        self.resample_tails.clear();
        self.ops.clear();
        self.retained = Some(0);
    }

    /// Groups held, in every map.
    fn len(&self) -> usize {
        self.textures.len() + self.quads.len() + self.resamples.len() + self.ops.len()
    }

    /// Rebuild the mip-tail index after a bulk eviction.
    fn rebuild_resample_tails(&mut self) {
        self.resample_tails.clear();
        for key in self.resamples.keys() {
            self.resample_tails
                .entry(key.1.texture().clone())
                .or_default()
                .push(key.clone());
        }
    }

    /// Add one resample key to the tail index (a miss insertion's key).
    fn index_resample(&mut self, key: &ResampleKey) {
        self.resample_tails
            .entry(key.1.texture().clone())
            .or_default()
            .push(key.clone());
    }

    /// Drop one resample key from the tail index.
    fn unindex_resample(&mut self, key: &ResampleKey) {
        let texture = key.1.texture().clone();
        if let Some(keys) = self.resample_tails.get_mut(&texture) {
            if let Some(at) = keys.iter().position(|k| k == key) {
                keys.swap_remove(at);
            }
            if keys.is_empty() {
                self.resample_tails.remove(&texture);
            }
        }
    }

    pub fn set_budget(&mut self, bytes: u64) {
        self.budget = bytes;
        self.trim();
    }

    fn trim(&mut self) {
        // The last frame can contain hundreds of transient textures. Keeping
        // its bindings used to bypass every source cache's eviction budget.
        // Submitted commands retain their own references until completion.
        let retained = self.retained_bytes();
        self.retained = Some(retained);
        if retained + self.compat.bytes() > self.budget {
            self.clear_bindings();
        }
        // Compatibility uploads share the bindings' part: past it, only the
        // ones this frame drew stay.
        if self.compat.bytes() > self.budget {
            self.compat.keep_frame(self.frame);
        }
    }

    /// Unique texture and buffer backings referenced by these bindings.
    /// Some are also owned by other caches; this is not additive accounting.
    /// Measured again only after a binding was added or dropped.
    pub fn retained_bytes(&self) -> u64 {
        self.retained.unwrap_or_else(|| self.measure_retained())
    }

    /// [`Self::retained_bytes`], measured now.
    fn measure_retained(&self) -> u64 {
        let textures: HashSet<_> = self
            .textures
            .keys()
            .chain(self.resamples.keys().flat_map(|(a, b)| [a, b]))
            .chain(
                self.ops
                    .keys()
                    .flat_map(|key| [&key.a, &key.b, &key.coverage]),
            )
            .map(wgpu::TextureView::texture)
            .collect();
        let buffers: HashSet<_> = self
            .quads
            .keys()
            .map(|(buffer, _)| buffer)
            .chain(self.ops.keys().map(|key| &key.buffer))
            .collect();
        textures
            .into_iter()
            .map(|texture| {
                let size = texture.size();
                let (bw, bh) = texture.format().block_dimensions();
                (0..texture.mip_level_count())
                    .map(|level| {
                        let depth = if texture.dimension() == wgpu::TextureDimension::D3 {
                            (size.depth_or_array_layers >> level).max(1)
                        } else {
                            size.depth_or_array_layers
                        };
                        u64::from((size.width >> level).max(1).div_ceil(bw))
                            * u64::from((size.height >> level).max(1).div_ceil(bh))
                            * u64::from(depth)
                            * u64::from(texture.format().block_copy_size(None).unwrap_or(16))
                    })
                    .sum::<u64>()
            })
            .sum::<u64>()
            + buffers.into_iter().map(wgpu::Buffer::size).sum::<u64>()
    }

    /// The texture group (`binding 0`: `view`, `binding 1`: `sampler`) of
    /// `layout`. The renderer binds one layout and one sampler here.
    pub fn texture(
        &mut self,
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        sampler: &wgpu::Sampler,
        view: &wgpu::TextureView,
    ) -> wgpu::BindGroup {
        let frame = self.frame;
        // Hits are the common case (a texture is bound every frame). One
        // lookup there; the insert below hashes a second time only on a miss.
        if let Some(entry) = self.textures.get_mut(view) {
            pm_perf::cache(
                pm_perf::Counter::BindCacheHits,
                pm_perf::Counter::BindCacheMisses,
                true,
            );
            entry.1 = frame;
            return entry.0.clone();
        }
        pm_perf::cache(
            pm_perf::Counter::BindCacheHits,
            pm_perf::Counter::BindCacheMisses,
            false,
        );
        self.retained = None;
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("pm texture"),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
            ],
        });
        self.textures.insert(view.clone(), (group.clone(), frame));
        group
    }

    /// The quads' group (`binding 0`: `size` bytes of `buffer` at a dynamic
    /// offset) of `layout`.
    pub fn quads(
        &mut self,
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        buffer: &wgpu::Buffer,
        size: u64,
    ) -> wgpu::BindGroup {
        let key = (buffer.clone(), size);
        let frame = self.frame;
        if let Some(entry) = self.quads.get_mut(&key) {
            pm_perf::cache(
                pm_perf::Counter::BindCacheHits,
                pm_perf::Counter::BindCacheMisses,
                true,
            );
            entry.1 = frame;
            return entry.0.clone();
        }
        pm_perf::cache(
            pm_perf::Counter::BindCacheHits,
            pm_perf::Counter::BindCacheMisses,
            false,
        );
        self.retained = None;
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("pm quads"),
            layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer,
                    offset: 0,
                    size: wgpu::BufferSize::new(size),
                }),
            }],
        });
        self.quads.insert(key, (group.clone(), frame));
        group
    }
    pub fn resample(
        &mut self,
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        sampler: &wgpu::Sampler,
        view: &wgpu::TextureView,
        tail: &wgpu::TextureView,
    ) -> wgpu::BindGroup {
        // A recycled mip tail has a new source. Retire groups that still
        // hold the former source view; the pyramid pool only reassigns a
        // tail after the previous encoder has been submitted. The index makes
        // that a lookup of this tail backing's few keys, not a scan of every
        // level-2 source bound in the frame.
        if tail != view {
            let stale: Vec<ResampleKey> = self
                .resample_tails
                .get(tail.texture())
                .map(|keys| keys.iter().filter(|key| &key.0 != view).cloned().collect())
                .unwrap_or_default();
            let mut removed = false;
            for key in stale {
                if self.resamples.remove(&key).is_some() {
                    self.unindex_resample(&key);
                    removed = true;
                }
            }
            if removed {
                self.retained = None;
            }
        }
        let key = (view.clone(), tail.clone());
        let frame = self.frame;
        if let Some(entry) = self.resamples.get_mut(&key) {
            pm_perf::cache(
                pm_perf::Counter::BindCacheHits,
                pm_perf::Counter::BindCacheMisses,
                true,
            );
            entry.1 = frame;
            return entry.0.clone();
        }
        pm_perf::cache(
            pm_perf::Counter::BindCacheHits,
            pm_perf::Counter::BindCacheMisses,
            false,
        );
        self.retained = None;
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("pm sampled source"),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(tail),
                },
            ],
        });
        self.index_resample(&key);
        self.resamples.insert(key, (group.clone(), frame));
        group
    }

    /// A compositing pass' group: its uniform range, source textures,
    /// coverage canvas, and coverage sampler. The pass' output is not part
    /// of the group, so one entry serves every target the same inputs are
    /// composited into. As with the other groups here, entries a frame did
    /// not use are dropped when it ends.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn op(
        &mut self,
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        sampler: &wgpu::Sampler,
        buffer: &wgpu::Buffer,
        offset: u64,
        size: u64,
        a: &wgpu::TextureView,
        b: &wgpu::TextureView,
        coverage: &wgpu::TextureView,
    ) -> wgpu::BindGroup {
        let key = OpKey {
            buffer: buffer.clone(),
            offset,
            size,
            a: a.clone(),
            b: b.clone(),
            coverage: coverage.clone(),
        };
        let frame = self.frame;
        if let Some(entry) = self.ops.get_mut(&key) {
            pm_perf::cache(
                pm_perf::Counter::BindCacheHits,
                pm_perf::Counter::BindCacheMisses,
                true,
            );
            entry.1 = frame;
            return entry.0.clone();
        }
        pm_perf::cache(
            pm_perf::Counter::BindCacheHits,
            pm_perf::Counter::BindCacheMisses,
            false,
        );
        self.retained = None;
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("pm composite op"),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer,
                        offset,
                        size: wgpu::BufferSize::new(size),
                    }),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(a),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(b),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(coverage),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
            ],
        });
        self.ops.insert(key, (group.clone(), frame));
        group
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texture_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
        wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        }
    }

    fn resample_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[
                texture_entry(0),
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                texture_entry(2),
            ],
        })
    }

    fn op_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                texture_entry(1),
                texture_entry(2),
                texture_entry(3),
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        })
    }

    fn target(device: &wgpu::Device, label: &str) -> pm_gpu::Target {
        pm_gpu::Target::new(
            device,
            label,
            16,
            16,
            wgpu::TextureFormat::Rgba16Float,
            wgpu::TextureUsages::TEXTURE_BINDING,
        )
    }

    fn assert_tail_index(cache: &BindCache) {
        let mut indexed = 0;
        for (texture, keys) in &cache.resample_tails {
            for key in keys {
                assert_eq!(key.1.texture(), texture, "indexed under its tail texture");
                assert!(
                    cache.resamples.contains_key(key),
                    "index key is in the cache"
                );
                indexed += 1;
            }
        }
        assert_eq!(indexed, cache.resamples.len(), "every key is indexed once");
    }

    /// Reusing a mip tail for another source retires the former source's
    /// group exactly as the whole-map scan did, while groups of unrelated
    /// tails and repeated bindings of the current source stay cached.
    #[test]
    fn resample_tail_invalidation_is_scoped_to_the_recycled_tail() {
        let gpu = pm_gpu::Gpu::new("resample tail invalidation").unwrap();
        let device = &gpu.device;
        let layout = resample_layout(device);
        let sampler = device.create_sampler(&Default::default());
        let first_source = target(device, "first source");
        let second_source = target(device, "second source");
        let unrelated_source = target(device, "unrelated source");
        let tail = target(device, "recycled tail");
        let unrelated_tail = target(device, "unrelated tail");
        let mut cache = BindCache::default();
        cache.begin_frame();

        let first = cache.resample(device, &layout, &sampler, &first_source.view, &tail.view);
        let unrelated = cache.resample(
            device,
            &layout,
            &sampler,
            &unrelated_source.view,
            &unrelated_tail.view,
        );
        assert_eq!(
            cache.resample(device, &layout, &sampler, &first_source.view, &tail.view),
            first,
            "a repeated binding of the current source is a hit"
        );
        assert_tail_index(&cache);

        let replacement =
            cache.resample(device, &layout, &sampler, &second_source.view, &tail.view);
        assert_ne!(replacement, first, "the recycled tail gets a new group");
        assert!(
            !cache
                .resamples
                .contains_key(&(first_source.view.clone(), tail.view.clone())),
            "the former source's group is retired"
        );
        assert_eq!(
            cache.resample(
                device,
                &layout,
                &sampler,
                &unrelated_source.view,
                &unrelated_tail.view,
            ),
            unrelated,
            "an unrelated tail's group is untouched"
        );
        assert_eq!(
            cache.resample(device, &layout, &sampler, &second_source.view, &tail.view,),
            replacement,
            "the replacement itself stays cached"
        );
        assert_tail_index(&cache);

        let reacquired = cache.resample(device, &layout, &sampler, &first_source.view, &tail.view);
        assert_ne!(
            reacquired, first,
            "the retired group is not resurrected when its source returns"
        );
        assert_tail_index(&cache);
    }

    /// Op groups join the same accounting and frame lifetime as the other
    /// bindings: their unique texture and buffer backings are measured once,
    /// and an unused group is dropped at the next frame boundary.
    #[test]
    fn op_bindings_are_accounted_and_age_out() {
        let gpu = pm_gpu::Gpu::new("op binding accounting").unwrap();
        let device = &gpu.device;
        let layout = op_layout(device);
        let sampler = device.create_sampler(&Default::default());
        let a = target(device, "op a");
        let b = target(device, "op b");
        let coverage = target(device, "op coverage");
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 512,
            usage: wgpu::BufferUsages::UNIFORM,
            mapped_at_creation: false,
        });
        let mut cache = BindCache::default();
        cache.begin_frame();
        let group = cache.op(
            device,
            &layout,
            &sampler,
            &buffer,
            0,
            256,
            &a.view,
            &b.view,
            &coverage.view,
        );
        assert_eq!(
            cache.op(
                device,
                &layout,
                &sampler,
                &buffer,
                0,
                256,
                &a.view,
                &b.view,
                &coverage.view,
            ),
            group,
            "the same resources return the cached group"
        );
        assert_eq!(
            cache.retained_bytes(),
            cache.measure_retained(),
            "the op group's buffer and texture backings are measured"
        );
        assert!(cache.retained_bytes() >= buffer.size());
        cache.end_frame();
        assert!(!cache.ops.is_empty(), "a group used this frame stays");
        cache.begin_frame();
        cache.end_frame();
        assert!(
            cache.ops.is_empty(),
            "a group the next frame did not use goes"
        );
        assert_eq!(cache.retained_bytes(), 0);
    }

    #[test]
    fn bindings_cannot_pin_evicted_textures_past_their_byte_grant() {
        let gpu = pm_gpu::Gpu::new("binding-memory-budget").unwrap();
        let device = &gpu.device;
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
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
        let sampler = device.create_sampler(&Default::default());
        let target = pm_gpu::Target::new(
            device,
            "evictable texture",
            512,
            512,
            wgpu::TextureFormat::Rgba16Float,
            wgpu::TextureUsages::TEXTURE_BINDING,
        );
        let another_view = target.texture.create_view(&Default::default());
        let mut cache = BindCache::default();
        cache.set_budget(4 << 20);
        cache.begin_frame();
        cache.texture(device, &layout, &sampler, &target.view);
        cache.texture(device, &layout, &sampler, &another_view);
        cache.end_frame();
        assert_eq!(
            cache.retained_bytes(),
            2 << 20,
            "two views share one backing"
        );
        cache.set_budget(1 << 20);
        assert_eq!(
            cache.retained_bytes(),
            0,
            "the evicted texture must be releasable"
        );
        assert!(cache.textures.is_empty());
    }

    #[test]
    fn cached_retained_bytes_equal_a_fresh_measure() {
        let gpu = pm_gpu::Gpu::new("binding-retained-cache").unwrap();
        let device = &gpu.device;
        let texture_entry = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let sampler_entry = wgpu::BindGroupLayoutEntry {
            binding: 1,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        };
        let texture_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[texture_entry(0), sampler_entry],
        });
        let resample_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[texture_entry(0), sampler_entry, texture_entry(2)],
        });
        let quads_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: true,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let sampler = device.create_sampler(&Default::default());
        let targets: Vec<_> = [(64, 64), (128, 32), (256, 256), (17, 9)]
            .into_iter()
            .map(|(w, h)| {
                pm_gpu::Target::new(
                    device,
                    "retained bytes",
                    w,
                    h,
                    wgpu::TextureFormat::Rgba16Float,
                    wgpu::TextureUsages::TEXTURE_BINDING,
                )
            })
            .collect();
        let buffers: Vec<_> = [256u64, 4096]
            .into_iter()
            .map(|size| {
                device.create_buffer(&wgpu::BufferDescriptor {
                    label: None,
                    size,
                    usage: wgpu::BufferUsages::UNIFORM,
                    mapped_at_creation: false,
                })
            })
            .collect();
        let mut cache = BindCache::default();
        let check = |cache: &BindCache, step: &str| {
            assert_eq!(
                cache.retained_bytes(),
                cache.measure_retained(),
                "after {step}"
            );
        };
        check(&cache, "nothing");
        // A deterministic mix of inserts, repeats and drops across frames.
        let mut seed = 0x9e37_79b9_u32;
        let mut next = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as usize % n
        };
        for frame in 0..5 {
            cache.begin_frame();
            for step in 0..6 {
                match next(3) {
                    0 => {
                        cache.texture(device, &texture_layout, &sampler, &targets[next(4)].view);
                    }
                    1 => {
                        let buffer = &buffers[next(2)];
                        cache.quads(device, &quads_layout, buffer, 256);
                    }
                    _ => {
                        let (a, b) = (next(4), next(4));
                        cache.resample(
                            device,
                            &resample_layout,
                            &sampler,
                            &targets[a].view,
                            &targets[b].view,
                        );
                    }
                }
                check(&cache, &format!("frame {frame} step {step}"));
            }
            cache.end_frame();
            check(&cache, &format!("the end of frame {frame}"));
        }
        // A frame that uses nothing drops every group.
        cache.begin_frame();
        cache.end_frame();
        check(&cache, "an empty frame");
        assert_eq!(cache.retained_bytes(), 0);
        cache.begin_frame();
        cache.texture(device, &texture_layout, &sampler, &targets[2].view);
        cache.quads(device, &quads_layout, &buffers[1], 256);
        cache.end_frame();
        check(&cache, "a refill");
        assert!(cache.retained_bytes() > 0);
        // A budget below what is held drops it all; one above keeps it.
        cache.set_budget(u64::MAX);
        check(&cache, "a larger budget");
        assert!(cache.retained_bytes() > 0);
        cache.set_budget(1);
        check(&cache, "a smaller budget");
        assert_eq!(cache.retained_bytes(), 0);
        cache.set_budget(32 << 20);
        cache.begin_frame();
        cache.texture(device, &texture_layout, &sampler, &targets[0].view);
        check(&cache, "an insert in a frame");
        cache.clear();
        check(&cache, "a clear");
        assert_eq!(cache.retained_bytes(), 0);
    }
}
