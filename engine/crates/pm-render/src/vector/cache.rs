//! Resolving vector sources to textures, cached by content key, with every
//! byte accounted (section 19 "Memory and GPU": the render cache category of
//! the lease).
//!
//! - Coverage scenes use exact area coverage in `r32float` atlas pages,
//!   then composite their paint in float at working precision.
//! - SVG images draw at output resolution through the float GPU painter,
//!   or resvg for documents it cannot draw. Playback frames reproject a
//!   persistent source raster instead. No editor window is involved.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use pm_protocol::color::Precision;
use pm_vector::kurbo::{self, Affine, BezPath, Cap, Join, PathEl};
use pm_vector::render::scene::{
    AtlasLayout, CoverageItem, CoverageScene, FillRule, ItemStyle, OutlineScratch, PixelRect,
};

use crate::coverage::{AreaCoverage, Batch, InputScratch, TransformedItem};

use super::VectorSource;

struct Entry {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    bytes: u64,
    /// The resolve tick of the last use (least recently used order).
    used: u64,
    /// The frame of the last use; entries of the current frame are its
    /// working set and are never evicted while it records.
    frame: u64,
    /// Made by [`VectorCache::prepare_scenes_in`] and not yet asked for: the
    /// first resolve takes it without counting a hit (the miss was counted
    /// when the batch made it).
    prepared: bool,
}

/// Today's raster cache bounds (legacy/gl/raster.ts: `MAX` entries and the
/// `raster` budget's 192 MiB default).
pub const DEFAULT_MAX_ENTRIES: usize = 4096;
pub const DEFAULT_MAX_BYTES: u64 = 192 * 1024 * 1024;

/// The float paint pass.
struct Paint {
    pipeline_u8: wgpu::RenderPipeline,
    pipeline_f16: wgpu::RenderPipeline,
    pipeline_f32: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
}

#[derive(Default)]
struct ScenePage {
    values: Option<wgpu::Buffer>,
    value_capacity: u64,
    texture: Option<wgpu::Texture>,
    view: Option<wgpu::TextureView>,
    width: u32,
    height: u32,
}

impl ScenePage {
    /// What [`Self::ensure`] would allocate for a `width` × `height` page
    /// of `bytes` coverage values.
    fn growth(&self, device: &wgpu::Device, width: u32, height: u32, bytes: u64) -> u64 {
        let limits = device.limits();
        let value_limit = limits
            .max_buffer_size
            .min(limits.max_storage_buffer_binding_size);
        let mut grown = 0;
        let mut value_capacity = self.value_capacity;
        if bytes > value_capacity {
            value_capacity =
                crate::coverage::bounded_capacity(bytes, 16, value_limit).unwrap_or(bytes);
            grown += value_capacity;
        }
        if width > self.width || height > self.height {
            let wide = (self.width.max(width), self.height.max(height));
            let wide_bytes = u64::from(wide.0) * u64::from(wide.1) * 4;
            let room = MAX_SCENE_SCRATCH_BYTES.saturating_sub(value_capacity);
            grown += if wide_bytes <= room {
                wide_bytes
            } else {
                u64::from(width) * u64::from(height) * 4
            };
        }
        grown
    }

    /// Grows the page for `width` × `height` and `bytes` coverage values;
    /// returns the bytes of what it replaced (still held by commands that
    /// recorded it).
    fn ensure(
        &mut self,
        device: &wgpu::Device,
        kept: &mut Kept,
        width: u32,
        height: u32,
        bytes: u64,
    ) -> Result<u64, String> {
        let limits = device.limits();
        let value_limit = limits
            .max_buffer_size
            .min(limits.max_storage_buffer_binding_size);
        if bytes > value_limit {
            return Err(format!(
                "coverage values need {bytes} bytes, binding limit {value_limit}"
            ));
        }
        if width > limits.max_texture_dimension_2d || height > limits.max_texture_dimension_2d {
            return Err(format!(
                "coverage page {width}x{height} exceeds texture limit {}",
                limits.max_texture_dimension_2d
            ));
        }
        let mut released = 0;
        if bytes > self.value_capacity {
            released += self.values.as_ref().map_or(0, |_| self.value_capacity);
            self.value_capacity = crate::coverage::bounded_capacity(bytes, 16, value_limit)?;
            self.values = Some(kept.values(device, self.value_capacity));
        }
        if width > self.width || height > self.height {
            released += u64::from(self.width) * u64::from(self.height) * 4;
            let grown = (self.width.max(width), self.height.max(height));
            let grown_bytes = u64::from(grown.0) * u64::from(grown.1) * 4;
            let room = MAX_SCENE_SCRATCH_BYTES.saturating_sub(self.value_capacity);
            // Reuse the larger rectangle while it fits the scratch cap.
            // Crossing two narrow dimensions must not allocate a huge square.
            (self.width, self.height) = if grown_bytes <= room {
                grown
            } else {
                (width, height)
            };
            let desc = crate::coverage::page_descriptor(self.width, self.height);
            let texture = kept.blocks.texture(device, &desc);
            self.view = Some(texture.create_view(&wgpu::TextureViewDescriptor::default()));
            self.texture = Some(texture);
        }
        Ok(released)
    }

    fn bytes(&self) -> u64 {
        self.value_capacity + u64::from(self.width) * u64::from(self.height) * 4
    }
}

/// GPU memory for the scenes of later frames.
#[derive(Default)]
struct Kept {
    /// Pages and rasters lie in these.
    blocks: pm_gpu::Blocks,
    /// Coverage value buffers no page uses, with their bytes, oldest first.
    /// Each batch clears the values it uses.
    values: Vec<(wgpu::Buffer, u64)>,
}

impl Kept {
    fn values(&mut self, device: &wgpu::Device, bytes: u64) -> wgpu::Buffer {
        match self.values.iter().position(|(_, kept)| *kept == bytes) {
            Some(index) => self.values.remove(index).0,
            None => crate::coverage::buffer(device, bytes),
        }
    }

    fn keep(&mut self, pages: &mut [ScenePage]) {
        for page in pages {
            if let Some(buffer) = page.values.take() {
                self.values.push((buffer, page.value_capacity));
            }
        }
        self.fit(u64::MAX);
    }

    fn bytes(&self) -> u64 {
        self.values.iter().map(|(_, bytes)| bytes).sum()
    }

    /// Down to `limit`, and a sixth of the budget for blocks: none unless
    /// playing.
    fn fit(&mut self, limit: u64) {
        let room = limit.min(self.blocks.budget() / 6);
        let mut bytes = self.bytes();
        self.values.retain(|(_, kept)| {
            let fits = bytes <= room;
            if !fits {
                bytes -= kept;
            }
            fits
        });
    }
}

/// Scratch is kept across vector misses but never grows without a bound.
const MAX_SCENE_SCRATCH_BYTES: u64 = 48 * 1024 * 1024;

/// Upload storage of the scenes recorded in one command encoder. Queue
/// writes land before any command of the submit that follows them, so each
/// page's coverage inputs and each scene's paint data recorded in the same
/// encoder need their own buffers; the next encoder reuses them in order.
#[derive(Default)]
struct UploadSlots {
    inputs: Vec<InputScratch>,
    inputs_used: usize,
    paints: Vec<(wgpu::Buffer, u64)>,
    paints_used: usize,
}

impl UploadSlots {
    fn bytes(&self) -> u64 {
        self.inputs
            .iter()
            .map(InputScratch::capacity_bytes)
            .sum::<u64>()
            + self
                .paints
                .iter()
                .map(|(_, capacity)| capacity)
                .sum::<u64>()
    }

    /// The next encoder starts: slots are reused from the first, and those
    /// past `keep` bytes are released.
    fn reset(&mut self, keep: u64) {
        self.inputs_used = 0;
        self.paints_used = 0;
        let mut kept = 0;
        self.inputs.retain(|slot| {
            kept += slot.capacity_bytes();
            kept <= keep
        });
        self.paints.retain(|(_, capacity)| {
            kept += capacity;
            kept <= keep
        });
    }

    /// What the input slot `ahead` after the next would allocate for `batch`.
    fn input_growth(&self, device: &wgpu::Device, ahead: usize, batch: &Batch) -> u64 {
        match self.inputs.get(self.inputs_used + ahead) {
            Some(slot) => slot.growth(device, batch),
            None => InputScratch::default().growth(device, batch),
        }
    }

    /// What the next paint slot would allocate for `bytes`.
    fn paint_growth(&self, bytes: u64) -> u64 {
        match self.paints.get(self.paints_used) {
            Some((_, capacity)) if *capacity >= bytes => 0,
            _ => bytes.max(256),
        }
    }

    fn next_inputs(&mut self) -> usize {
        if self.inputs_used == self.inputs.len() {
            self.inputs.push(InputScratch::default());
        }
        self.inputs_used += 1;
        self.inputs_used - 1
    }

    /// A paint buffer of at least `bytes` for this encoder.
    fn next_paint(&mut self, device: &wgpu::Device, bytes: u64) -> Result<usize, String> {
        let limits = device.limits();
        let limit = limits
            .max_buffer_size
            .min(u64::from(limits.max_storage_buffer_binding_size));
        if bytes > limit {
            return Err(format!(
                "paint data needs {bytes} bytes, buffer limit {limit}"
            ));
        }
        let at = self.paints_used;
        if self
            .paints
            .get(at)
            .is_none_or(|(_, capacity)| *capacity < bytes)
        {
            let capacity = crate::coverage::bounded_capacity(bytes, 256, limit)?;
            let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("pm vector pooled paint data"),
                size: capacity,
                usage: wgpu::BufferUsages::UNIFORM
                    | wgpu::BufferUsages::VERTEX
                    | wgpu::BufferUsages::STORAGE
                    | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            if at == self.paints.len() {
                self.paints.push((buffer, capacity));
            } else {
                self.paints[at] = (buffer, capacity);
            }
        }
        self.paints_used += 1;
        Ok(at)
    }
}

/// Upload slots kept from one frame to the next.
const SLOT_KEEP_BYTES: u64 = 8 * 1024 * 1024;
/// GPU scratch one frame's encoder may hold (pages, coverage values, upload
/// slots, and what growing them replaced); a scene that would take it past
/// this records and submits on its own, as single misses do.
const FRAME_HELD_BYTES: u64 = 64 * 1024 * 1024;

struct OutlineEntry {
    path: Arc<BezPath>,
    used: u64,
    bytes: u64,
}

struct SceneOutline {
    path: Arc<BezPath>,
    transform: Affine,
}

/// Exactly keyed, bounded outlines with translation removed before polygon
/// resolution. Paint is deliberately absent from the key.
#[derive(Default)]
struct SceneOutlines {
    entries: HashMap<Vec<u64>, OutlineEntry>,
    /// Outlines [`SceneOutlines::prepare`] made for the misses it was given,
    /// until [`SceneOutlines::outline`] takes them into the cache.
    prepared: HashMap<Vec<u64>, BezPath>,
    tick: u64,
    bytes: u64,
}

impl SceneOutlines {
    const MAX_BYTES: u64 = 32 * 1024 * 1024;
    const MAX_ENTRIES: usize = 2048;

    fn bytes(&self) -> u64 {
        self.bytes
    }

    fn clear(&mut self) {
        *self = Self::default();
    }

    fn outline(&mut self, item: &CoverageItem, scratch: &mut OutlineScratch) -> SceneOutline {
        self.tick += 1;
        let [a, b, c, d, tx, ty] = item.transform.as_coeffs();
        let Some(scale) = upper_outline_scale([a, b, c, d]) else {
            pm_media::decode::diag::bump(&pm_media::decode::diag::OUTLINE_UNCACHEABLE, 1);
            return SceneOutline {
                path: Arc::new(item.device_outline_with(scratch)),
                transform: Affine::IDENTITY,
            };
        };
        let key = outline_key(item, scale);
        let placement = Affine::new([a / scale, b / scale, c / scale, d / scale, tx, ty]);
        if let Some(entry) = self.entries.get_mut(&key) {
            pm_media::decode::diag::bump(&pm_media::decode::diag::OUTLINE_HITS, 1);
            entry.used = self.tick;
            return SceneOutline {
                path: Arc::clone(&entry.path),
                transform: placement,
            };
        }
        pm_media::decode::diag::bump(&pm_media::decode::diag::OUTLINE_MISSES, 1);
        let canonical = Arc::new(match self.prepared.remove(&key) {
            Some(outline) => {
                pm_media::decode::diag::bump(&pm_media::decode::diag::OUTLINE_PREPARED, 1);
                outline
            }
            None => item.device_outline_at_scale(scale, scratch),
        });
        let bytes = (key.capacity() * size_of::<u64>()
            + canonical.elements().len().max(4).next_power_of_two() * size_of::<PathEl>()
            + size_of::<Arc<BezPath>>()) as u64;
        if bytes <= Self::MAX_BYTES {
            while self.bytes + bytes > Self::MAX_BYTES || self.entries.len() >= Self::MAX_ENTRIES {
                let Some(oldest) = self.entries.values().map(|entry| entry.used).min() else {
                    break;
                };
                let mut removed_bytes = None;
                self.entries.retain(|_, entry| {
                    if removed_bytes.is_none() && entry.used == oldest {
                        removed_bytes = Some(entry.bytes);
                        false
                    } else {
                        true
                    }
                });
                self.bytes -= removed_bytes.expect("oldest outline entry exists");
            }
            self.bytes += bytes;
            self.entries.insert(
                key,
                OutlineEntry {
                    path: Arc::clone(&canonical),
                    used: self.tick,
                    bytes,
                },
            );
        }
        SceneOutline {
            path: canonical,
            transform: placement,
        }
    }
}

impl SceneOutlines {
    /// Makes the outlines `items` miss on several threads at once (a scene
    /// new to the cache), each exactly as [`SceneOutlines::outline`] makes it
    /// alone; `outline` takes them into the cache when it asks for each, so
    /// the cache holds and evicts what it does without this. A few misses
    /// are left to `outline`; what an earlier call made and `outline` never
    /// asked for is dropped.
    fn prepare<'a>(&mut self, items: impl IntoIterator<Item = &'a CoverageItem>) {
        self.prepared.clear();
        let mut missing: Vec<(Vec<u64>, &CoverageItem, f64)> = Vec::new();
        for item in items {
            let [a, b, c, d, _, _] = item.transform.as_coeffs();
            let Some(scale) = upper_outline_scale([a, b, c, d]) else {
                continue;
            };
            let key = outline_key(item, scale);
            if !self.entries.contains_key(&key) && !missing.iter().any(|(k, _, _)| *k == key) {
                missing.push((key, item, scale));
            }
        }
        if missing.len() < PREPARE_IN_PARALLEL {
            return;
        }
        let made = crate::parallel::map(missing.len(), |i| {
            let (_, item, scale) = missing[i];
            item.device_outline_at_scale(scale, &mut OutlineScratch::default())
        });
        for ((key, _, _), outline) in missing.into_iter().zip(made) {
            self.prepared.insert(key, outline);
        }
    }
}

/// Outline misses [`SceneOutlines::prepare`] makes on several threads.
const PREPARE_IN_PARALLEL: usize = 4;

/// A power-of-two upper bound for the largest singular value of the 2x2
/// linear transform. Padding covers rounded sums and square roots at a
/// power-of-two boundary; unsupported extremes use the exact path.
fn upper_outline_scale([a, b, c, d]: [f64; 4]) -> Option<f64> {
    let (u, v, cross) = (a * a + b * b, c * c + d * d, a * c + b * d);
    let stretch = libm::sqrt((u + v + libm::hypot(u - v, 2.0 * cross)) * 0.5);
    if !stretch.is_finite() || !(1.0 / 4096.0..=4096.0).contains(&stretch) {
        return None;
    }
    let upper = stretch * (1.0 + 16.0 * f64::EPSILON);
    let bits = upper.to_bits();
    let exponent = ((bits >> 52) & 0x7ff) as i32 - 1023;
    let needs_next = (bits & ((1u64 << 52) - 1)) != 0;
    let power = exponent + i32::from(needs_next);
    Some(f64::from_bits(((power + 1023) as u64) << 52))
}

fn outline_key(item: &CoverageItem, scale: f64) -> Vec<u64> {
    let mut key = Vec::with_capacity(item.path.elements().len() * 7 + 16);
    key.push(item.path.elements().len() as u64);
    let point = |key: &mut Vec<u64>, p: pm_vector::kurbo::Point| {
        key.push(p.x.to_bits());
        key.push(p.y.to_bits());
    };
    for el in item.path.elements() {
        match *el {
            PathEl::MoveTo(p) => {
                key.push(0);
                point(&mut key, p);
            }
            PathEl::LineTo(p) => {
                key.push(1);
                point(&mut key, p);
            }
            PathEl::QuadTo(p, q) => {
                key.push(2);
                point(&mut key, p);
                point(&mut key, q);
            }
            PathEl::CurveTo(p, q, r) => {
                key.push(3);
                point(&mut key, p);
                point(&mut key, q);
                point(&mut key, r);
            }
            PathEl::ClosePath => key.push(4),
        }
    }
    key.push(scale.to_bits());
    match item.style.coverage() {
        ItemStyle::Fill(FillRule::NonZero) => key.push(5),
        ItemStyle::Fill(FillRule::EvenOdd) => key.push(6),
        ItemStyle::Stroke(stroke) => {
            key.push(7);
            key.push(stroke.width.to_bits());
            key.push(match stroke.join {
                Join::Bevel => 0,
                Join::Miter => 1,
                Join::Round => 2,
            });
            key.push(stroke.miter_limit.to_bits());
            for cap in [stroke.start_cap, stroke.end_cap] {
                key.push(match cap {
                    Cap::Butt => 0,
                    Cap::Square => 1,
                    Cap::Round => 2,
                });
            }
            key.push(stroke.dash_pattern.len() as u64);
            key.extend(stroke.dash_pattern.iter().map(|v| v.to_bits()));
            key.push(stroke.dash_offset.to_bits());
        }
        ItemStyle::Gradient { .. } => unreachable!(),
    }
    key
}

const PAINT_FLOATS: usize = 22;
const STOP_FLOATS: usize = 5;

fn paint_size(items: impl Iterator<Item = usize>) -> u64 {
    (4 * (4 + items
        .map(|stops| PAINT_FLOATS + STOP_FLOATS * stops)
        .sum::<usize>())) as u64
}

fn stop_count(item: &CoverageItem) -> usize {
    item.gradient().map_or(0, |g| g.stops.len())
}

fn push_paint(
    data: &mut Vec<f32>,
    stops: &mut Vec<f32>,
    offset: usize,
    item: &CoverageItem,
    to_device: kurbo::Vec2,
) {
    data.extend_from_slice(&item.premultiplied());
    if let Some(gradient) = item.gradient()
        && item.transform.determinant().abs() > 1e-12
    {
        let inverse =
            gradient.to_gradient * item.transform.inverse() * Affine::translate(to_device);
        let [a, b, c, d, e, f] = inverse.as_coeffs().map(|n| n as f32);
        let (kind, x, y) = gradient
            .focal
            .map_or((1.0, 0.0, 0.0), |p| (2.0, p.x as f32, p.y as f32));
        data.extend_from_slice(&[
            a,
            c,
            e,
            kind,
            b,
            d,
            f,
            gradient.stops.len() as f32,
            x,
            y,
            (offset + stops.len()) as f32,
            0.0,
        ]);
        for (position, rgba) in &gradient.stops {
            stops.push(*position);
            stops.extend_from_slice(rgba);
        }
    } else {
        data.extend_from_slice(&[0.0; PAINT_FLOATS - 10]);
    }
}

const PAINT_WGSL: &str = r#"
struct Globals { size: vec4<f32> };
@group(0) @binding(0) var coverage: texture_2d<f32>;
@group(0) @binding(1) var<uniform> globals: Globals;
@group(0) @binding(2) var<storage, read> ramp_data: array<f32>;

struct In {
    @builtin(vertex_index) vertex: u32,
    @location(0) rect: vec4<f32>,
    @location(1) cell: vec2<f32>,
    @location(2) color: vec4<f32>,
    @location(3) gx: vec4<f32>,
    @location(4) gy: vec4<f32>,
    @location(5) focus: vec4<f32>,
};
struct Out {
    @builtin(position) position: vec4<f32>,
    @location(0) cell: vec2<f32>,
    @location(1) @interpolate(flat) color: vec4<f32>,
    @location(2) @interpolate(flat) gx: vec4<f32>,
    @location(3) @interpolate(flat) gy: vec4<f32>,
    @location(4) @interpolate(flat) focus: vec4<f32>,
};

@vertex fn vs(v: In) -> Out {
    let corner = vec2<f32>(f32(v.vertex & 1u), f32(v.vertex >> 1u));
    let p = v.rect.xy + corner * v.rect.zw;
    var o: Out;
    o.position = vec4<f32>(p.x / globals.size.x * 2.0 - 1.0, 1.0 - p.y / globals.size.y * 2.0, 0.0, 1.0);
    o.cell = v.cell + corner * v.rect.zw;
    o.color = v.color;
    o.gx = v.gx;
    o.gy = v.gy;
    o.focus = v.focus;
    return o;
}

fn stop_color(at: u32) -> vec4<f32> {
    return vec4<f32>(ramp_data[at + 1u], ramp_data[at + 2u], ramp_data[at + 3u], ramp_data[at + 4u]);
}

fn ramp(i: Out) -> vec4<f32> {
    let p = vec3<f32>(i.position.xy, 1.0);
    let q = vec2<f32>(dot(i.gx.xyz, p), dot(i.gy.xyz, p));
    var t = q.x;
    if (i.gx.w == 2.0) {
        let direction = q - i.focus.xy;
        let a = dot(direction, direction);
        let b = dot(direction, i.focus.xy);
        let c = 1.0 - dot(i.focus.xy, i.focus.xy);
        // If k scales direction to the circle, t = 1 / k.
        t = a / max(sqrt(max(b * b + a * c, 0.0)) - b, 1e-20);
    }
    let first = u32(i.focus.z);
    let last = first + (u32(i.gy.w) - 1u) * 5u;
    var lo = first;
    var hi = last;
    if (t < ramp_data[first]) {
        hi = first;
    } else if (t >= ramp_data[last]) {
        lo = last;
    } else {
        while (hi - lo > 5u) {
            let mid = lo + ((hi - lo) / 10u) * 5u;
            if (t < ramp_data[mid]) { hi = mid; } else { lo = mid; }
        }
    }
    let interval = ramp_data[hi] - ramp_data[lo];
    let weight = select(0.0, clamp((t - ramp_data[lo]) / interval, 0.0, 1.0), interval > 0.0);
    let color = mix(stop_color(lo), stop_color(hi), weight);
    return vec4<f32>(color.rgb * color.a, color.a);
}

fn paint(i: Out) -> vec4<f32> {
    let cov = textureLoad(coverage, vec2<i32>(floor(i.cell)), 0).r;
    if (i.gx.w == 0.0) { return i.color * cov; }
    return ramp(i) * cov;
}
@fragment fn fs(i: Out) -> @location(0) vec4<f32> { return paint(i); }
// RGBA16F targets store the nearest half of the painted value
// (`crate::nearest_half`); overlapping items round their blend in hardware.
@fragment fn fs_half(i: Out) -> @location(0) vec4<f32> { return pm_scene_half_color(paint(i)); }
"#;

impl Paint {
    fn new(device: &wgpu::Device) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("pm vector paint"),
            source: wgpu::ShaderSource::Wgsl(
                format!("{}\n{PAINT_WGSL}", crate::nearest_half::NEAREST_HALF_WGSL).into(),
            ),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("pm vector paint"),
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
                    visibility: wgpu::ShaderStages::VERTEX,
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
            ],
        });
        let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("pm vector paint"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let make = |format: wgpu::TextureFormat| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("pm vector paint"),
                layout: Some(&pl),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs"),
                    compilation_options: Default::default(),
                    buffers: &[Some(wgpu::VertexBufferLayout {
                        array_stride: (PAINT_FLOATS * 4) as u64,
                        step_mode: wgpu::VertexStepMode::Instance,
                        attributes: &wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x2, 2 => Float32x4, 3 => Float32x4, 4 => Float32x4, 5 => Float32x4],
                    })],
                },
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleStrip,
                    ..Default::default()
                },
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(if format == wgpu::TextureFormat::Rgba16Float {
                        "fs_half"
                    } else {
                        "fs"
                    }),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        Self {
            pipeline_u8: make(wgpu::TextureFormat::Rgba8Unorm),
            pipeline_f16: make(wgpu::TextureFormat::Rgba16Float),
            pipeline_f32: make(wgpu::TextureFormat::Rgba32Float),
            layout,
        }
    }
}

/// The cache of vector textures.
pub struct VectorCache {
    entries: HashMap<([u8; 32], u8), Entry>,
    tick: u64,
    frame: u64,
    bytes: u64,
    max_bytes: u64,
    max_entries: usize,
    coverage: Option<AreaCoverage>,
    paint: Option<Paint>,
    scene_batch: Batch,
    outline_scratch: OutlineScratch,
    scene_outlines: SceneOutlines,
    scene_pages: Vec<ScenePage>,
    paint_data: Vec<f32>,
    /// Slots of scenes recorded into the frame's encoder ([`Self::resolve_in`]).
    frame_slots: UploadSlots,
    /// Slots of scenes recorded and submitted on their own.
    own_slots: UploadSlots,
    /// Pages of scenes recorded and submitted on their own (the frame's
    /// `scene_pages` are in its open encoder).
    own_pages: Vec<ScenePage>,
    /// Bytes the frame's encoder still holds that the cache replaced while
    /// recording (a grown page's old texture and values).
    frame_replaced: u64,
    /// The frame's scratch outgrew its bound: released once it is submitted.
    frame_scratch_over: bool,
    /// [`FRAME_HELD_BYTES`]; tests lower it.
    frame_held_limit: u64,
    svg: Option<super::svg_float::SvgPainter>,
    svg_sample: Option<super::svg_sample::SvgSample>,
    svg_fallback_reason: Option<String>,
    svg_fallback_reasons: HashMap<([u8; 32], u8), String>,
    /// The SVG images of the frame drawn by the declared fallback.
    svg_fallbacks: Vec<(std::path::PathBuf, String)>,
    svg_unpaintable_rasters: HashSet<[u8; 32]>,
    svg_raster_hits: u64,
    svg_raster_misses: u64,
    /// Whether [`Self::prepare_scenes_in`] batches a draw list's missing
    /// coverage scenes (on by default; tests turn it off to compare).
    batching: bool,
    /// The paint target batched scenes share before each is copied into
    /// its own texture (scratch: held by the frame's encoder).
    batch_atlas: Option<BatchAtlas>,
    kept: Kept,
}

/// The shared paint target of a batch of coverage scenes.
struct BatchAtlas {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    width: u32,
    height: u32,
    format: wgpu::TextureFormat,
}

impl BatchAtlas {
    fn bytes(&self) -> u64 {
        u64::from(self.width) * u64::from(self.height) * bytes_per_pixel(self.format)
    }
}

/// The widest batch atlas (pixels); scenes past it resolve on their own.
const BATCH_ATLAS_SIDE: u32 = 4096;

/// The target pixels one sub-batch covers at most (its coverage values are
/// four bytes per covered pixel).
const BATCH_AREA: u64 = 1 << 20;

/// Each size's origin (`None`: did not fit) and the placed extent.
type Packed = (Vec<Option<(u32, u32)>>, (u32, u32));

/// A missing coverage scene: its cache key, the scene, and its rect.
type MissingScene<'s> = (([u8; 32], u8), &'s CoverageScene, PixelRect);

/// A placed scene: index into the missing scenes, its own layout, its page
/// origin on the shared coverage page, and its region origin on the atlas.
type Chosen<'l> = (usize, &'l AtlasLayout, (u32, u32), (u32, u32));

/// Shelf placement of `sizes` (tallest first, then in order) in rows at most
/// `max_w` wide and `max_h` tall, `gutter` pixels after each. A size that
/// does not fit is `None`; the extent covers the placed ones.
fn shelf_pack(sizes: &[(u32, u32)], max_w: u32, max_h: u32, gutter: u32) -> Packed {
    let mut order: Vec<usize> = (0..sizes.len()).collect();
    order.sort_by(|&a, &b| sizes[b].1.cmp(&sizes[a].1).then(a.cmp(&b)));
    let mut at = vec![None; sizes.len()];
    let (mut x, mut y, mut shelf, mut extent) = (0u32, 0u32, 0u32, (0u32, 0u32));
    for i in order {
        let (w, h) = sizes[i];
        if w > max_w || h > max_h {
            continue;
        }
        if x + w > max_w {
            x = 0;
            y += shelf + gutter;
            shelf = 0;
        }
        if y + h > max_h {
            continue;
        }
        at[i] = Some((x, y));
        extent = (extent.0.max(x + w), extent.1.max(y + h));
        x += w + gutter;
        shelf = shelf.max(h);
    }
    (at, extent)
}

fn record_fallback(
    list: &mut Vec<(std::path::PathBuf, String)>,
    path: &std::path::Path,
    reason: &str,
) {
    if !list.iter().any(|(p, r)| p == path && r == reason) {
        list.push((path.to_owned(), reason.to_owned()));
    }
}

impl Default for VectorCache {
    fn default() -> Self {
        Self::new()
    }
}

impl VectorCache {
    pub fn new() -> Self {
        Self {
            entries: HashMap::new(),
            tick: 0,
            frame: 0,
            bytes: 0,
            max_bytes: DEFAULT_MAX_BYTES,
            max_entries: DEFAULT_MAX_ENTRIES,
            coverage: None,
            paint: None,
            scene_batch: Batch::default(),
            outline_scratch: OutlineScratch::default(),
            scene_outlines: SceneOutlines::default(),
            scene_pages: Vec::new(),
            paint_data: Vec::new(),
            frame_slots: UploadSlots::default(),
            own_slots: UploadSlots::default(),
            own_pages: Vec::new(),
            frame_replaced: 0,
            frame_scratch_over: false,
            frame_held_limit: FRAME_HELD_BYTES,
            svg: None,
            svg_sample: None,
            svg_fallback_reason: None,
            svg_fallback_reasons: HashMap::new(),
            svg_fallbacks: Vec::new(),
            svg_unpaintable_rasters: HashSet::new(),
            svg_raster_hits: 0,
            svg_raster_misses: 0,
            batching: true,
            batch_atlas: None,
            kept: Kept::default(),
        }
    }

    /// Places large rasters and coverage pages in `blocks`.
    pub fn with_blocks(mut self, blocks: &pm_gpu::Blocks) -> Self {
        self.kept.blocks = blocks.clone();
        self
    }

    /// Whether [`Self::prepare_scenes_in`] batches missing scenes (on by
    /// default). Off, every scene renders on its own as it is resolved.
    pub fn set_batching(&mut self, enabled: bool) {
        self.batching = enabled;
    }

    /// Lowers the bound on GPU scratch a frame's encoder holds (tests force
    /// split and refused batches); never raises it past [`FRAME_HELD_BYTES`].
    pub fn limit_frame_scratch(&mut self, bytes: u64) {
        self.frame_held_limit = bytes.min(FRAME_HELD_BYTES);
    }

    /// Bytes retained by cached textures and reusable scene resources.
    pub fn bytes(&self) -> u64 {
        self.bytes + self.scene_scratch_bytes()
    }

    /// Bytes kept for later frames beside the cache's own ([`Self::bytes`]).
    /// The memory it shares with the target pool is counted there.
    pub fn kept_bytes(&self) -> u64 {
        self.kept.bytes()
    }

    /// Why the most recent SVG miss used resvg. This is observable at runtime
    /// without changing the texture resolve contract.
    pub fn svg_fallback_reason(&self) -> Option<&str> {
        self.svg_fallback_reason.as_deref()
    }

    /// The SVG images (file and reason) drawn by the declared resvg
    /// fallback since the frame began, each once.
    pub fn take_svg_fallbacks(&mut self) -> Vec<(std::path::PathBuf, String)> {
        std::mem::take(&mut self.svg_fallbacks)
    }

    /// Playback source raster hits and misses (reuse across translation and
    /// rotation).
    pub fn svg_raster_cache_counts(&self) -> (u64, u64) {
        (self.svg_raster_hits, self.svg_raster_misses)
    }

    /// Cached textures.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// The cache's standing bound: at most `max_bytes` and `max_entries`
    /// outside the working set of the frame being recorded (a frame's own
    /// textures are never evicted while it records, so one frame may
    /// exceed the bound until the next one starts). Evicts at once.
    pub fn set_budget(&mut self, max_bytes: u64, max_entries: usize) {
        self.max_bytes = max_bytes;
        self.max_entries = max_entries.max(1);
        self.fit_scene_scratch(max_bytes);
        self.evict(
            self.max_bytes.saturating_sub(self.scene_scratch_bytes()),
            self.max_entries,
            true,
        );
    }

    /// The standing bound in bytes.
    pub fn max_bytes(&self) -> u64 {
        self.max_bytes
    }

    /// Starts a frame: the previous frame's textures become evictable, and
    /// the cache is brought within its bound (animated content misses on
    /// every frame, so this is what keeps playback and long exports
    /// bounded).
    pub fn begin_frame(&mut self) {
        self.frame += 1;
        // The previous frame's encoder was submitted: what it held is free.
        self.frame_replaced = 0;
        if std::mem::take(&mut self.frame_scratch_over) {
            let outline_cap = (self.max_bytes / 4).min(8 * 1024 * 1024);
            let outlines = (self.scene_outlines.bytes() <= outline_cap
                && pm_media::decode::diag::knob("PM_FIX_KEEP_OUTLINES") != Some(0))
            .then(|| std::mem::take(&mut self.scene_outlines));
            self.clear_scene_scratch();
            if let Some(outlines) = outlines {
                self.scene_outlines = outlines;
            }
        }
        self.frame_slots.reset(SLOT_KEEP_BYTES);
        self.fit_scene_scratch(self.max_bytes);
        self.kept.fit(u64::MAX);
        self.svg_fallbacks.clear();
        self.evict(
            self.max_bytes.saturating_sub(self.scene_scratch_bytes()),
            self.max_entries,
            false,
        );
    }

    /// Evicts least recently used textures until at most `budget` bytes
    /// stay (lease pressure, between frames: every entry may go).
    pub fn trim(&mut self, budget: u64) {
        self.fit_scene_scratch(budget);
        self.evict(
            budget.saturating_sub(self.scene_scratch_bytes()),
            self.max_entries,
            true,
        );
        self.kept.fit(budget.saturating_sub(self.bytes()));
    }

    /// Release consumed rasters and scratch after a frame prefix has been
    /// submitted. Later siblings still own the rasters prepared for them.
    /// Warm entries from an earlier frame have not been visited yet.
    pub(crate) fn trim_submitted_prefix(
        &mut self,
        repeated: &HashSet<[u8; 32]>,
    ) -> Vec<wgpu::TextureView> {
        let mut retired = Vec::new();
        self.entries.retain(|(key, _), entry| {
            let keep = entry.frame != self.frame || entry.prepared || repeated.contains(key);
            if !keep {
                self.bytes -= entry.bytes;
                retired.push(entry.view.clone());
            }
            keep
        });
        let outlines = std::mem::take(&mut self.scene_outlines);
        self.clear_scene_scratch();
        self.scene_outlines = outlines;
        retired
    }

    /// Raster hits avoid all coverage and paint work. Reclaim reusable
    /// scratch before evicting completed rasters from the preceding frame.
    fn fit_scene_scratch(&mut self, budget: u64) {
        let scratch_budget = budget.saturating_sub(self.bytes);
        if self.scene_scratch_bytes() > scratch_budget {
            // Prepared CPU outlines are useful even when cached rasters fill
            // the vector budget and GPU coverage pages are too expensive to
            // keep. Reserve a small share of the vector budget so outlines
            // survive across frames (`self.evict` keeps total <= budget).
            let outline_cap = scratch_budget.max((budget / 4).min(8 * 1024 * 1024));
            let outlines = (self.scene_outlines.bytes() <= outline_cap
                && pm_media::decode::diag::knob("PM_FIX_KEEP_OUTLINES") != Some(0))
            .then(|| std::mem::take(&mut self.scene_outlines));
            self.clear_scene_scratch();
            if let Some(outlines) = outlines {
                self.scene_outlines = outlines;
            }
        }
    }

    fn scene_scratch_bytes(&self) -> u64 {
        self.scene_batch.capacity_bytes()
            + self.outline_scratch.retained_bytes()
            + self.scene_outlines.bytes()
            + (self.paint_data.capacity() * size_of::<f32>()) as u64
            + self.scene_pages.iter().map(ScenePage::bytes).sum::<u64>()
            + self.own_pages.iter().map(ScenePage::bytes).sum::<u64>()
            + self.frame_slots.bytes()
            + self.own_slots.bytes()
            + self.batch_atlas.as_ref().map_or(0, BatchAtlas::bytes)
    }

    /// GPU scratch the frame's open encoder holds: the frame's pages and
    /// slots, and what growing them replaced (transient: freed when the
    /// frame completes, so not in [`Self::bytes`]).
    fn frame_held(&self) -> u64 {
        self.scene_pages.iter().map(ScenePage::bytes).sum::<u64>()
            + self.frame_slots.bytes()
            + self.frame_replaced
            + self.batch_atlas.as_ref().map_or(0, BatchAtlas::bytes)
    }

    fn clear_scene_scratch(&mut self) {
        pm_perf::bump(pm_perf::Counter::VectorScratchClears);
        self.scene_batch = Batch::default();
        self.outline_scratch = OutlineScratch::default();
        self.scene_outlines.clear();
        self.kept.keep(&mut self.scene_pages);
        self.kept.keep(&mut self.own_pages);
        self.scene_pages.clear();
        self.scene_pages.shrink_to_fit();
        self.paint_data = Vec::new();
        self.own_slots = UploadSlots::default();
        self.own_pages = Vec::new();
        // Between frames: the last frame's encoder was submitted.
        self.frame_slots = UploadSlots::default();
        self.frame_replaced = 0;
        self.frame_scratch_over = false;
        self.batch_atlas = None;
    }

    /// [`Self::clear_scene_scratch`] while a frame's encoder is open: only
    /// what no unsubmitted command holds (CPU scratch, and the pages and
    /// slots of scenes submitted on their own).
    fn clear_own_scratch(&mut self) {
        self.scene_batch = Batch::default();
        self.outline_scratch = OutlineScratch::default();
        let outline_cap = (self.max_bytes / 4).min(8 * 1024 * 1024);
        if self.scene_outlines.bytes() > outline_cap {
            self.scene_outlines.clear();
        }
        self.paint_data = Vec::new();
        self.own_slots = UploadSlots::default();
        self.kept.keep(&mut self.own_pages);
        self.own_pages = Vec::new();
    }

    /// Standalone coverage submissions within one frame are ordered on the
    /// same queue. Keep their shared scratch until the frame is submitted, so
    /// its next scene can reuse pages that are already held by the GPU.
    /// A failed frame gives its standalone pages and uploads back even when
    /// they fit the usual idle budget.
    pub(crate) fn end_frame(&mut self, complete: bool) {
        let in_frame = self.frame_held() - self.frame_replaced;
        let own = self.scene_scratch_bytes().saturating_sub(in_frame);
        if !complete || own > MAX_SCENE_SCRATCH_BYTES.min(self.max_bytes) {
            self.clear_own_scratch();
        }
    }

    /// Evicts least recently used entries until at most `bytes` and
    /// `entries` stay; the current frame's entries stay unless `all`.
    fn evict(&mut self, bytes: u64, entries: usize, all: bool) {
        if self.bytes <= bytes && self.entries.len() <= entries {
            return;
        }
        // One least-recently-used order for the whole eviction, not a scan
        // of every entry per entry evicted.
        let mut order: Vec<(u64, ([u8; 32], u8))> = self
            .entries
            .iter()
            .filter(|(_, e)| all || e.frame != self.frame)
            .map(|(k, e)| (e.used, *k))
            .collect();
        order.sort_unstable();
        for (_, k) in order {
            if self.bytes <= bytes && self.entries.len() <= entries {
                break;
            }
            // Dropping the texture is safe while recorded commands still
            // use it: wgpu keeps it alive until they complete.
            if let Some(e) = self.entries.remove(&k) {
                self.bytes -= e.bytes;
            }
        }
    }

    /// The texture of `source` (premultiplied working values), creating it
    /// on a miss. Coverage scenes use the frame's precision.
    pub fn resolve(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        source: &VectorSource,
        precision: Precision,
    ) -> Result<wgpu::TextureView, String> {
        self.resolve_with(device, queue, None, source, precision)
    }

    /// [`Self::resolve`], recording a coverage scene's miss into the frame's
    /// `encoder` (one submit for the frame, not one per animated shape).
    pub fn resolve_in(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        source: &VectorSource,
        precision: Precision,
    ) -> Result<wgpu::TextureView, String> {
        self.resolve_with(device, queue, Some(encoder), source, precision)
    }

    fn resolve_with(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: Option<&mut wgpu::CommandEncoder>,
        source: &VectorSource,
        precision: Precision,
    ) -> Result<wgpu::TextureView, String> {
        let recording = encoder.is_some();
        self.tick += 1;
        let key = (source.key(), precision as u8);
        if let Some(e) = self.entries.get_mut(&key) {
            e.used = self.tick;
            e.frame = self.frame;
            if std::mem::take(&mut e.prepared) {
                // Its miss was counted when the batch made it.
                return Ok(e.view.clone());
            }
            if let VectorSource::SvgRaster { path, .. } = source {
                self.svg_fallback_reason = self.svg_fallback_reasons.get(&key).cloned();
                if let Some(reason) = &self.svg_fallback_reason {
                    record_fallback(&mut self.svg_fallbacks, path, reason);
                }
            }
            pm_perf::bump(pm_perf::Counter::VectorCacheHits);
            return Ok(e.view.clone());
        }
        pm_perf::bump(pm_perf::Counter::VectorCacheMisses);
        let _span = pm_perf::Span::new(pm_perf::Counter::VectorMicros);
        let (texture, bytes) = match source {
            VectorSource::Scene { scene, rect } => {
                self.render_scene(device, queue, encoder, scene, *rect, precision)?
            }
            VectorSource::SvgRaster {
                path,
                stamp,
                transform,
                rect,
                clip,
                playback,
            } => {
                self.svg_fallback_reasons
                    .retain(|entry_key, _| self.entries.contains_key(entry_key));
                let (doc, _) = super::svg::document(path)?;
                let transform = Affine::new(*transform);
                let clip = clip.map(|[x, y]| pm_vector::kurbo::Point::new(x, y));
                let (reason, counter) = if let Some(feature) = doc.unsupported_feature() {
                    (
                        format!("SVG {feature} is drawn by resvg"),
                        pm_perf::Counter::SvgFallbackFeature,
                    )
                } else if !device
                    .features()
                    .contains(wgpu::Features::FLOAT32_BLENDABLE)
                {
                    (
                        "GPU lacks FLOAT32_BLENDABLE".to_owned(),
                        pm_perf::Counter::SvgFallbackDevice,
                    )
                } else {
                    if *playback
                        && let Some((texture, bytes)) = self.svg_playback(
                            device, queue, &doc, path, *stamp, transform, *rect, &clip, precision,
                        )?
                    {
                        self.svg_fallback_reason = None;
                        return Ok(self.insert(key, texture, bytes, recording));
                    }
                    let mut encoder =
                        device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                            label: Some("pm svg float"),
                        });
                    let painter = self.svg.get_or_insert_with(|| {
                        super::svg_float::SvgPainter::new(device)
                            .expect("FLOAT32_BLENDABLE was checked")
                    });
                    if let Some((texture, bytes)) = painter.render(
                        device,
                        queue,
                        &mut encoder,
                        &doc,
                        transform,
                        *rect,
                        &clip,
                        precision,
                    )? {
                        pm_gpu::autoreleasepool(|| {
                            queue.submit([encoder.finish()]);
                        });
                        self.svg_fallback_reason = None;
                        return Ok(self.insert(key, texture, bytes, recording));
                    }
                    (
                        painter
                            .fallback_reason()
                            .unwrap_or("float SVG painter declined")
                            .to_owned(),
                        pm_perf::Counter::SvgFallbackLimit,
                    )
                };
                pm_perf::bump(counter);
                record_fallback(&mut self.svg_fallbacks, path, &reason);
                // The declared fallback: resvg at output resolution, with the
                // reason observable at runtime and restored on a cache hit.
                self.svg_fallback_reason = Some(reason.clone());
                self.svg_fallback_reasons.insert(key, reason);
                let b = doc.raster_device(transform, *rect, Some(&clip));
                (
                    upload_rgba8(device, queue, b.width, b.height, &b.rgba),
                    u64::from(b.width) * u64::from(b.height) * 4,
                )
            }
        };
        // Make room before inserting: earlier frames' entries go first, so
        // the bound holds within a frame too (a work item can be a whole
        // export).
        Ok(self.insert(key, texture, bytes, recording))
    }

    /// A playback frame from the persistent source raster: the raster is
    /// looked up (or painted once) by content, scale bucket and crop, then
    /// reprojected at `transform`. `None` paints the frame directly.
    #[allow(clippy::too_many_arguments)]
    fn svg_playback(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        doc: &pm_vector::render::svg::SvgDocument,
        path: &std::path::Path,
        stamp: super::svg::Stamp,
        transform: Affine,
        rect: PixelRect,
        clip: &[pm_vector::kurbo::Point; 4],
        precision: Precision,
    ) -> Result<Option<(wgpu::Texture, u64)>, String> {
        let Some(plan) =
            super::svg_sample::plan_with_clip(doc, path, stamp, transform, clip, &device.limits())
        else {
            return Ok(None);
        };
        let raster_key = (plan.key, u8::MAX);
        let source = if let Some(entry) = self.entries.get_mut(&raster_key) {
            entry.used = self.tick;
            entry.frame = self.frame;
            self.svg_raster_hits += 1;
            pm_perf::bump(pm_perf::Counter::SvgRasterHits);
            entry.texture.clone()
        } else if self.svg_unpaintable_rasters.contains(&plan.key) {
            return Ok(None);
        } else {
            self.svg_raster_misses += 1;
            pm_perf::bump(pm_perf::Counter::SvgRasterMisses);
            let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("pm svg source raster"),
            });
            let painter = self.svg.get_or_insert_with(|| {
                super::svg_float::SvgPainter::new(device).expect("FLOAT32_BLENDABLE was checked")
            });
            let Some((texture, bytes)) = painter.render(
                device,
                queue,
                &mut encoder,
                doc,
                Affine::scale(plan.scale),
                plan.rect,
                &plan.source_clip,
                super::svg_sample::SOURCE_PRECISION,
            )?
            else {
                // A raster beyond the painter's budget stays beyond it on
                // the next moving frame; remember it (bounded).
                if self.svg_unpaintable_rasters.len() >= self.max_entries {
                    self.svg_unpaintable_rasters.clear();
                }
                self.svg_unpaintable_rasters.insert(plan.key);
                return Ok(None);
            };
            pm_gpu::autoreleasepool(|| {
                queue.submit([encoder.finish()]);
            });
            self.insert(raster_key, texture.clone(), bytes, false);
            texture
        };
        let sampler = self
            .svg_sample
            .get_or_insert_with(|| super::svg_sample::SvgSample::new(device));
        Ok(sampler.render(
            device, queue, &source, &plan, transform, rect, clip, precision,
        ))
    }

    /// Caches a new texture under `key`. While recording, keep the bounded
    /// previous set until the frame's draws have used it. At submission the
    /// service trims the combined set, and standalone renderers trim at
    /// the next frame's start.
    fn insert(
        &mut self,
        key: ([u8; 32], u8),
        texture: wgpu::Texture,
        bytes: u64,
        recording: bool,
    ) -> wgpu::TextureView {
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let bytes_room = if recording {
            u64::MAX
        } else {
            self.max_bytes
                .saturating_sub(bytes)
                .saturating_sub(self.scene_scratch_bytes())
        };
        let entries_room = self.max_entries.saturating_sub(1);
        if self.bytes > bytes_room || self.entries.len() > entries_room {
            // Animated content inserts every frame: evicting a sixteenth
            // below the bound lets one LRU pass serve the next inserts.
            let bytes = if recording {
                bytes_room
            } else {
                bytes_room - bytes_room / 16
            };
            self.evict(bytes, entries_room - entries_room / 16, false);
        }
        self.bytes += bytes;
        self.entries.insert(
            key,
            Entry {
                texture,
                view: view.clone(),
                bytes,
                used: self.tick,
                frame: self.frame,
                prepared: false,
            },
        );
        view
    }

    /// Renders the coverage scenes of `sources` the cache misses together,
    /// recording into the frame's `encoder`: one coverage batch, one paint
    /// pass into a shared atlas, then each scene's region copied into its
    /// own `rect`-sized texture. Each texture holds exactly what
    /// [`Self::render_scene`] paints for that scene alone (coverage is
    /// computed per cell from the item's own bounds, and the paint reads it
    /// per texel), so callers resolve them as before. Scenes that do not fit
    /// one batch, SVG sources and anything the frame's scratch bound refuses
    /// are left to [`Self::resolve_in`]. Returns how many scenes it made.
    pub fn prepare_scenes_in(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        sources: &[&VectorSource],
        precision: Precision,
    ) -> usize {
        let _span = pm_perf::Span::new(pm_perf::Counter::VectorMicros);
        if !self.batching || sources.len() < 2 {
            return 0;
        }
        // The missing scenes, each once, in draw order.
        let mut missing: Vec<MissingScene<'_>> = Vec::new();
        let mut seen = HashSet::with_capacity(sources.len());
        for source in sources {
            let VectorSource::Scene { scene, rect } = source else {
                continue;
            };
            let key = (source.key(), precision as u8);
            if self.entries.contains_key(&key) || !seen.insert(key) {
                continue;
            }
            missing.push((key, scene, *rect));
        }
        if missing.len() < 2 {
            return 0;
        }
        // Sub-batches of bounded area: the scratch one batch holds (its
        // coverage page and values, its atlas region) stays near one
        // sub-batch's worth instead of a whole composition's, and the pages
        // and atlas are reused by the next sub-batch in the encoder's order.
        let mut made = 0;
        let mut start = 0;
        while start < missing.len() {
            let (mut end, mut area) = (start, 0u64);
            while end < missing.len()
                && (end == start || area + missing[end].2.area().max(1) <= BATCH_AREA)
            {
                area += missing[end].2.area().max(1);
                end += 1;
            }
            if end - start >= 2 {
                made += self.batch_missing(device, queue, encoder, &missing[start..end], precision);
            }
            start = end;
        }
        made
    }

    /// One sub-batch of [`Self::prepare_scenes_in`]: `missing` scenes (each
    /// missing once) rendered together, or left to [`Self::resolve_in`].
    fn batch_missing(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        missing: &[MissingScene<'_>],
        precision: Precision,
    ) -> usize {
        let limits = device.limits();
        let value_limit = limits
            .max_buffer_size
            .min(limits.max_storage_buffer_binding_size);
        let max_side = limits
            .max_texture_dimension_2d
            .min(8192)
            .min((value_limit / 4).isqrt().min(u64::from(u32::MAX)) as u32);
        if max_side < 16 {
            pm_perf::add(
                pm_perf::Counter::VectorBatchRefusedLimit,
                missing.len() as u64,
            );
            return 0;
        }
        let format = pm_gpu::working_format(precision);
        let pixel = bytes_per_pixel(format);
        let atlas_w = limits.max_texture_dimension_2d.min(BATCH_ATLAS_SIDE);
        // Rows the scratch bound allows at that width.
        let atlas_h = atlas_w.min(
            (MAX_SCENE_SCRATCH_BYTES / 4 / (u64::from(atlas_w) * pixel)).min(u64::from(u32::MAX))
                as u32,
        );
        // Each scene's cells on one coverage page of its own, as alone.
        let mut layouts: Vec<(usize, AtlasLayout)> = Vec::new();
        for (i, (_, scene, rect)) in missing.iter().enumerate() {
            if rect.width.max(1) > atlas_w || rect.height.max(1) > atlas_h {
                continue;
            }
            let layout = AtlasLayout::pack(scene, *rect, max_side);
            if layout.pages.len() == 1 {
                layouts.push((i, layout));
            }
        }
        // Their pages side by side on one coverage page (each page already
        // ends in its cells' gutter), and their regions on the atlas.
        let (page_at, _) = shelf_pack(
            &layouts.iter().map(|(_, l)| l.pages[0]).collect::<Vec<_>>(),
            max_side,
            max_side,
            0,
        );
        let (region_at, _) = shelf_pack(
            &layouts
                .iter()
                .map(|(i, _)| (missing[*i].2.width.max(1), missing[*i].2.height.max(1)))
                .collect::<Vec<_>>(),
            atlas_w,
            atlas_h,
            1,
        );
        // (missing index, layout, page origin, atlas origin)
        let chosen: Vec<Chosen<'_>> = layouts
            .iter()
            .zip(page_at.iter().zip(&region_at))
            .filter_map(|((i, l), (p, r))| Some((*i, l, (*p)?, (*r)?)))
            .collect();
        pm_perf::add(
            pm_perf::Counter::VectorBatchUnplaced,
            (missing.len() - chosen.len()) as u64,
        );
        if chosen.len() < 2 {
            // The two atlases can pack different subsets. If neither
            // intersection can be painted as a batch, retry shorter
            // draw-order runs before leaving every scene to resolve alone.
            if layouts.len() >= 4 {
                pm_perf::bump(pm_perf::Counter::VectorBatchSplits);
                let (first, second) = missing.split_at(missing.len() / 2);
                return self.batch_missing(device, queue, encoder, first, precision)
                    + self.batch_missing(device, queue, encoder, second, precision);
            }
            pm_perf::add(pm_perf::Counter::VectorBatchUnplaced, chosen.len() as u64);
            return 0;
        }
        let page = chosen.iter().fold((1u32, 1u32), |e, (_, l, (x, y), _)| {
            (e.0.max(x + l.pages[0].0), e.1.max(y + l.pages[0].1))
        });
        let extent = chosen.iter().fold((1u32, 1u32), |e, (i, _, _, (x, y))| {
            let r = missing[*i].2;
            (e.0.max(x + r.width.max(1)), e.1.max(y + r.height.max(1)))
        });
        // Outlines, made on several threads when there are enough.
        let cells: usize = chosen.iter().map(|(_, l, _, _)| l.cells.len()).sum();
        if cells >= PREPARE_IN_PARALLEL {
            self.scene_outlines
                .prepare(chosen.iter().flat_map(|(i, l, _, _)| {
                    let scene = missing[*i].1;
                    l.cells.iter().map(move |c| &scene.items[c.item])
                }));
        }
        let mut outlines: Vec<Vec<Option<SceneOutline>>> = chosen
            .iter()
            .map(|(i, _, _, _)| (0..missing[*i].1.items.len()).map(|_| None).collect())
            .collect();
        for (n, (i, l, _, _)) in chosen.iter().enumerate() {
            for cell in &l.cells {
                if outlines[n][cell.item].is_none() {
                    outlines[n][cell.item] = Some(
                        self.scene_outlines
                            .outline(&missing[*i].1.items[cell.item], &mut self.outline_scratch),
                    );
                }
            }
        }
        let items: Vec<TransformedItem<'_>> = chosen
            .iter()
            .enumerate()
            .flat_map(|(n, (_, l, (px, py), _))| {
                let outlines = &outlines[n];
                l.cells.iter().map(move |c| {
                    let outline = outlines[c.item].as_ref().expect("item outline");
                    TransformedItem {
                        path: &outline.path,
                        transform: outline.transform,
                        bounds: c.device,
                        at: [c.x + px, c.y + py],
                    }
                })
            })
            .collect();
        self.scene_batch.reset_transformed(&items);
        drop(items);
        if self.scene_batch.fits_gpu_limits(&limits).is_err() {
            pm_perf::add(
                pm_perf::Counter::VectorBatchRefusedLimit,
                chosen.len() as u64,
            );
            return 0;
        }
        // What the frame's encoder would hold: past its bound, the scenes
        // resolve on their own (which records or submits as it must).
        let paint_bytes = paint_size(chosen.iter().flat_map(|(i, layout, _, _)| {
            let scene = missing[*i].1;
            layout
                .cells
                .iter()
                .map(move |cell| stop_count(&scene.items[cell.item]))
        }));
        // A same-format atlas grows to the union of its size and the
        // extent, so the bound is charged what is actually allocated.
        let atlas_dims = match &self.batch_atlas {
            Some(a) if a.format == format => (a.width.max(extent.0), a.height.max(extent.1)),
            _ => extent,
        };
        let atlas_growth = match &self.batch_atlas {
            Some(a) if a.format == format && a.width >= extent.0 && a.height >= extent.1 => 0,
            _ => u64::from(atlas_dims.0) * u64::from(atlas_dims.1) * pixel,
        };
        let adds = self.frame_slots.paint_growth(paint_bytes)
            + self.frame_slots.input_growth(device, 0, &self.scene_batch)
            + self.scene_pages.first().map_or_else(
                || ScenePage::default().growth(device, page.0, page.1, self.scene_batch.bytes()),
                |p| p.growth(device, page.0, page.1, self.scene_batch.bytes()),
            )
            + atlas_growth;
        if self.frame_held() + adds > self.frame_held_limit {
            // Nothing is recorded yet: halves need less page, values and
            // atlas growth, so they may fit the same bound.
            if missing.len() >= 4 {
                pm_perf::bump(pm_perf::Counter::VectorBatchSplits);
                let (a, b) = missing.split_at(missing.len() / 2);
                return self.batch_missing(device, queue, encoder, a, precision)
                    + self.batch_missing(device, queue, encoder, b, precision);
            }
            pm_perf::add(
                pm_perf::Counter::VectorBatchRefusedScratch,
                chosen.len() as u64,
            );
            return 0;
        }
        if self.scene_pages.is_empty() {
            self.scene_pages.push(ScenePage::default());
        }
        match self.scene_pages[0].ensure(device, &mut self.kept, page.0, page.1, self.scene_batch.bytes()) {
            Ok(replaced) => self.frame_replaced += replaced,
            Err(_) => {
                pm_perf::add(
                    pm_perf::Counter::VectorBatchRefusedLimit,
                    chosen.len() as u64,
                );
                return 0;
            }
        }
        let inputs = self.frame_slots.next_inputs();
        let coverage = self
            .coverage
            .get_or_insert_with(|| AreaCoverage::new(device));
        let coverage_page = &self.scene_pages[0];
        if coverage
            .encode_pooled(
                device,
                queue,
                encoder,
                &self.scene_batch,
                crate::coverage::CoverageOutput {
                    values: coverage_page.values.as_ref().expect("coverage values"),
                    page: coverage_page.view.as_ref(),
                },
                &mut self.frame_slots.inputs[inputs],
            )
            .is_err()
        {
            pm_perf::add(
                pm_perf::Counter::VectorBatchRefusedLimit,
                chosen.len() as u64,
            );
            return 0;
        }
        if atlas_growth > 0 {
            let (w, h) = atlas_dims;
            if let Some(old) = self.batch_atlas.take() {
                // The frame's encoder may still hold it.
                self.frame_replaced += old.bytes();
            }
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("pm vector batch atlas"),
                size: wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            self.batch_atlas = Some(BatchAtlas {
                texture,
                view,
                width: w,
                height: h,
                format,
            });
        }
        let atlas = self.batch_atlas.as_ref().expect("batch atlas");
        let (atlas_texture, atlas_view) = (atlas.texture.clone(), atlas.view.clone());
        let paint = self.paint.get_or_insert_with(|| Paint::new(device));
        // As `render_scene`, with each scene's region offset on the atlas.
        self.paint_data.clear();
        self.paint_data.reserve((paint_bytes / 4) as usize);
        let mut gradient_stops = Vec::new();
        let stop_offset = 4 + cells * PAINT_FLOATS;
        self.paint_data
            .extend_from_slice(&[atlas.width as f32, atlas.height as f32, 0.0, 0.0]);
        for (i, l, (px, py), (ox, oy)) in &chosen {
            let (scene, rect) = (missing[*i].1, missing[*i].2);
            for c in &l.cells {
                self.paint_data.extend_from_slice(&[
                    (c.device.x - rect.x) as f32 + *ox as f32,
                    (c.device.y - rect.y) as f32 + *oy as f32,
                    c.device.width as f32,
                    c.device.height as f32,
                    (c.x + px) as f32,
                    (c.y + py) as f32,
                ]);
                push_paint(
                    &mut self.paint_data,
                    &mut gradient_stops,
                    stop_offset,
                    &scene.items[c.item],
                    kurbo::Vec2::new(
                        f64::from(rect.x) - f64::from(*ox),
                        f64::from(rect.y) - f64::from(*oy),
                    ),
                );
            }
        }
        self.paint_data.extend(gradient_stops);
        let bytes = crate::composite::gaussian::f32_bytes(&self.paint_data);
        let Ok(paint_slot) = self.frame_slots.next_paint(device, bytes.len() as u64) else {
            return 0;
        };
        let paint_buffer = &self.frame_slots.paints[paint_slot].0;
        queue.write_buffer(paint_buffer, 0, bytes);
        {
            let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("pm vector batch paint"),
                layout: &paint.layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(
                            self.scene_pages[0]
                                .view
                                .as_ref()
                                .expect("coverage page view"),
                        ),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                            buffer: paint_buffer,
                            offset: 0,
                            size: std::num::NonZeroU64::new(16),
                        }),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                            buffer: paint_buffer,
                            offset: 0,
                            size: std::num::NonZeroU64::new(bytes.len() as u64),
                        }),
                    },
                ],
            });
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("pm vector batch paint"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &atlas_view,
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
            pass.set_pipeline(if format == wgpu::TextureFormat::Rgba32Float {
                &paint.pipeline_f32
            } else if format == wgpu::TextureFormat::Rgba8Unorm {
                &paint.pipeline_u8
            } else {
                &paint.pipeline_f16
            });
            pass.set_vertex_buffer(0, paint_buffer.slice(16..));
            pass.set_bind_group(0, &bind, &[]);
            // Scenes in draw order, each scene's items in its order: items
            // of different scenes never share a pixel of the atlas.
            pass.draw(0..4, 0..cells as u32);
        }
        let made = chosen.len();
        for (i, _, _, (ox, oy)) in chosen {
            let (key, _, rect) = missing[i];
            let size = wgpu::Extent3d {
                width: rect.width.max(1),
                height: rect.height.max(1),
                depth_or_array_layers: 1,
            };
            let out = self.kept.blocks.texture(device, &wgpu::TextureDescriptor {
                label: Some("pm vector level 2"),
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_SRC
                    | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            encoder.copy_texture_to_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &atlas_texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d { x: ox, y: oy, z: 0 },
                    aspect: wgpu::TextureAspect::All,
                },
                out.as_image_copy(),
                size,
            );
            let bytes = u64::from(size.width) * u64::from(size.height) * pixel;
            self.tick += 1;
            self.insert(key, out, bytes, true);
            if let Some(e) = self.entries.get_mut(&key) {
                e.prepared = true;
            }
            pm_perf::bump(pm_perf::Counter::VectorCacheMisses);
            pm_perf::bump(pm_perf::Counter::VectorBatchedScenes);
        }
        pm_perf::bump(pm_perf::Counter::VectorBatches);
        if self.frame_held() > MAX_SCENE_SCRATCH_BYTES.min(self.max_bytes) {
            self.frame_scratch_over = true;
        }
        made
    }

    /// Renders a coverage scene: each item's exact coverage in `r32float`
    /// atlas pages, then the float paint pass into a `rect`-sized working
    /// texture, in one command buffer.
    fn render_scene(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        frame: Option<&mut wgpu::CommandEncoder>,
        scene: &CoverageScene,
        rect: PixelRect,
        precision: Precision,
    ) -> Result<(wgpu::Texture, u64), String> {
        let limits = device.limits();
        let value_limit = limits
            .max_buffer_size
            .min(limits.max_storage_buffer_binding_size);
        let max_side = limits
            .max_texture_dimension_2d
            .min(8192)
            .min((value_limit / 4).isqrt().min(u64::from(u32::MAX)) as u32);
        if max_side < 16 {
            return Err(format!(
                "coverage page limit {max_side} is below minimum tile size"
            ));
        }
        if rect.width > limits.max_texture_dimension_2d
            || rect.height > limits.max_texture_dimension_2d
        {
            return Err(format!(
                "vector output {}x{} exceeds texture limit {}",
                rect.width, rect.height, limits.max_texture_dimension_2d
            ));
        }
        let layout = AtlasLayout::pack(scene, rect, max_side);
        // One shape cannot supply the independent misses parallel preparation
        // needs. Avoid generating a second geometry key for those scenes.
        if scene.items.len() >= PREPARE_IN_PARALLEL {
            self.scene_outlines
                .prepare(layout.cells.iter().map(|cell| &scene.items[cell.item]));
        }
        let mut outlines: Vec<Option<SceneOutline>> = std::iter::repeat_with(|| None)
            .take(scene.items.len())
            .collect();
        for cell in &layout.cells {
            if outlines[cell.item].is_none() {
                outlines[cell.item] = Some(
                    self.scene_outlines
                        .outline(&scene.items[cell.item], &mut self.outline_scratch),
                );
            }
        }
        let page_items = |i: usize| -> Vec<TransformedItem<'_>> {
            layout
                .cells
                .iter()
                .filter(|c| c.page == i)
                .map(|c| {
                    let outline = outlines[c.item].as_ref().expect("item outline");
                    TransformedItem {
                        path: &outline.path,
                        transform: outline.transform,
                        bounds: c.device,
                        at: [c.x, c.y],
                    }
                })
                .collect()
        };
        // What recording into the frame's encoder would add to what it
        // holds: input slots, page and value growth (the replaced ones stay
        // held), and paint data. Past the bound, the scene records and
        // submits on its own.
        let paint_bytes = paint_size(
            layout
                .cells
                .iter()
                .map(|c| stop_count(&scene.items[c.item])),
        );
        let mut adds = self.frame_slots.paint_growth(paint_bytes);
        for (i, &(w, h)) in layout.pages.iter().enumerate() {
            self.scene_batch.reset_transformed(&page_items(i));
            self.scene_batch.fits_gpu_limits(&limits)?;
            adds += self.frame_slots.input_growth(device, i, &self.scene_batch);
            adds += self.scene_pages.get(i).map_or_else(
                || ScenePage::default().growth(device, w, h, self.scene_batch.bytes()),
                |p| p.growth(device, w, h, self.scene_batch.bytes()),
            );
        }
        let recording_frame = frame.is_some();
        let frame = frame.filter(|_| self.frame_held() + adds <= self.frame_held_limit);
        let mut own = None;
        let in_frame = frame.is_some();
        let encoder = match frame {
            Some(encoder) => encoder,
            None => own.insert(
                device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("pm vector"),
                }),
            ),
        };
        let (slots, pages) = if in_frame {
            (&mut self.frame_slots, &mut self.scene_pages)
        } else {
            (&mut self.own_slots, &mut self.own_pages)
        };
        pages.resize_with(pages.len().max(layout.pages.len()), ScenePage::default);
        let coverage = self
            .coverage
            .get_or_insert_with(|| AreaCoverage::new(device));
        let single = layout.pages.len() == 1;
        for (i, &(w, h)) in layout.pages.iter().enumerate() {
            // One page's batch is still the one the projection built.
            if !single {
                self.scene_batch.reset_transformed(&page_items(i));
            }
            let page = &mut pages[i];
            let replaced = page.ensure(device, &mut self.kept, w, h, self.scene_batch.bytes())?;
            if in_frame {
                self.frame_replaced += replaced;
            }
            let inputs = slots.next_inputs();
            coverage.encode_pooled(
                device,
                queue,
                encoder,
                &self.scene_batch,
                crate::coverage::CoverageOutput {
                    values: page.values.as_ref().expect("coverage values"),
                    page: page.view.as_ref(),
                },
                &mut slots.inputs[inputs],
            )?;
        }
        let format = pm_gpu::working_format(precision);
        let out = self.kept.blocks.texture(device, &wgpu::TextureDescriptor {
            label: Some("pm vector level 2"),
            size: wgpu::Extent3d {
                width: rect.width.max(1),
                height: rect.height.max(1),
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let out_view = out.create_view(&wgpu::TextureViewDescriptor::default());
        let paint = self.paint.get_or_insert_with(|| Paint::new(device));
        // Uniform globals and every instance's paint data are one upload.
        // The first 16 bytes are the uniform; the vertex slice starts there.
        self.paint_data.clear();
        self.paint_data.reserve((paint_bytes / 4) as usize);
        let mut gradient_stops = Vec::new();
        let stop_offset = 4 + layout.cells.len() * PAINT_FLOATS;
        self.paint_data
            .extend_from_slice(&[rect.width as f32, rect.height as f32, 0.0, 0.0]);
        for c in &layout.cells {
            let item = &scene.items[c.item];
            self.paint_data.extend_from_slice(&[
                (c.device.x - rect.x) as f32,
                (c.device.y - rect.y) as f32,
                c.device.width as f32,
                c.device.height as f32,
                c.x as f32,
                c.y as f32,
            ]);
            push_paint(
                &mut self.paint_data,
                &mut gradient_stops,
                stop_offset,
                item,
                kurbo::Vec2::new(f64::from(rect.x), f64::from(rect.y)),
            );
        }
        self.paint_data.extend(gradient_stops);
        let bytes = crate::composite::gaussian::f32_bytes(&self.paint_data);
        let paint_slot = slots.next_paint(device, bytes.len() as u64)?;
        let paint_buffer = &slots.paints[paint_slot].0;
        queue.write_buffer(paint_buffer, 0, bytes);
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("pm vector paint"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &out_view,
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
            pass.set_pipeline(if format == wgpu::TextureFormat::Rgba32Float {
                &paint.pipeline_f32
            } else if format == wgpu::TextureFormat::Rgba8Unorm {
                &paint.pipeline_u8
            } else {
                &paint.pipeline_f16
            });
            pass.set_vertex_buffer(0, paint_buffer.slice(16..));
            // Items draw in scene order; consecutive items on one page share
            // a draw.
            let mut i = 0;
            let cells = &layout.cells;
            let mut binds: Vec<Option<wgpu::BindGroup>> =
                (0..layout.pages.len()).map(|_| None).collect();
            while i < cells.len() {
                let page = cells[i].page;
                let mut j = i;
                while j < cells.len() && cells[j].page == page {
                    j += 1;
                }
                let bind = binds[page].get_or_insert_with(|| {
                    let view = pages[page].view.as_ref().expect("coverage page view");
                    device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("pm vector paint"),
                        layout: &paint.layout,
                        entries: &[
                            wgpu::BindGroupEntry {
                                binding: 0,
                                resource: wgpu::BindingResource::TextureView(view),
                            },
                            wgpu::BindGroupEntry {
                                binding: 1,
                                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                                    buffer: paint_buffer,
                                    offset: 0,
                                    size: std::num::NonZeroU64::new(16),
                                }),
                            },
                            wgpu::BindGroupEntry {
                                binding: 2,
                                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                                    buffer: paint_buffer,
                                    offset: 0,
                                    size: std::num::NonZeroU64::new(bytes.len() as u64),
                                }),
                            },
                        ],
                    })
                });
                pass.set_bind_group(0, &*bind, &[]);
                pass.draw(0..4, i as u32..j as u32);
                i = j;
            }
        }
        if let Some(own) = own {
            pm_gpu::autoreleasepool(|| {
                queue.submit([own.finish()]);
            });
            self.own_slots.reset(SLOT_KEEP_BYTES);
        }
        // A direct resolve is its own submission. An enclosing frame can
        // reuse these pages for any later standalone submissions it records.
        if !recording_frame {
            self.end_frame(true);
        }
        if self.frame_held() > MAX_SCENE_SCRATCH_BYTES.min(self.max_bytes) {
            self.frame_scratch_over = true;
        }
        Ok((
            out,
            u64::from(rect.width.max(1)) * u64::from(rect.height.max(1)) * bytes_per_pixel(format),
        ))
    }
}

fn bytes_per_pixel(format: wgpu::TextureFormat) -> u64 {
    match format {
        wgpu::TextureFormat::Rgba32Float => 16,
        wgpu::TextureFormat::Rgba16Float => 8,
        wgpu::TextureFormat::Rgba8Unorm => 4,
        other => panic!("unsupported vector format: {other:?}"),
    }
}

/// A premultiplied RGBA8 texture, top-down.
fn upload_rgba8(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    width: u32,
    height: u32,
    rgba: &[u8],
) -> wgpu::Texture {
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("pm vector raster"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_DST
            | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &tex,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        rgba,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(width * 4),
            rows_per_image: Some(height),
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    tex
}

#[cfg(test)]
mod scene_pool_tests {
    use super::*;
    use pm_vector::kurbo::{Affine, BezPath};
    use pm_vector::render::scene::{CoverageItem, FillRule, ItemStyle};

    /// Inserts past the entry bound evict the least recently used entries
    /// a batch at a time: the bound holds, the newest stay, and one LRU
    /// pass serves several inserts.
    #[test]
    fn inserts_past_the_bound_evict_the_oldest_in_batches() {
        let gpu = pm_gpu::Gpu::new("vector cache eviction test").unwrap();
        let mut cache = VectorCache::new();
        cache.set_budget(u64::MAX / 2, 64);
        let texture = || {
            gpu.device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::R8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
        };
        let mut passes = 0;
        for i in 0..640u32 {
            cache.begin_frame();
            cache.tick += 1;
            let before = cache.len();
            let mut key = [0u8; 32];
            key[..4].copy_from_slice(&i.to_le_bytes());
            cache.insert((key, 0), texture(), 4, false);
            assert!(cache.len() <= 64, "the bound holds");
            if cache.len() < before {
                passes += 1;
            }
        }
        assert!(passes <= 640 / 3, "{passes} eviction passes");
        let newest = |i: u32| {
            let mut key = [0u8; 32];
            key[..4].copy_from_slice(&i.to_le_bytes());
            cache.entries.contains_key(&(key, 0))
        };
        assert!(newest(639) && newest(600), "the newest stay");
        assert!(!newest(0) && !newest(500), "the oldest go");
    }

    fn scene(x: f64, y: f64, size: f64) -> CoverageScene {
        let mut path = BezPath::new();
        path.move_to((x, y));
        path.line_to((x + size, y));
        path.line_to((x + size, y + size));
        path.line_to((x, y + size));
        path.close_path();
        CoverageScene {
            items: vec![CoverageItem {
                path,
                transform: Affine::IDENTITY,
                style: ItemStyle::Fill(FillRule::NonZero),
                color: [0.8, 0.3, 0.2, 0.7],
            }],
        }
    }

    #[test]
    fn repeated_vector_sources_prepare_once_by_content_key() {
        let gpu = pm_gpu::Gpu::new("vector batch dedup test").unwrap();
        let mut cache = VectorCache::new();
        let rect = PixelRect::new(0, 0, 32, 32);
        let first = VectorSource::Scene {
            scene: scene(1.5, 2.25, 10.0),
            rect,
        };
        let second = VectorSource::Scene {
            scene: scene(3.75, 4.5, 12.0),
            rect,
        };
        let duplicate = first.clone();
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        let made = cache.prepare_scenes_in(
            &gpu.device,
            &gpu.queue,
            &mut encoder,
            &[&first, &duplicate, &second, &first, &second],
            Precision::Float16,
        );
        assert_eq!(made, 2);
        assert_eq!(cache.len(), 2);
        gpu.queue.submit([encoder.finish()]);
    }

    #[test]
    fn outline_key_tracks_geometry_not_paint_or_translation() {
        let mut item = scene(2.25, 3.5, 30.0).items.remove(0);
        let key = |item: &CoverageItem| {
            let [a, b, c, d, _, _] = item.transform.as_coeffs();
            outline_key(item, upper_outline_scale([a, b, c, d]).unwrap())
        };
        let original = key(&item);
        item.color = [0.1, 0.9, 0.4, 0.2];
        item.transform = Affine::translate((17.0, -23.0));
        assert_eq!(key(&item), original);
        item.transform = Affine::scale(1.125) * item.transform;
        assert_eq!(key(&item), original);
        item.transform = Affine::scale(2.25);
        assert_ne!(key(&item), original);
        item.transform = Affine::IDENTITY;
        item.path.line_to((33.0, 33.0));
        assert_ne!(key(&item), original);
    }

    #[test]
    fn upper_outline_scale_bounds_rotation_and_skew() {
        for angle in [0.0, 0.17, 0.71, 1.4, 2.9] {
            let affine = Affine::rotate(angle) * Affine::new([1.25, 0.0, 0.6, 0.75, 0.0, 0.0]);
            let [a, b, c, d, _, _] = affine.as_coeffs();
            let bucket = upper_outline_scale([a, b, c, d]).unwrap();
            for theta in 0..360 {
                let t = f64::from(theta).to_radians();
                let length = libm::hypot(a * t.cos() + c * t.sin(), b * t.cos() + d * t.sin());
                assert!(length <= bucket);
            }
        }
    }

    #[test]
    fn pooled_page_rejects_limits_before_creating_resources() {
        let gpu = pm_gpu::Gpu::new("scene page preflight").expect("GPU");
        let limits = gpu.device.limits();
        let mut page = ScenePage::default();
        assert!(
            page.ensure(
                &gpu.device,
                &mut Kept::default(),
                1,
                1,
                limits.max_storage_buffer_binding_size + 1
            )
            .is_err()
        );
        assert!(
            page.ensure(&gpu.device, &mut Kept::default(), limits.max_texture_dimension_2d + 1, 1, 16)
                .is_err()
        );
        assert_eq!(page.bytes(), 0);
    }

    #[test]
    fn kept_coverage_values_are_counted_and_trimmed() {
        let gpu = pm_gpu::Gpu::new("kept coverage values").expect("GPU");
        let blocks = pm_gpu::Blocks::default();
        blocks.set_budget(96 << 20);
        let mut cache = VectorCache::new().with_blocks(&blocks);
        let keep = |cache: &mut VectorCache| {
            let mut page = ScenePage::default();
            page.ensure(&gpu.device, &mut cache.kept, 16, 16, 8 << 20).unwrap();
            cache.scene_pages.push(page);
            assert_eq!(cache.kept_bytes(), 0, "in use");
            cache.clear_scene_scratch();
            assert_eq!((cache.kept_bytes(), cache.bytes()), (8 << 20, 0));
        };
        keep(&mut cache);
        // The next page takes the same buffer.
        keep(&mut cache);
        cache.trim(8 << 20);
        assert_eq!(cache.kept_bytes(), 8 << 20);
        cache.trim(4 << 20);
        assert_eq!(cache.kept_bytes(), 0);
        keep(&mut cache);
        blocks.set_budget(0);
        cache.begin_frame();
        assert_eq!(cache.kept_bytes(), 0, "nothing is kept once playback stops");
    }

    #[test]
    fn outline_cache_hit_shares_geometry_across_integer_translation() {
        let mut item = scene(2.25, 3.5, 30.0).items.remove(0);
        let mut cache = SceneOutlines::default();
        let mut scratch = OutlineScratch::default();
        let first = cache.outline(&item, &mut scratch);
        item.transform = Affine::translate((17.0, -23.0));
        let moved = cache.outline(&item, &mut scratch);
        assert!(Arc::ptr_eq(&first.path, &moved.path));
        assert_eq!(cache.entries.len(), 1);
        assert_eq!(cache.tick, 2);
        assert_eq!(
            moved.transform * &*moved.path,
            item.device_outline_with(&mut scratch)
        );
    }

    /// Outlines made on several threads are the outlines `outline` makes
    /// alone, and the cache ends as it does without preparing.
    #[test]
    fn prepared_outlines_are_what_outline_makes() {
        let items: Vec<CoverageItem> = (0..10)
            .map(|i| {
                let mut item = scene(1.5 + i as f64 * 0.7, 2.0 + i as f64 * 0.3, 20.0 + i as f64)
                    .items
                    .remove(0);
                item.transform = Affine::rotate(i as f64 * 0.41) * item.transform;
                // Overlapping contours (resolved to one nonzero boundary).
                item.path.move_to((8.0, 8.0));
                item.path.quad_to((40.0, 4.0), (30.0, 34.0));
                item.path.line_to((6.0, 30.0));
                item.path.close_path();
                item
            })
            .collect();
        let mut scratch = OutlineScratch::default();
        let mut alone = SceneOutlines::default();
        let want: Vec<BezPath> = items
            .iter()
            .map(|item| {
                let o = alone.outline(item, &mut scratch);
                o.transform * &*o.path
            })
            .collect();
        let mut prepared = SceneOutlines::default();
        prepared.prepare(items.iter().rev());
        assert!(!prepared.prepared.is_empty());
        for (item, want) in items.iter().zip(&want) {
            let o = prepared.outline(item, &mut scratch);
            assert_eq!(&(o.transform * &*o.path), want);
        }
        assert!(prepared.prepared.is_empty());
        assert_eq!(
            (prepared.entries.len(), prepared.bytes, prepared.tick),
            (alone.entries.len(), alone.bytes, alone.tick)
        );
    }

    #[test]
    fn outline_cache_evicts_oldest_entry_at_cap() {
        let mut cache = SceneOutlines::default();
        for n in 0..SceneOutlines::MAX_ENTRIES {
            cache.entries.insert(
                vec![n as u64],
                OutlineEntry {
                    path: Arc::new(BezPath::new()),
                    used: n as u64,
                    bytes: 64,
                },
            );
            cache.bytes += 64;
        }
        cache.tick = SceneOutlines::MAX_ENTRIES as u64;
        let item = scene(2.25, 3.5, 30.0).items.remove(0);
        cache.outline(&item, &mut OutlineScratch::default());
        assert_eq!(cache.entries.len(), SceneOutlines::MAX_ENTRIES);
        assert!(!cache.entries.contains_key(&vec![0]));
        assert!(cache.bytes <= SceneOutlines::MAX_BYTES);
    }

    /// Many large distinct scenes in one frame: what the open encoder holds
    /// (pages, values, upload slots, and what growing them replaced) never
    /// passes the bound; scenes past it record and submit on their own, and
    /// every scene draws what it draws alone.
    #[test]
    fn a_frame_of_large_scenes_stays_within_its_held_bound() {
        let gpu = pm_gpu::Gpu::new("scene bound test").expect("GPU");
        let mut cache = VectorCache::new();
        cache.frame_held_limit = 1 << 20;
        cache.begin_frame();
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        let mut drawn = Vec::new();
        let (mut in_frame, mut alone) = (0, 0);
        for i in 0..24u32 {
            // Each scene larger than the last: its page and values grow.
            let side = 96 + 24 * i;
            let rect = PixelRect::new(0, 0, side, side);
            let s = scene(1.5 + f64::from(i) * 0.37, 2.25, f64::from(side) - 6.0);
            let held = cache.frame_held();
            let (out, _) = cache
                .render_scene(
                    &gpu.device,
                    &gpu.queue,
                    Some(&mut encoder),
                    &s,
                    rect,
                    Precision::Float16,
                )
                .expect("scene records");
            assert!(
                cache.frame_held() <= cache.frame_held_limit,
                "scene {i}: the frame holds {} bytes",
                cache.frame_held()
            );
            // A scene in the frame takes a new input and paint slot.
            if cache.frame_held() > held {
                in_frame += 1;
            } else {
                alone += 1;
            }
            drawn.push((s, rect, out));
        }
        gpu.queue.submit([encoder.finish()]);
        assert!(
            in_frame > 0 && alone > 0,
            "{in_frame} in the frame, {alone} alone"
        );
        let read = |texture: &wgpu::Texture| {
            pm_gpu::readback::read_f32(&gpu.device, &gpu.queue, texture).unwrap()
        };
        for (s, rect, out) in &drawn {
            let (want, _) = VectorCache::new()
                .render_scene(&gpu.device, &gpu.queue, None, s, *rect, Precision::Float16)
                .unwrap();
            assert_eq!(read(out), read(&want));
        }
        // Once the frame is submitted, its scratch is released or reused.
        cache.begin_frame();
        assert_eq!(cache.frame_replaced, 0);
    }

    /// Two scenes recorded into one frame's encoder (one submit) each keep
    /// their own uploads: the second's queue writes never replace the
    /// first's inputs or paint data.
    #[test]
    fn scenes_recorded_into_one_encoder_keep_their_own_uploads() {
        let gpu = pm_gpu::Gpu::new("scene frame test").expect("GPU");
        let rect = PixelRect::new(0, 0, 64, 64);
        let a = scene(2.25, 3.5, 30.0);
        let b = scene(19.75, 18.25, 21.0);
        let mut cache = VectorCache::new();
        cache.begin_frame();
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        let (out_a, _) = cache
            .render_scene(
                &gpu.device,
                &gpu.queue,
                Some(&mut encoder),
                &a,
                rect,
                Precision::Float16,
            )
            .expect("A records");
        let (out_b, _) = cache
            .render_scene(
                &gpu.device,
                &gpu.queue,
                Some(&mut encoder),
                &b,
                rect,
                Precision::Float16,
            )
            .expect("B records");
        gpu.queue.submit([encoder.finish()]);
        let fresh = |s: &CoverageScene| {
            VectorCache::new()
                .render_scene(&gpu.device, &gpu.queue, None, s, rect, Precision::Float16)
                .expect("fresh renders")
                .0
        };
        let (want_a, want_b) = (fresh(&a), fresh(&b));
        let read = |texture| pm_gpu::readback::read_f32(&gpu.device, &gpu.queue, texture).unwrap();
        assert_eq!(read(&out_a), read(&want_a));
        assert_eq!(read(&out_b), read(&want_b));
        assert_ne!(read(&want_a), read(&want_b), "the scenes differ");
    }

    #[test]
    fn an_incomplete_frame_releases_standalone_coverage_within_the_idle_budget() {
        let gpu = pm_gpu::Gpu::new("failed coverage frame").expect("GPU");
        let mut cache = VectorCache::new();
        cache.limit_frame_scratch(0);
        cache.begin_frame();
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        cache
            .render_scene(
                &gpu.device,
                &gpu.queue,
                Some(&mut encoder),
                &scene(2.25, 3.5, 30.0),
                PixelRect::new(0, 0, 64, 64),
                Precision::Float16,
            )
            .unwrap();
        gpu.queue.submit([encoder.finish()]);
        assert!(!cache.own_pages.is_empty());
        assert!(cache.scene_scratch_bytes() < MAX_SCENE_SCRATCH_BYTES.min(cache.max_bytes));
        cache.end_frame(false);
        assert!(cache.own_pages.is_empty());
        assert!(cache.own_slots.inputs.is_empty());
    }

    #[test]
    fn standalone_scenes_reuse_oversize_coverage_until_the_frame_ends() {
        let gpu = pm_gpu::Gpu::new("oversize coverage reuse").expect("GPU");
        let rect = PixelRect::new(0, 0, 64, 64);
        let a = scene(2.25, 3.5, 30.0);
        let mut b = a.clone();
        b.items[0].color = [0.3, 0.1, 0.5, 0.7];
        let mut cache = VectorCache::new();
        cache.set_budget(1, DEFAULT_MAX_ENTRIES);
        cache.limit_frame_scratch(0);
        cache.begin_frame();
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        let (out_a, _) = cache
            .render_scene(
                &gpu.device,
                &gpu.queue,
                Some(&mut encoder),
                &a,
                rect,
                Precision::Float16,
            )
            .unwrap();
        let values = cache.own_pages[0].values.clone();
        let atlas = cache.own_pages[0].texture.clone();
        let (out_b, _) = cache
            .render_scene(
                &gpu.device,
                &gpu.queue,
                Some(&mut encoder),
                &b,
                rect,
                Precision::Float16,
            )
            .unwrap();
        assert!(values == cache.own_pages[0].values);
        assert!(atlas == cache.own_pages[0].texture);
        gpu.queue.submit([encoder.finish()]);
        cache.end_frame(true);
        assert!(cache.own_pages.is_empty());
        assert!(cache.own_slots.inputs.is_empty());

        let bits = |texture: &wgpu::Texture| {
            pm_gpu::readback::read_f32(&gpu.device, &gpu.queue, texture)
                .unwrap()
                .into_iter()
                .map(f32::to_bits)
                .collect::<Vec<_>>()
        };
        for (source, output) in [(&a, out_a), (&b, out_b)] {
            let (expected, _) = VectorCache::new()
                .render_scene(
                    &gpu.device,
                    &gpu.queue,
                    None,
                    source,
                    rect,
                    Precision::Float16,
                )
                .unwrap();
            assert_eq!(bits(&output), bits(&expected));
        }
    }

    #[test]
    fn pooled_scene_inputs_preserve_prior_submissions_and_trim() {
        let gpu = pm_gpu::Gpu::new("scene pool test").expect("GPU");
        let rect = PixelRect::new(0, 0, 64, 64);
        let a = scene(2.25, 3.5, 30.0);
        let b = scene(19.75, 18.25, 21.0);
        let mut pooled = VectorCache::new();
        // Both render calls submit before either result is read. Reusing one
        // input buffer without queue ordering would overwrite A with B.
        let (out_a, _) = pooled
            .render_scene(&gpu.device, &gpu.queue, None, &a, rect, Precision::Float16)
            .expect("A renders");
        let (out_b, _) = pooled
            .render_scene(&gpu.device, &gpu.queue, None, &b, rect, Precision::Float16)
            .expect("B renders");
        let mut fresh_a = VectorCache::new();
        let (want_a, _) = fresh_a
            .render_scene(&gpu.device, &gpu.queue, None, &a, rect, Precision::Float16)
            .expect("A fresh renders");
        let mut fresh_b = VectorCache::new();
        let (want_b, _) = fresh_b
            .render_scene(&gpu.device, &gpu.queue, None, &b, rect, Precision::Float16)
            .expect("B fresh renders");
        let read = |texture| pm_gpu::readback::read_f32(&gpu.device, &gpu.queue, texture).unwrap();
        assert_eq!(read(&out_a), read(&want_a));
        assert_eq!(read(&out_b), read(&want_b));
        assert!(pooled.scene_scratch_bytes() > 0);
        assert!(pooled.scene_scratch_bytes() <= MAX_SCENE_SCRATCH_BYTES);
        assert_eq!(pooled.bytes(), pooled.scene_scratch_bytes());
        pooled.trim(0);
        assert_eq!(pooled.scene_scratch_bytes(), 0);
        assert_eq!(pooled.bytes(), 0);
    }
}
