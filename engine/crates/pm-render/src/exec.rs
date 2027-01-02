//! Executes a plan on the GPU: sources first, nested targets depth first,
//! then one render pass per target with every draw blended in stack order.

use pm_gpu::{Target, TargetPool};
use pm_protocol::color::{BlendDomain, Precision, WorkingEncoding};

use crate::capability::Unsupported;
use crate::effects::Effects;
use crate::effects::watchdog::FrameTimer;
use crate::error::LayerFailure;
use crate::media::{MediaCache, MediaFailure};
use crate::pipelines::{FillUniform, PassBlend, Pipelines, QuadUniform, UNIFORM_STRIDE, bytes_of};
use crate::plan::{Background, CompPlan, Content, Draw, Source};
use crate::sampling::gpu::DRAW_UNIFORM_SIZE;
use crate::scene3d::Scene3dRenderer;

pub use crate::composite::region::Region;

/// A draw with its source resolved to textures.
pub(crate) struct Resolved {
    pub transient_source: bool,
    pub sample_bounds: Option<[f32; 4]>,
    pub matrix: [f64; 6],
    pub view: Option<wgpu::TextureView>,
    /// Linear view depth of a 3D layer (`r32float`).
    pub depth: Option<wgpu::TextureView>,
    pub alpha: f64,
    /// Every texel of the source is opaque.
    pub opaque: bool,
    /// Solid premultiplied color.
    pub solid: Option<[f64; 4]>,
    /// The texture is a target in GL row order (`u_fromFbo`).
    pub from_fbo: bool,
    /// The texture holds premultiplied E values whatever the working
    /// encoding (the 3D pass output, section 9 "3D layers").
    pub encoded: bool,
    /// A linear 3D source: exposure, display background, weighted samples.
    pub scene: Option<(f32, Option<[f32; 3]>, bool)>,
    pub uv: [f64; 4],
    pub layer: String,
    /// A 2.5D plane: replaces `matrix` (unit quad to target pixels,
    /// column-major 3×3).
    pub plane: Option<[f64; 9]>,
    /// Raster sampling policy (`crate::sampling`).
    pub level2: Option<crate::sampling::Sampling>,
    /// The sampled source, with mips only when the draw can read them.
    pub pyramid: Option<crate::sampling::gpu::Pyramid>,
}

/// [`Resolved::source_edge`] of a draw by its matrix, UV window and whether
/// it is placed on a plane (also asked of a plan before it is resolved, to
/// decode a still ahead at the size its draw reads).
pub(crate) fn source_edge(
    matrix: &[f64; 6],
    uv: [f64; 4],
    plane: Option<&crate::space25d::Plane>,
) -> Option<u32> {
    source_density(matrix, uv, plane, None)
        .map(|(w, h)| w.max(h).clamp(64, 16384).next_power_of_two())
}

fn source_density(
    matrix: &[f64; 6],
    uv: [f64; 4],
    plane: Option<&crate::space25d::Plane>,
    viewport: Option<(u32, u32)>,
) -> Option<(u32, u32)> {
    let (du, dv) = match plane {
        Some(plane) => match viewport {
            Some((width, height)) => crate::space25d::visible_density(plane, width, height)?,
            None => crate::space25d::corner_density(plane)?,
        },
        None => (matrix[0].hypot(matrix[1]), matrix[2].hypot(matrix[3])),
    };
    let width = du / (uv[2] - uv[0]).abs().max(0.0001);
    let height = dv / (uv[3] - uv[1]).abs().max(0.0001);
    let pixels = |extent: f64| extent.ceil().clamp(1., f64::from(u32::MAX)) as u32;
    Some((pixels(width), pixels(height)))
}

impl Resolved {
    /// Pixel density the viewer actually reads. Round to powers of two to
    /// avoid decoding another still for every pixel of an animated scale.
    fn source_edge(&self) -> Option<u32> {
        source_edge(&self.matrix, self.uv, self.plane.as_ref())
    }
    /// Whether this draw can read beyond mip zero. Projective draws retain
    /// the full pyramid because their Jacobian changes across the quad.
    fn mip_levels(&self, texture: &wgpu::Texture, sampling: crate::sampling::Sampling) -> u32 {
        if self.plane.is_some() {
            return texture.width().max(texture.height()).ilog2() + 1;
        }
        crate::sampling::gpu::mip_levels(&self.matrix, self.uv, texture, sampling)
    }

    /// The quad's `mat3` uniform: the plane, or the affine matrix.
    pub fn uniform_matrix(&self) -> [[f32; 4]; 3] {
        match &self.plane {
            Some(p) => [
                [p[0] as f32, p[1] as f32, p[2] as f32, 0.0],
                [p[3] as f32, p[4] as f32, p[5] as f32, 0.0],
                [p[6] as f32, p[7] as f32, p[8] as f32, 0.0],
            ],
            None => m3(&self.matrix),
        }
    }
}

/// A frame's draw uniforms, kept frame after frame: each pass takes a
/// 256-byte-aligned range of the first chunk with room, so passes share
/// chunks (and their quad bind group) instead of one buffer each. A new
/// chunk is the next power of two of the pass that needed it, so a frame
/// never allocates more than one buffer per pass did (creating a buffer per
/// pass per frame was 8% of a viewer frame at 500 layers, docs/engine/perf.md).
/// Passes write into each chunk's copy here; [`UniformPool::flush`] sends a
/// chunk's new bytes in one queue write (wgpu-core makes a staging buffer
/// per write), before the submission that reads them and after the earlier
/// ones that read the same bytes.
#[derive(Default)]
pub(crate) struct UniformPool {
    chunks: Vec<UniformChunk>,
}

#[cfg(not(test))]
const UNIFORM_POOL_USAGE: wgpu::BufferUsages =
    wgpu::BufferUsages::UNIFORM.union(wgpu::BufferUsages::COPY_DST);
/// Tests read the chunks back.
#[cfg(test)]
const UNIFORM_POOL_USAGE: wgpu::BufferUsages = wgpu::BufferUsages::UNIFORM
    .union(wgpu::BufferUsages::COPY_DST)
    .union(wgpu::BufferUsages::COPY_SRC);

struct UniformChunk {
    buffer: wgpu::Buffer,
    used: u64,
    /// The chunk's bytes as this frame's passes wrote them.
    bytes: Vec<u8>,
    /// `bytes[..flushed]` has been sent this frame.
    flushed: u64,
    /// The end of the last write (`used` rounds up past it).
    written: u64,
}

impl UniformPool {
    /// A frame starts: drop the chunks the last frame left unused and hand
    /// the rest out from their start again.
    pub fn reset(&mut self) {
        self.chunks.retain(|chunk| chunk.used > 0);
        for chunk in &mut self.chunks {
            chunk.used = 0;
            chunk.flushed = 0;
            chunk.written = 0;
        }
    }

    /// Places `data` in this frame's uniforms: a chunk and the range's
    /// start. It reaches the GPU at the next [`UniformPool::flush`].
    pub(crate) fn put(&mut self, device: &wgpu::Device, data: &[u8]) -> (wgpu::Buffer, u64) {
        self.put_with(device, data.len() as u64, |bytes| {
            bytes.copy_from_slice(data)
        })
    }

    /// [`Self::put`] of `size` bytes that `write` fills in place (every
    /// byte: the range holds an earlier frame's bytes), without a copy.
    pub(crate) fn put_with(
        &mut self,
        device: &wgpu::Device,
        size: u64,
        write: impl FnOnce(&mut [u8]),
    ) -> (wgpu::Buffer, u64) {
        let span = size.next_multiple_of(UNIFORM_STRIDE);
        let at = self
            .chunks
            .iter()
            .position(|chunk| chunk.used + size <= chunk.buffer.size());
        let index = at.unwrap_or_else(|| {
            // Allocate at least 64 KiB per chunk (256 passes at 256 B stride)
            // instead of 256 B per chunk, avoiding dozens of separate
            // `queue.write_buffer` Metal staging buffers on every frame.
            const UNIFORM_CHUNK_MIN: u64 = 64 * 1024;
            let capacity = size.next_power_of_two().max(UNIFORM_CHUNK_MIN);
            self.chunks.push(UniformChunk {
                buffer: device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("pm quads"),
                    size: capacity,
                    usage: UNIFORM_POOL_USAGE,
                    mapped_at_creation: false,
                }),
                used: 0,
                bytes: vec![0; capacity as usize],
                flushed: 0,
                written: 0,
            });
            self.chunks.len() - 1
        });
        let chunk = &mut self.chunks[index];
        let base = chunk.used;
        write(&mut chunk.bytes[base as usize..(base + size) as usize]);
        chunk.used = (base + span).min(chunk.buffer.size());
        chunk.written = base + size;
        (chunk.buffer.clone(), base)
    }

    /// Sends what passes wrote since the last flush, one write per chunk.
    /// Called before every submission of the frame's encoder.
    pub(crate) fn flush(&mut self, queue: &wgpu::Queue) {
        for chunk in &mut self.chunks {
            let end = chunk.written.next_multiple_of(wgpu::COPY_BUFFER_ALIGNMENT);
            if end > chunk.flushed {
                let range = chunk.flushed as usize..end as usize;
                queue.write_buffer(&chunk.buffer, chunk.flushed, &chunk.bytes[range]);
                chunk.flushed = end;
            }
        }
    }
}

pub(crate) struct Exec<'a> {
    pub device: &'a wgpu::Device,
    pub queue: &'a wgpu::Queue,
    pub pipelines: &'a Pipelines,
    /// Bind groups kept across frames (`crate::binds`).
    pub binds: &'a mut crate::binds::BindCache,
    pub media: &'a mut MediaCache,
    pub pool: &'a mut TargetPool,
    pub scene3d: &'a mut Scene3dRenderer,
    /// Effect and transition definitions and programs.
    pub effects: &'a mut Effects,
    /// This frame's watchdog timestamps (devices with `TIMESTAMP_QUERY`).
    pub timer: Option<FrameTimer>,
    pub vector: &'a mut crate::vector::cache::VectorCache,
    /// Shader-layer programs and the fallback runner's pixels.
    pub shaders: &'a mut crate::shader_layers::exec::ShaderState,
    /// Fallback runner requests whose pixels have not arrived.
    pub fallback_pending: Vec<std::sync::Arc<crate::shader_layers::FallbackRequest>>,
    pub text: &'a mut crate::text::gpu::TextGpu,
    /// The frame's text in drawing order ([`text_plans`]).
    pub texts: Vec<&'a crate::text::TextPlan>,
    pub precision: Precision,
    pub working: WorkingEncoding,
    /// Where screen, overlay, and soft light run with linear blending on.
    pub blend_domain: BlendDomain,
    pub export: bool,
    /// Final output (an export, a cached frame, an agent capture): its
    /// regions equal the whole frame bit for bit.
    pub final_frame: bool,
    /// Allow one vector cache trim before a wide effect in a paused viewport.
    pub vector_trim: Option<(&'a CompPlan, (u64, u64))>,
    /// The frame also renders the depth and id surface (3D layers then
    /// produce their linear view depth).
    pub depth_id: bool,
    /// Targets go back to the pool as soon as the last pass reading them is
    /// recorded, for this frame's later passes (`TargetPool::recycle`):
    /// node content, masks and mattes, effect intermediates and results,
    /// accumulators, and group passes. Off with the depth and id surface,
    /// which reads the frame's images after the frame (they stay in
    /// `taken`), and for the reference renders
    /// (`Renderer::set_early_target_release`).
    pub recycle: bool,
    /// Pool targets to give back after the frame is submitted.
    pub taken: Vec<Target>,
    /// Group passes resolved but not yet drawn: the pass drawing them gives
    /// them back ([`Exec::resolve_draws_owned`]).
    pub drawn: Vec<Target>,
    /// Mip pyramids of level 2 stills, kept across frames.
    pub pyramids: &'a mut crate::sampling::gpu::PyramidCache,
    pub failures: Vec<LayerFailure>,
    pub unsupported: Vec<Unsupported>,
    /// Nested compositions of this frame's plan whose plans are equal
    /// ([`comp_twins`]): (a later one, the first), by plan address.
    pub twins: Vec<(usize, usize)>,
    /// Targets of the first of such compositions this frame rendered
    /// (`resolve_content`): a composition drawn twice with the same plan (a
    /// precomp used by two layers at one time) samples one target. An entry
    /// lives as long as its target is in `taken`, or until the last
    /// motion-blur sample drawing it ([`Exec::render_accumulation`]).
    pub comps: Vec<RenderedComp>,
    pub groups: Option<&'a mut crate::frame_prefix::GroupCache>,
    /// Pictures of the levels being drawn that are ready before their turn
    /// ([`Exec::expose_shares`]).
    pub exposed: Vec<ExposedPicture>,
}

/// What `covered` draws from the one at this address on draw together.
pub(crate) struct ExposedPicture {
    pub first: usize,
    pub covered: usize,
    pub target: Target,
}

/// Painted items (mostly glyphs) whose geometry waits for its layers' draws
/// at a time: a motion-blurred title has a scene for every sample.
const TEXT_BATCH_ITEMS: usize = 512;

/// Minimum padded effect area and retained vector bytes for a prefix trim.
pub(crate) const VECTOR_TRIM_LIMITS: (u64, u64) = (12 << 20, 192 << 20);

/// A nested composition's target this frame, by its plan's address.
pub(crate) struct RenderedComp {
    first: usize,
    revision: u64,
    texture: wgpu::Texture,
    view: wgpu::TextureView,
}

/// Calls `visit` with every nested composition (not group passes) `draws`
/// render, in drawing order; the compositions inside one follow when `visit`
/// answers true.
fn nested_comps<'p>(draws: &'p [Draw], visit: &mut impl FnMut(&'p CompPlan) -> bool) {
    fn content<'p>(c: &'p Content, visit: &mut impl FnMut(&'p CompPlan) -> bool) {
        match c {
            Content::Placed(p) => content(&p.content, visit),
            Content::Texture {
                source: Source::Comp(child),
                ..
            } => {
                if child.group || visit(child) {
                    nested_comps(&child.draws, visit);
                }
            }
            Content::Texture {
                source: Source::Accumulate(child),
                ..
            } => nested_comps(&child.draws, visit),
            _ => {}
        }
    }
    for d in draws {
        content(&d.content, visit);
    }
}

/// Every text raster `plan` draws from, in drawing order: nested
/// compositions, layers in their own targets and mattes included.
pub(crate) fn text_plans(plan: &CompPlan) -> Vec<&crate::text::TextPlan> {
    fn walk<'p>(draws: &'p [Draw], out: &mut Vec<&'p crate::text::TextPlan>) {
        for draw in draws {
            let mut content = &draw.content;
            while let Content::Placed(placed) = content {
                content = &placed.content;
            }
            match content {
                Content::Texture { source, .. } => match source {
                    Source::Text(text) => out.push(text),
                    Source::Comp(child) | Source::Accumulate(child) => walk(&child.draws, out),
                    _ => {}
                },
                Content::Composite(node) => {
                    if let crate::composite::Node::Layer(layer) = &**node {
                        walk(&layer.content, out);
                        if let Some(matte) = &layer.matte {
                            walk(&matte.source.draws, out);
                        }
                    }
                }
                _ => {}
            }
        }
    }
    let mut out = Vec::new();
    walk(&plan.draws, &mut out);
    out
}

/// The nested compositions (not group passes) of `plan` whose plans equal an
/// earlier one's: (its address, the earlier one's). The addresses are
/// identities within the plan, which outlives the frame's `Exec`; they are
/// never read through.
pub(crate) fn comp_twins(plan: &CompPlan) -> Vec<(usize, usize)> {
    let mut comps = Vec::new();
    nested_comps(&plan.draws, &mut |comp| {
        comps.push(comp);
        true
    });
    let mut twins = Vec::new();
    for (j, later) in comps.iter().enumerate() {
        if let Some(first) = comps[..j].iter().find(|first| {
            first.width == later.width
                && first.height == later.height
                && first.draws.len() == later.draws.len()
                && first.composition == later.composition
                && ***first == **later
        }) {
            twins.push((plan_address(later), plan_address(first)));
        }
    }
    twins
}

fn place_group_region(r: &mut Resolved, region: Option<Region>) {
    if let Some(g) = region {
        r.matrix = [
            f64::from(g.width),
            0.0,
            0.0,
            f64::from(g.height),
            f64::from(g.x),
            f64::from(g.y),
        ];
    }
}

fn plan_address(plan: &CompPlan) -> usize {
    std::ptr::from_ref(plan) as usize
}

/// `m3(M)`: a 2×3 matrix as the column-major mat3 uniform, in f32.
fn m3(m: &[f64; 6]) -> [[f32; 4]; 3] {
    [
        [m[0] as f32, m[1] as f32, 0.0, 0.0],
        [m[2] as f32, m[3] as f32, 0.0, 0.0],
        [m[4] as f32, m[5] as f32, 1.0, 0.0],
    ]
}

/// A deterministic session instance per layer (FNV-1a of its id).
pub(crate) fn instance_of(layer: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in layer.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// A region of interest renders the full frame's geometry through a
/// viewport placed so the region lands at the target's origin. Targets are in
/// GL row order: the region's bottom row is full row `H − y − h`.
/// The pipeline and source group a draw pass last bound.
#[derive(Default)]
struct Bound<'p> {
    pipeline: Option<&'p wgpu::RenderPipeline>,
    source: Option<&'p wgpu::BindGroup>,
}

impl<'p> Bound<'p> {
    fn pipeline(&mut self, pass: &mut wgpu::RenderPass<'_>, pipeline: &'p wgpu::RenderPipeline) {
        if self.pipeline != Some(pipeline) {
            pass.set_pipeline(pipeline);
            self.pipeline = Some(pipeline);
            self.source = None;
        }
    }

    fn source(&mut self, pass: &mut wgpu::RenderPass<'_>, group: &'p wgpu::BindGroup) {
        if self.source != Some(group) {
            pass.set_bind_group(1, group, &[]);
            self.source = Some(group);
        }
    }
}

/// Whether the unit quad's `uv` window under `matrix` covers every pixel of
/// `area` (left, top, right, bottom) wholly, by arithmetic the shaders'
/// coverage repeats exactly: unrotated, each edge on a pixel boundary or at
/// least a pixel outside.
fn covers(matrix: &[f64; 6], uv: [f64; 4], area: [u32; 4]) -> bool {
    if matrix[1] != 0.0 || matrix[2] != 0.0 {
        return false;
    }
    let Some(placed) = crate::sampling::gpu::placement(crate::sampling::gpu::affine3(matrix), uv)
    else {
        return false;
    };
    let edge = |axis: usize, pick: fn(f64, f64) -> f64| {
        placed
            .polygon
            .iter()
            .map(|p| p[axis])
            .reduce(pick)
            .unwrap_or(f64::NAN)
    };
    let past =
        |edge: f64, limit: f64| edge <= limit && (edge == edge.round() || edge <= limit - 1.0);
    let [left, top, right, bottom] = area.map(f64::from);
    past(edge(0, f64::min), left)
        && past(edge(1, f64::min), top)
        && past(-edge(0, f64::max), -right)
        && past(-edge(1, f64::max), -bottom)
}

/// Whether `r` replaces every pixel of `area`: nothing beneath it shows.
fn hides(r: &Resolved, area: [u32; 4]) -> bool {
    let whole = [0.0, 0.0, 1.0, 1.0];
    match r.solid {
        Some(color) => color[3] == 1.0 && r.uv[2] == 0.0 && covers(&r.matrix, whole, area),
        // The kernel keeps an opaque source's alpha at exactly one.
        None => {
            r.opaque
                && r.view.is_some()
                && r.pyramid.is_some()
                && r.plane.is_none()
                && r.level2 == Some(crate::sampling::Sampling::Final)
                && r.alpha == 1.0
                && covers(&r.matrix, r.uv, area)
        }
    }
}

fn region_viewport(
    pass: &mut wgpu::RenderPass<'_>,
    region: Option<Region>,
    full_width: u32,
    full_height: u32,
    target_height: u32,
) {
    if let Some(g) = region {
        let below = full_height - g.y - target_height;
        pass.set_viewport(
            -(g.x as f32),
            -(below as f32),
            full_width as f32,
            full_height as f32,
            0.0,
            1.0,
        );
    }
}

impl Exec<'_> {
    fn fail(&mut self, plan: &CompPlan, draw: &Draw, error: MediaFailure) {
        match error {
            MediaFailure::Unsupported(feature) => self.unsupported.push(Unsupported {
                composition: Some(plan.composition.clone()),
                layer: Some(draw.layer.clone()),
                feature,
            }),
            MediaFailure::Failed(message) => self.failures.push(LayerFailure {
                composition: plan.composition.clone(),
                layer: draw.layer.clone(),
                message,
            }),
            // The media cache marked the frame: it is held, not drawn
            // without the layer.
            MediaFailure::Pending => {}
        }
    }

    /// Resolves the sources of `draws` (of `plan`), recording any passes
    /// they need, and returns the group passes it rendered that only the pass
    /// drawing `resolved` reads: the caller gives them back (`release`) once
    /// that pass is recorded. Empty without [`Exec::recycle`]. `over`: they
    /// are drawn over one another, not added.
    pub(crate) fn resolve_draws_owned(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        plan: &CompPlan,
        draws: &[Draw],
        region: Option<Region>,
        over: bool,
    ) -> (Vec<Resolved>, Vec<Target>) {
        // Nested resolves hand theirs to their own passes first, so what is
        // above the mark is this call's.
        let mark = self.drawn.len();
        let resolved = self.resolve_draws_inner(encoder, plan, draws, region, over);
        (resolved, self.drawn.split_off(mark))
    }

    fn resolve_draws_inner(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        plan: &CompPlan,
        draws: &[Draw],
        region: Option<Region>,
        over: bool,
    ) -> Vec<Resolved> {
        // The draw list's coverage scenes the cache misses render together
        // first (`VectorCache::prepare_scenes_in`); each resolves as before.
        let mut scenes = Vec::new();
        for draw in draws {
            vector_scenes(&draw.content, &mut scenes);
        }
        if scenes.len() > 1 {
            self.vector.prepare_scenes_in(
                self.device,
                self.queue,
                encoder,
                &scenes,
                self.precision,
            );
        }
        // A video that hides the draws beneath it resolves first: once it
        // has, the videos among them keep decoding but are not converted.
        let mut cover = None;
        let mut hidden = 0;
        if let Some(at) = over.then(|| self.hiding_video(plan, draws)).flatten() {
            let r = self.resolve_draw(encoder, plan, &draws[at], region);
            if hides(&r, [0, 0, plan.width, plan.height]) {
                hidden = at;
            }
            cover = Some((at, r));
        }
        let mut out = Vec::with_capacity(draws.len());
        let mut idx = 0usize;
        while idx < draws.len() {
            let draw = &draws[idx];
            // Drawn by `composite::exec`, never resolved as a quad.
            if matches!(draw.content, Content::Composite(_)) {
                idx += 1;
                continue;
            }
            // A frame drawn in slices gives way here: the layers after
            // this one are left out of a frame that is abandoned.
            if !crate::slices::point(
                self.effects,
                self.device,
                self.queue,
                encoder,
                crate::slices::Class::Draw,
            ) {
                break;
            }
            let address = std::ptr::from_ref(draw) as usize;
            if let Some(picture) = self.exposed.iter().find(|p| p.first == address) {
                out.push(self.full_picture(draw, &picture.target));
                idx += picture.covered;
                continue;
            }
            // A stack of Studio layers where some have motion blur is exposed
            // as a whole, instead of rendering the scene for every layer.
            if !self.depth_id
                && over
                && let Some((covered, exposed)) = crate::scene3d::exposure::expose(&draws[idx..])
                && self.scene3d.joins_studio_layers(self.device, self.queue, &exposed)
            {
                let r = match self.scene3d.render_exposed_studio(
                    self.device, self.queue, encoder, self.pool, &exposed,
                ) {
                    Ok(Some(rendered)) => self.studio_picture(draw, rendered),
                    Ok(None) => self.resolve_draw(encoder, plan, &exposed, region),
                    Err(error) => {
                        let failure = match error {
                            crate::scene3d::Error3d::Unsupported(f) => MediaFailure::Unsupported(f),
                            crate::scene3d::Error3d::Failed(m) => MediaFailure::Failed(m),
                        };
                        for d in &draws[idx..idx + covered] {
                            self.fail(plan, d, failure.clone());
                        }
                        idx += covered;
                        continue;
                    }
                };
                out.push(r);
                idx += covered;
                continue;
            }
            // Coalesce contiguous plain unmodified Studio 3D layers into one
            // combined texture so multi-layer scenes pack, copy, and composite
            // once instead of N times per frame. Falls back cleanly if any
            // layer uses splats, Fast rasterization, or per-layer failures.
            if !self.depth_id
                && let Content::Texture {
                    source: Source::Object3d(first_obj),
                    uv,
                    alpha,
                } = &draw.content
                && *uv == [0.0, 0.0, 1.0, 1.0]
                && *alpha == 1.0
                && let crate::scene3d::Render3d::Studio {
                    request,
                    settings,
                    final_output,
                    shutter_samples,
                } = &first_obj.kind
            {
                let mut end = idx + 1;
                while end < draws.len() {
                    let next = &draws[end];
                    if next.matrix == draw.matrix
                        && let Content::Texture {
                            source: Source::Object3d(next_obj),
                            uv: next_uv,
                            alpha: next_alpha,
                        } = &next.content
                        && *next_uv == [0.0, 0.0, 1.0, 1.0]
                        && *next_alpha == 1.0
                        && let crate::scene3d::Render3d::Studio {
                            request: nr,
                            settings: ns,
                            final_output: nf,
                            shutter_samples: nsh,
                        } = &next_obj.kind
                        && nr == request
                        && ns == settings
                        && nf == final_output
                        && nsh == shutter_samples
                    {
                        end += 1;
                    } else {
                        break;
                    }
                }
                if end - idx >= 2 {
                    let group_layers: Vec<&str> = draws[idx..end]
                        .iter()
                        .filter_map(|d| match &d.content {
                            Content::Texture {
                                source: Source::Object3d(o),
                                ..
                            } => Some(o.layer.as_str()),
                            _ => None,
                        })
                        .collect();
                    match self.scene3d.render_studio_layers(
                        self.device,
                        self.queue,
                        encoder,
                        self.pool,
                        &group_layers,
                        request,
                        *settings,
                        *final_output,
                        *shutter_samples,
                    ) {
                        Ok(Some(rendered)) => {
                            let r = self.studio_picture(draw, rendered);
                            out.push(r);
                            idx = end;
                            continue;
                        }
                        Ok(None) => {}
                        Err(crate::scene3d::Error3d::Unsupported(feature)) => {
                            for d in &draws[idx..end] {
                                self.fail(plan, d, MediaFailure::Unsupported(feature.clone()));
                            }
                            idx = end;
                            continue;
                        }
                        Err(crate::scene3d::Error3d::Failed(message)) => {
                            for d in &draws[idx..end] {
                                self.fail(plan, d, MediaFailure::Failed(message.clone()));
                            }
                            idx = end;
                            continue;
                        }
                    }
                }
            }
            if let Some((_, r)) = cover.take_if(|(at, _)| *at == idx) {
                out.push(r);
                idx += 1;
                continue;
            }
            self.media.hidden = idx < hidden;
            let r = self.resolve_draw(encoder, plan, draw, region);
            self.media.hidden = false;
            out.push(r);
            idx += 1;
        }
        out
    }

    /// A Studio picture of several layers, drawn over the full output.
    fn studio_picture(&mut self, draw: &Draw, rendered: crate::scene3d::Rendered3d) -> Resolved {
        let r = Resolved {
            transient_source: self.pool.playback_retention(),
            sample_bounds: None,
            matrix: draw.matrix,
            view: Some(rendered.color.view.clone()),
            depth: rendered.depth.as_ref().map(|d| d.view.clone()),
            alpha: 1.0,
            opaque: false,
            solid: None,
            from_fbo: true,
            encoded: true,
            scene: None,
            uv: [0.0, 0.0, 1.0, 1.0],
            layer: draw.layer.clone(),
            plane: None,
            level2: None,
            pyramid: None,
        };
        self.taken.push(rendered.color);
        if let Some(d) = rendered.depth {
            self.taken.push(d);
        }
        r
    }

    /// The last of `draws` that shows a video over the whole frame, when
    /// there are videos beneath it. Whether it hides them is known once it
    /// has resolved ([`hides`]).
    fn hiding_video(&self, plan: &CompPlan, draws: &[Draw]) -> Option<usize> {
        fn video(content: &Content) -> Option<([f64; 4], f64, bool)> {
            match content {
                Content::Texture {
                    source: Source::Video { .. },
                    uv,
                    alpha,
                } => Some((*uv, *alpha, false)),
                Content::Placed(p) if p.plane.is_none() => {
                    video(&p.content).map(|(uv, alpha, _)| (uv, alpha, p.level2.is_some()))
                }
                _ => None,
            }
        }
        if self.depth_id {
            return None;
        }
        let frame = [0, 0, plan.width, plan.height];
        let at = draws.iter().rposition(|draw| {
            video(&draw.content).is_some_and(|(uv, alpha, sampled)| {
                sampled && alpha == 1.0 && covers(&draw.matrix, uv, frame)
            })
        })?;
        draws[..at]
            .iter()
            .any(|draw| video(&draw.content).is_some())
            .then_some(at)
    }

    fn resolve_draw(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        plan: &CompPlan,
        draw: &Draw,
        region: Option<Region>,
    ) -> Resolved {
        let mut r = Resolved {
            transient_source: false,
            sample_bounds: None,
            matrix: draw.matrix,
            view: None,
            depth: None,
            alpha: 1.0,
            opaque: false,
            solid: None,
            from_fbo: false,
            encoded: false,
            scene: None,
            uv: [0.0, 0.0, 1.0, 1.0],
            layer: draw.layer.clone(),
            plane: None,
            level2: None,
            pyramid: None,
        };
        self.resolve_content(encoder, plan, draw, &draw.content, region, &mut r);
        r
    }

    fn resolve_content(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        plan: &CompPlan,
        draw: &Draw,
        content: &Content,
        region: Option<Region>,
        r: &mut Resolved,
    ) {
        match content {
            Content::Solid(s) => {
                r.solid = Some(crate::composite::color::premultiplied_to_working(
                    s.color,
                    self.working,
                ));
                // `fs_solid` reads the box and radius from the UV slot.
                r.uv = [s.size[0], s.size[1], s.radius, 0.0];
            }
            // Drawn by `composite::exec` (skipped by `resolve_draws`).
            Content::Composite(_) => {}
            Content::Placed(p) => {
                r.plane = p.plane;
                r.level2 = p.level2;
                self.resolve_content(encoder, plan, draw, &p.content, region, r);
            }
            Content::Texture { source, uv, alpha } => {
                r.uv = *uv;
                r.alpha = *alpha;
                match source {
                    Source::Comp(child) | Source::Accumulate(child) => {
                        // A group boundary (and a motion-blur accumulation)
                        // shares its parent's pixel space: it renders only
                        // the region, drawn 1:1.
                        let group = child.group;
                        let accumulate = matches!(source, Source::Accumulate(_));
                        let child_region = if group {
                            if self.pipelines.direct_group_target
                                && !self.final_frame
                                && self.recycle
                                && !self.depth_id
                                && !accumulate
                                && r.plane.is_none()
                                && r.level2.is_none()
                                && child.view.is_none()
                                && (child.width, child.height) == (plan.width, plan.height)
                            {
                                crate::composite::exec::group_region(
                                    draw, child, *uv, *alpha, region,
                                )
                                .or(region)
                            } else {
                                region
                            }
                        } else {
                            None
                        };
                        // The same composition planned the same way earlier
                        // in this frame: its target holds exactly the pixels
                        // rendering it again would draw (never a group pass:
                        // `comp_twins` lists nested compositions only).
                        let cache_group = group && !accumulate && self.groups.is_some();
                        if cache_group
                            && let Some((target, revision)) =
                                self.groups.as_deref_mut().and_then(|cache| {
                                    cache.get(child, child_region, |key| {
                                        self.shaders.can_reuse_pixels(key, &self.effects.watchdog)
                                    })
                                })
                        {
                            r.view = Some(target.view.clone());
                            self.prepare_level2(encoder, r, &target.texture, Some(revision));
                            r.from_fbo = true;
                            place_group_region(r, child_region);
                            return;
                        }
                        let address = plan_address(child);
                        if !accumulate
                            && !self.depth_id
                            && let Some(&(_, first)) =
                                self.twins.iter().find(|(later, _)| *later == address)
                            && let Some(kept) = self.comps.iter().find(|c| c.first == first)
                        {
                            let texture = kept.texture.clone();
                            let revision = kept.revision;
                            r.view = Some(kept.view.clone());
                            r.transient_source = self.pool.playback_retention();
                            self.prepare_level2(encoder, r, &texture, Some(revision));
                            r.from_fbo = true;
                            return;
                        }
                        let (w, h) = match child_region {
                            Some(g) => (g.width, g.height),
                            None => (child.width, child.height),
                        };
                        let target = self.pool.take_working(self.device, w, h, self.precision);
                        // What the render reported: a render that failed a
                        // layer, met something unsupported, or waits for
                        // fallback pixels is not given to a second use.
                        let reported = (
                            self.failures.len(),
                            self.unsupported.len(),
                            self.fallback_pending.len(),
                            self.effects.fallback.pending.len(),
                        );
                        let inner = if accumulate {
                            self.render_accumulation(encoder, child, child_region, &target);
                            Vec::new()
                        } else {
                            self.render_comp(encoder, child, child_region, &target)
                        };
                        let revision = self.pyramids.changed();
                        if !accumulate
                            && !self.depth_id
                            && !group
                            && self.twins.iter().any(|(_, first)| *first == address)
                            && reported
                                == (
                                    self.failures.len(),
                                    self.unsupported.len(),
                                    self.fallback_pending.len(),
                                    self.effects.fallback.pending.len(),
                                )
                        {
                            self.comps.push(RenderedComp {
                                first: address,
                                revision,
                                texture: target.texture.clone(),
                                view: target.view.clone(),
                            });
                        }
                        r.view = Some(target.view.clone());
                        r.transient_source = self.pool.playback_retention();
                        self.prepare_level2(encoder, r, &target.texture, Some(revision));
                        r.from_fbo = true;
                        // The depth and id surface sees 3D inside the
                        // composition: its own surface's depth (GL row
                        // order, like the color) stands in for a 3D
                        // layer's depth texture.
                        if self.depth_id && inner.iter().any(|d| d.depth.is_some()) {
                            let ids = self.pool.take(
                                self.device,
                                w,
                                h,
                                wgpu::TextureFormat::Rgba16Float,
                                wgpu::TextureUsages::RENDER_ATTACHMENT
                                    | wgpu::TextureUsages::TEXTURE_BINDING,
                            );
                            self.render_ids(
                                encoder,
                                &inner,
                                child_region,
                                (child.width, child.height),
                                &ids,
                            );
                            r.depth = Some(ids.view.clone());
                            self.taken.push(ids);
                        }
                        place_group_region(r, child_region);
                        if cache_group
                            && reported
                                == (
                                    self.failures.len(),
                                    self.unsupported.len(),
                                    self.fallback_pending.len(),
                                    self.effects.fallback.pending.len(),
                                )
                            && self.groups.as_deref_mut().is_some_and(|cache| {
                                cache.keep(child, child_region, &target, revision, |key| {
                                    self.shaders.can_reuse_pixels(key, &self.effects.watchdog)
                                })
                            })
                        {
                            return;
                        }
                        // A group pass is read only by the pass drawing this
                        // draw (never shared as a twin, `comp_twins`): that
                        // pass gives it back (`resolve_draws_owned`). A
                        // nested composition may be a later twin's source,
                        // and an accumulation keeps today's lifetime.
                        if self.recycle && group && !accumulate {
                            self.drawn.push(target);
                        } else {
                            self.taken.push(target);
                        }
                    }
                    Source::Image {
                        path,
                        interpret,
                        ahead,
                        card_when_unreadable,
                        sequence_size,
                        ..
                    } => {
                        let edge = self.media.preview_media.then(|| r.source_edge()).flatten();
                        // The next files of a playing sequence start decoding
                        // on workers before this one is read.
                        for next in ahead.iter() {
                            self.media.prepare_image(next, edge, interpret.as_ref());
                        }
                        // A sequence's file is read between two fresh looks
                        // at it: a file that changed while it was read (a
                        // renderer writing it now) is not drawn, and what was
                        // read of it is dropped. A delivered frame reads it
                        // again (a few times); a viewer draws the frame again,
                        // and after a few such reads in a row shows its card
                        // until the file changes again.
                        let member = sequence_size.is_some();
                        let attempts = if member && !*card_when_unreadable {
                            3
                        } else {
                            1
                        };
                        let mut read = None;
                        for attempt in 0..attempts {
                            let before = member.then(|| crate::media::stat_stamp(path));
                            #[cfg(test)]
                            crate::media::DURING_READ.with(|hook| {
                                if let Some(hook) = hook.borrow_mut().as_mut() {
                                    hook(path);
                                }
                            });
                            let result = self.media.image_scaled(
                                self.device,
                                self.queue,
                                self.pipelines,
                                encoder,
                                path,
                                self.working,
                                self.precision,
                                interpret.as_ref(),
                                edge,
                            );
                            let changed = member && before != Some(crate::media::stat_stamp(path));
                            if !changed {
                                read = Some(result);
                                break;
                            }
                            self.media.forget_still(path);
                            if attempt + 1 < attempts {
                                std::thread::sleep(std::time::Duration::from_millis(50));
                            }
                        }
                        let unstable = if member {
                            self.media.unstable_read(path, read.is_none())
                        } else {
                            0
                        };
                        let file = || path.file_name().unwrap_or_default().to_string_lossy();
                        match read {
                            // It kept changing while it was read.
                            None if *card_when_unreadable => {
                                if unstable >= 3 {
                                    crate::media::note_decode_failed(path);
                                }
                                self.media.unreadable_found();
                            }
                            None => self.fail(
                                plan,
                                draw,
                                MediaFailure::Failed(format!(
                                    "{} changed while it was read; render it again once it is written",
                                    file()
                                )),
                            ),
                            Some(Ok(t)) => {
                                // A sequence's file of another size, found as
                                // it is read: never drawn stretched.
                                let other = sequence_size.and_then(|(sw, sh)| {
                                    crate::media::still_size(path)
                                        .filter(|&(w, h)| (w as u32, h as u32) != (sw, sh))
                                        .map(|size| (size, (f64::from(sw), f64::from(sh))))
                                });
                                match other {
                                    None => {
                                        r.view = Some(t.view.clone());
                                        r.opaque = self.media.opaque(&t.texture);
                                        self.prepare_level2(encoder, r, &t.texture, Some(0));
                                    }
                                    Some(_) if *card_when_unreadable => {
                                        self.media.unreadable_found();
                                    }
                                    Some((size, sequence)) => {
                                        let message = crate::plan::other_size_message(
                                            None, size, sequence, &file(),
                                        );
                                        self.fail(plan, draw, MediaFailure::Failed(message));
                                    }
                                }
                            }
                            // Found unreadable now (its facts may have been
                            // read before, from a whole file): the frame is
                            // drawn again, with the file's card.
                            Some(Err(_)) if *card_when_unreadable => {
                                crate::media::note_decode_failed(path);
                                self.media.unreadable_found();
                            }
                            // A sequence's file that is there but does not
                            // read: named by its file and why (reading it
                            // again tells access from damage).
                            Some(Err(MediaFailure::Failed(reason))) if member => self.fail(
                                plan,
                                draw,
                                MediaFailure::Failed(
                                    crate::UnreadFrame {
                                        file: path.to_path_buf(),
                                        seconds: None,
                                        cause: crate::ReadCause::of_file(path),
                                        reason,
                                    }
                                    .message(),
                                ),
                            ),
                            Some(Err(e)) => self.fail(plan, draw, e),
                        }
                    }
                    Source::Video {
                        sequence,
                        path,
                        time,
                        interpret,
                        composition_rate,
                        ..
                    } => {
                        self.media.draw_density = if self.media.preview_video {
                            source_density(
                                &r.matrix,
                                r.uv,
                                r.plane.as_ref(),
                                Some((plan.width, plan.height)),
                            )
                        } else {
                            None
                        };
                        match self.media.video(
                            self.device,
                            self.queue,
                            self.pipelines,
                            encoder,
                            path,
                            instance_of(&draw.layer),
                            *time,
                            self.export,
                            self.working,
                            self.precision,
                            interpret.as_ref(),
                            *composition_rate,
                            *sequence,
                        ) {
                            Ok(Some(t)) => {
                                r.view = Some(t.view.clone());
                                let revision = self.media.texture_revision(&t.texture);
                                r.opaque = self.media.opaque(&t.texture);
                                self.prepare_level2(encoder, r, &t.texture, revision);
                            }
                            Ok(None) => {}
                            Err(e) => self.fail(plan, draw, e),
                        }
                    }
                    Source::Vector(v) => {
                        match self.vector.resolve_in(
                            self.device,
                            self.queue,
                            encoder,
                            v,
                            self.precision,
                        ) {
                            Ok(view) => {
                                // Level 2 content on a plane is resampled
                                // (`crate::space25d::local`).
                                self.prepare_level2(encoder, r, view.texture(), None);
                                r.view = Some(view);
                            }
                            Err(message) => self.fail(plan, draw, MediaFailure::Failed(message)),
                        }
                    }
                    Source::Text(text) => {
                        r.transient_source = self.pool.playback_retention();
                        self.prepare_text(text);
                        match self.text.render(
                            self.device,
                            self.queue,
                            encoder,
                            self.pool,
                            &mut self.taken,
                            text,
                            self.precision,
                            self.working,
                        ) {
                            Ok(view) => {
                                self.prepare_level2(encoder, r, view.texture(), None);
                                r.view = Some(view);
                            }
                            Err(message) => self.fail(plan, draw, MediaFailure::Failed(message)),
                        }
                    }
                    Source::Compat(compat) => {
                        // A canvas's backing store: premultiplied E values,
                        // top row first, like a text raster (linear light
                        // decodes them).
                        r.view = Some(self.binds.compat_view(
                            self.device,
                            self.queue,
                            &compat.0,
                            self.precision,
                        ));
                        r.encoded = true;
                    }
                    Source::Shader(shader) => match self.shader_source(encoder, shader) {
                        Ok((target, pooled)) => {
                            r.transient_source = true;
                            // Legacy programs evaluate their authored formula in E.
                            // Decode the texels before linear-light reconstruction.
                            if self.working == WorkingEncoding::LinearLight && r.level2.is_some() {
                                let linear = self.decode_sampled_source(encoder, &target);
                                self.prepare_level2(encoder, r, &linear.texture, None);
                                r.view = Some(linear.view.clone());
                            } else {
                                self.prepare_level2(encoder, r, &target.texture, None);
                                r.view = Some(target.view.clone());
                                r.encoded = true;
                            }
                            r.from_fbo = true;
                            // Cached and fallback targets have their own owners.
                            if pooled {
                                static EARLY: std::sync::OnceLock<bool> =
                                    std::sync::OnceLock::new();
                                let early = EARLY.get_or_init(|| {
                                    std::env::var_os("PM_SHADER_EARLY_RECYCLE")
                                        .is_none_or(|v| v != "0")
                                });
                                if self.recycle && *early {
                                    self.drawn.push(target);
                                } else {
                                    self.taken.push(target);
                                }
                            }
                        }
                        // Turned off by the watchdog: nothing drawn; its
                        // report names the layer.
                        Err(crate::shader_layers::exec::Missed::Disabled) => {}
                        // Held by the hang guard: the frame is not presented.
                        Err(crate::shader_layers::exec::Missed::Held) => {}
                        Err(crate::shader_layers::exec::Missed::NeedsFallback(feature)) => {
                            self.fail(plan, draw, MediaFailure::Unsupported(feature))
                        }
                        Err(crate::shader_layers::exec::Missed::Pending(request)) => {
                            self.effects.fallback.blocked = true;
                            if !self.fallback_pending.iter().any(|p| p.key == request.key) {
                                self.fallback_pending.push(request);
                            }
                        }
                    },
                    Source::Object3d(object) => {
                        r.transient_source = self.pool.playback_retention();
                        self.scene3d
                            .prepare_svg_maps(self.device, self.queue, encoder, object);
                        let (device, queue, pipelines) = (self.device, self.queue, self.pipelines);
                        let media = &mut *self.media;
                        self.scene3d.prepare_image_maps(
                            device,
                            encoder,
                            object,
                            &mut |encoder, path, srgb| {
                                crate::scene3d::textures::still_map(
                                    media, device, queue, pipelines, encoder, path, srgb,
                                )
                            },
                        );
                        match self.scene3d.render_at_precision(
                            self.device,
                            self.queue,
                            encoder,
                            self.pool,
                            object,
                            self.depth_id,
                            self.precision,
                        ) {
                            Ok(out) => {
                                // The pass renders in GL row order.
                                match out.color_space {
                                    crate::scene3d::OutputColor3d::Encoded => {
                                        if self.working == WorkingEncoding::LinearLight
                                            && r.level2.is_some()
                                        {
                                            let linear =
                                                self.decode_sampled_source(encoder, &out.color);
                                            self.prepare_level2(encoder, r, &linear.texture, None);
                                            r.view = Some(linear.view.clone());
                                        } else {
                                            self.prepare_level2(
                                                encoder,
                                                r,
                                                &out.color.texture,
                                                None,
                                            );
                                            r.view = Some(out.color.view.clone());
                                            r.encoded = true;
                                        }
                                    }
                                    crate::scene3d::OutputColor3d::LinearScene {
                                        exposure,
                                        background,
                                        weighted,
                                    } => {
                                        if r.level2.is_some() {
                                            let converted = self.scene_output(
                                                encoder, &out.color, exposure, background, weighted,
                                            );
                                            self.prepare_level2(
                                                encoder,
                                                r,
                                                &converted.texture,
                                                None,
                                            );
                                            r.view = Some(converted.view.clone());
                                        } else {
                                            r.view = Some(out.color.view.clone());
                                            r.scene = Some((exposure, background, weighted));
                                        }
                                    }
                                }
                                r.from_fbo = true;
                                r.depth = out.depth.as_ref().map(|d| d.view.clone());
                                self.taken.push(out.color);
                                if let Some(d) = out.depth {
                                    self.taken.push(d);
                                }
                            }
                            Err(crate::scene3d::Error3d::Unsupported(feature)) => {
                                self.fail(plan, draw, MediaFailure::Unsupported(feature))
                            }
                            Err(crate::scene3d::Error3d::Failed(message)) => {
                                self.fail(plan, draw, MediaFailure::Failed(message))
                            }
                        }
                    }
                }
            }
        }
    }

    /// The source and optional mip pyramid a raster draw samples (`crate::sampling`).
    fn prepare_level2(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        r: &mut Resolved,
        texture: &wgpu::Texture,
        revision: Option<u64>,
    ) {
        if let Some(sampling) = r.level2 {
            let levels = r.mip_levels(texture, sampling);
            let view = r.view.as_ref().filter(|v| v.texture() == texture);
            let mut transient = crate::sampling::gpu::PyramidCache::new();
            // Playback's shared cache sheds transient source views at the
            // next frame boundary. Their separately allocated tails can
            // then be reused, even when the source target was recycled.
            let cache = if !r.transient_source
                || (self.pool.playback_retention() && texture.mip_level_count() == 1)
            {
                &mut *self.pyramids
            } else {
                &mut transient
            };
            r.pyramid = Some(self.pipelines.resample.pyramid_for(
                self.device,
                encoder,
                texture,
                view,
                levels,
                revision,
                cache,
            ));
        }
    }

    /// Renders `plan` into `target` (the region's size when `region` is set).
    pub fn render_comp(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        plan: &CompPlan,
        region: Option<Region>,
        target: &Target,
    ) -> Vec<Resolved> {
        if crate::composite::has_nodes(plan) {
            return self
                .render_comp_nodes(encoder, plan, region, target, None)
                .0;
        }
        self.render_comp_with(encoder, plan, region, target, PassBlend::Over)
    }

    /// Motion-blur samples (`crate::motion`) accumulated additively
    /// (`drawSample(true)`: `ONE, ONE`) into a cleared target, in a pass for
    /// every sample that renders targets of its own (nested compositions,
    /// group passes) and those after it that do not: its targets go back to
    /// the pool once that pass is recorded, so a blurred precomp holds one
    /// sample's at a time, as today's `free(sample)`. Only a composition that
    /// a later sample draws unchanged stays until then.
    pub fn render_accumulation(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        plan: &CompPlan,
        region: Option<Region>,
        target: &Target,
    ) {
        if plan.draws.is_empty() {
            self.render_draws(
                encoder,
                plan,
                &[],
                region,
                target,
                PassBlend::Additive,
                true,
            );
            return;
        }
        // The last sample drawing each shared composition again.
        let mut last_use = std::collections::HashMap::new();
        if !self.twins.is_empty() {
            for (i, draw) in plan.draws.iter().enumerate() {
                nested_comps(std::slice::from_ref(draw), &mut |comp| {
                    let address = plan_address(comp);
                    let twin = self.twins.iter().find(|(later, _)| *later == address);
                    if let Some((_, first)) = twin {
                        last_use.insert(*first, i);
                    }
                    // A twin draws the first one's target, not its own layers.
                    twin.is_none()
                });
            }
        }
        let outer_comps = self.comps.len();
        let mut held: Vec<Target> = Vec::new();
        let mut start = 0;
        while start < plan.draws.len() {
            // A frame drawn in slices gives way between samples.
            let more = plan.draws[start + 1..]
                .iter()
                .take_while(|d| self.effects.slices.is_none() && self.draws_what_is_there(d))
                .count();
            let last_drawn = start + more;
            let mark = self.taken.len();
            self.render_draws(
                encoder,
                plan,
                &plan.draws[start..=last_drawn],
                region,
                target,
                PassBlend::Additive,
                start == 0,
            );
            start = last_drawn + 1;
            // A composition a later sample draws again keeps its target;
            // the pool hands out all the others again, so they are no longer
            // there to share.
            let mut at = 0;
            self.comps.retain(|c| {
                at += 1;
                at <= outer_comps
                    || last_use
                        .get(&c.first)
                        .is_some_and(|last| *last > last_drawn)
            });
            held.extend(self.taken.drain(mark..));
            let (kept, done): (Vec<_>, Vec<_>) = held.drain(..).partition(|t| {
                self.comps[outer_comps..]
                    .iter()
                    .any(|c| c.texture == t.texture)
            });
            held = kept;
            self.give_back(done);
        }
    }

    /// Gives back what one sample took.
    fn give_back(&mut self, done: Vec<Target>) {
        for t in done {
            // Kept for the next sample past the free budget, which
            // would destroy a full-frame target as soon as it is given.
            if self.recycle {
                self.pool.recycle(t);
            } else {
                self.pool.give(t);
            }
        }
    }

    /// Draws those pictures of a level's Studio layers ahead that only fit over
    /// one another when they are made together, and keeps them for their turn
    /// ([`Self::exposed`]): the parts that layers have of one exposure, every
    /// moment traced once, and a sky drawn over what stands before it.
    pub(crate) fn expose_shares(&mut self, encoder: &mut wgpu::CommandEncoder, plan: &CompPlan) {
        use crate::scene3d::{exposure, provider::Picture};
        if self.depth_id {
            return;
        }
        let Some(level) = exposure::level(&plan.draws) else {
            return;
        };
        let moments = level.moments();
        if moments.is_none() && !level.effects {
            return;
        }
        let layers = moments.as_ref().map_or(&level.layers, |moments| &moments[0]);
        let Some(objects) = layers.iter().map(exposure::traced).collect::<Option<Vec<_>>>() else {
            return;
        };
        let names: Vec<Vec<&str>> = level
            .pictures
            .iter()
            .map(|(_, _, held)| objects[held.clone()].iter().map(|o| o.layer.as_str()).collect())
            .collect();
        let Some(kinds) =
            self.scene3d.studio_pictures(self.device, self.queue, &names, moments.is_some(), &objects[0].kind)
        else {
            return;
        };
        let sky = kinds.iter().position(|kind| *kind == Picture::Sky && level.effects);
        let moments = moments.filter(|_| kinds.contains(&Picture::Divided)).unwrap_or_default();
        if moments.is_empty() && sky.is_none() {
            return;
        }
        let shell = &CompPlan {
            composition: plan.composition.clone(),
            group: true,
            width: plan.width,
            height: plan.height,
            background: crate::plan::Background::Transparent,
            draws: Vec::new(),
            view: plan.view,
        };
        let draws_of = |at: usize| exposure::picture(&plan.draws, level.pictures[at].0, level.pictures[at].1);
        let mut parts: Vec<Option<Target>> = vec![None; kinds.len()];
        let reported = (self.failures.len(), self.unsupported.len());
        for (moment, layers) in moments.iter().enumerate() {
            let mark = self.taken.len();
            for ((kind, (_, _, held)), part) in kinds.iter().zip(&level.pictures).zip(&mut parts) {
                if *kind == Picture::Divided {
                    let part = part.get_or_insert_with(|| self.take_full(shell));
                    self.render_draws(encoder, shell, &layers[held.clone()], None, part, PassBlend::Additive, moment == 0);
                }
            }
            let done = self.taken.drain(mark..).collect();
            self.give_back(done);
        }
        if let Some(sky) = sky {
            for (at, part) in parts.iter_mut().enumerate().take(sky) {
                *part = Some(self.draw_full(encoder, shell, draws_of(at)));
            }
            self.scene3d.show_whole_sky(true);
            let whole = self.draw_full(encoder, shell, draws_of(sky));
            self.scene3d.show_whole_sky(false);
            let before: Vec<_> = parts[..sky].iter().flatten().map(|t| self.full_picture(&draws_of(sky)[0], t)).collect();
            let stand = self.take_full(shell);
            self.draw_pass(encoder, shell, &before, None, &stand, true);
            let seen = self.take_full(shell);
            self.cut(encoder, &whole, &stand, &seen);
            self.release(whole);
            self.release(stand);
            parts[sky] = Some(seen);
        }
        // Each layer then reports for itself.
        if reported != (self.failures.len(), self.unsupported.len()) {
            self.failures.truncate(reported.0);
            self.unsupported.truncate(reported.1);
            for part in parts.into_iter().flatten() {
                self.release(part);
            }
            return;
        }
        // From the top: each is hidden again by the parts above it.
        let mut above: Option<Target> = None;
        for at in (0..parts.len()).rev() {
            let draws = draws_of(at);
            let part = match (parts[at].take(), &above) {
                (Some(part), _) => part,
                (None, None) => continue,
                (None, Some(_)) => self.draw_full(encoder, shell, draws),
            };
            let target = match &above {
                None => part.clone(),
                Some(above) => {
                    let target = self.take_full(shell);
                    self.uncover(encoder, &part, above, &target);
                    target
                }
            };
            self.exposed.push(ExposedPicture {
                first: std::ptr::from_ref(&draws[0]) as usize,
                covered: draws.len(),
                target,
            });
            if kinds[at] != Picture::Whole {
                let sum = match &above {
                    Some(above) if at > 0 => {
                        let sum = self.take_full(shell);
                        let added = [above, &part].map(|t| self.full_picture(&draws[0], t));
                        self.draw_pass_with(encoder, shell, &added, None, &sum, true, PassBlend::Additive);
                        sum
                    }
                    _ => part.clone(),
                };
                if let Some(old) = above.replace(sum) {
                    self.release_unexposed(old);
                }
            }
            if above.as_ref().is_none_or(|t| t.texture != part.texture) {
                self.release_unexposed(part);
            }
        }
        if let Some(above) = above {
            self.release_unexposed(above);
        }
    }

    fn take_full(&mut self, plan: &CompPlan) -> Target {
        self.pool.take_working(self.device, plan.width, plan.height, self.precision)
    }

    /// `draws` alone, over the whole frame.
    fn draw_full(&mut self, encoder: &mut wgpu::CommandEncoder, shell: &CompPlan, draws: &[Draw]) -> Target {
        let target = self.take_full(shell);
        self.render_draws(encoder, shell, draws, None, &target, PassBlend::Over, true);
        target
    }

    fn release_unexposed(&mut self, target: Target) {
        if self.exposed.iter().all(|p| p.target.texture != target.texture) {
            self.release(target);
        }
    }

    /// A target of the whole frame, drawn as `draw` is.
    fn full_picture(&self, draw: &Draw, target: &Target) -> Resolved {
        Resolved {
            transient_source: self.pool.playback_retention(),
            sample_bounds: None,
            matrix: draw.matrix,
            view: Some(target.view.clone()),
            depth: None,
            alpha: 1.0,
            opaque: false,
            solid: None,
            from_fbo: true,
            encoded: false,
            scene: None,
            uv: [0.0, 0.0, 1.0, 1.0],
            layer: draw.layer.clone(),
            plane: None,
            level2: None,
            pyramid: None,
        }
    }

    /// Makes the glyphs `text` misses together with those of the text drawn
    /// after it this frame (what is drawn before it was, or its picture was
    /// kept), a bounded number at a time.
    fn prepare_text(&mut self, text: &crate::text::TextPlan) {
        let made = |t: &crate::text::TextPlan| {
            self.text.is_prepared(t) || self.text.keeps(t, self.precision, self.working)
        };
        if made(text) {
            return;
        }
        let Some(at) = self.texts.iter().position(|t| t.key == text.key) else {
            return;
        };
        let mut items = 0;
        let mut batch = Vec::new();
        for &next in self.texts[at..].iter().filter(|t| !made(t)) {
            items += next.scene.items.len();
            if items > TEXT_BATCH_ITEMS && !batch.is_empty() {
                break;
            }
            batch.push(next);
        }
        self.text.prepare(&batch);
    }

    /// Whether a motion-blur sample renders no target of its own. Solids,
    /// stills, video frames and vectors take none from the pool; text and a
    /// composition do unless the one an earlier sample drew was kept (large
    /// text and the depth and id surface's compositions are not).
    fn draws_what_is_there(&self, sample: &Draw) -> bool {
        let content = match &sample.content {
            Content::Placed(placed) => &placed.content,
            content => content,
        };
        match content {
            Content::Solid(_) => true,
            Content::Texture { source, .. } => match source {
                Source::Image { .. } | Source::Video { .. } | Source::Vector(_) => true,
                Source::Text(text) => self.text.keeps(text, self.precision, self.working),
                Source::Comp(comp) => {
                    let address = plan_address(comp);
                    self.twins.iter().any(|(later, first)| {
                        *later == address && self.comps.iter().any(|c| c.first == *first)
                    })
                }
                _ => false,
            },
            _ => false,
        }
    }

    /// [`Self::render_comp`] of a plan without compositing nodes, with the
    /// pass's blending.
    pub fn render_comp_with(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        plan: &CompPlan,
        region: Option<Region>,
        target: &Target,
        blend: PassBlend,
    ) -> Vec<Resolved> {
        self.render_draws(encoder, plan, &plan.draws, region, target, blend, true)
    }

    /// Resolves `draws` of `plan` and records them into `target` in one
    /// pass: cleared to the plan's background first (`clear`), or drawn
    /// over what it holds.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn render_draws(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        plan: &CompPlan,
        draws: &[Draw],
        region: Option<Region>,
        target: &Target,
        blend: PassBlend,
        clear: bool,
    ) -> Vec<Resolved> {
        let over = matches!(blend, PassBlend::Over);
        let (resolved, owned) = self.resolve_draws_owned(encoder, plan, draws, region, over);
        self.draw_pass_with(encoder, plan, &resolved, region, target, clear, blend);
        // The pass that reads the group passes is recorded.
        for t in owned {
            self.release(t);
        }
        resolved
    }

    /// Records one render pass of `resolved` into `target`: cleared to the
    /// plan's background first when `clear`, else drawn over its contents.
    pub(crate) fn draw_pass(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        plan: &CompPlan,
        resolved: &[Resolved],
        region: Option<Region>,
        target: &Target,
        clear: bool,
    ) {
        self.draw_pass_with(
            encoder,
            plan,
            resolved,
            region,
            target,
            clear,
            PassBlend::Over,
        );
    }

    /// [`Self::draw_pass`] with the pass's blending.
    #[allow(clippy::too_many_arguments)]
    fn draw_pass_with(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        plan: &CompPlan,
        resolved: &[Resolved],
        region: Option<Region>,
        target: &Target,
        clear: bool,
        blend: PassBlend,
    ) {
        let (ox, oy) = region.map_or((0.0, 0.0), |g| (f64::from(g.x), f64::from(g.y)));
        let (th, format) = (target.height(), target.format());
        // Draws keep full-frame coordinates; a region of interest moves the
        // viewport instead (`region_viewport`), so the rasterizer sees the
        // same vertex positions as in the full frame and every pixel of the
        // region equals the full frame's.
        let (fw, fh) = (plan.width, plan.height);
        // Level 2 draws: the content polygon, its bounds, and the
        // resampler's bind group (`crate::sampling`).
        let mut sample_uniforms = Vec::new();
        let level2: Vec<Option<usize>> = resolved
            .iter()
            .map(|r| {
                let (Some(sampling), Some(pyramid)) = (r.level2, r.pyramid.as_ref()) else {
                    return None;
                };
                let matrix = r
                    .plane
                    .unwrap_or_else(|| crate::sampling::gpu::affine3(&r.matrix));
                let placement = crate::sampling::gpu::placement(matrix, r.uv)?;
                let origin = region.map_or((0, 0), |g| (g.x, g.y));
                let u = placement.uniform(
                    r.uv,
                    r.alpha,
                    r.from_fbo,
                    sampling,
                    origin,
                    target.height(),
                    (fw, fh),
                    pyramid,
                )?;
                let index = sample_uniforms.len();
                sample_uniforms.push(u);
                Some(index)
            })
            .collect();
        // Uniforms: one slot per draw plus the background quad, written
        // directly into the uniform pool without an intermediate heap copy.
        let slots = resolved.len() + 1;
        // A region's origin in the full frame's GL rows (`region_viewport`):
        // solids compute coverage from full-frame pixel positions.
        let region_origin = region.map_or([0.0, 0.0], |g| [g.x as f32, (fh - g.y - th) as f32]);
        let quad = |m: [f64; 6], uv: [f64; 4], color: [f64; 4]| QuadUniform {
            m: m3(&m),
            res: [fw as f32, fh as f32, region_origin[0], region_origin[1]],
            uv: uv.map(|v| v as f32),
            color: color.map(|v| v as f32),
            scene: [0.0; 4],
        };
        let background = quad(
            [f64::from(fw), 0.0, 0.0, f64::from(fh), 0.0, 0.0],
            [0.0, 0.0, 1.0, 1.0],
            [0.0; 4],
        );
        let working = self.working;
        let (buffer, base) = self.effects.uniforms.put_with(
            self.device,
            (slots as u64) * UNIFORM_STRIDE,
            |data| {
                data[..size_of::<QuadUniform>()].copy_from_slice(bytes_of(&background));
                for (i, r) in resolved.iter().enumerate() {
                    let at = (i + 1) * UNIFORM_STRIDE as usize;
                    if let Some(sample) = &level2[i] {
                        let raw = bytes_of(&sample_uniforms[*sample]);
                        data[at..at + raw.len()].copy_from_slice(raw);
                    } else {
                        let decode = r.encoded && working == WorkingEncoding::LinearLight;
                        let color = r.solid.unwrap_or([
                            r.alpha,
                            if r.from_fbo { 1.0 } else { 0.0 },
                            if decode { 1.0 } else { 0.0 },
                            0.0,
                        ]);
                        let mut u = quad(r.matrix, r.uv, color);
                        u.m = r.uniform_matrix();
                        if let Some(bounds) = r.sample_bounds {
                            u.scene = bounds;
                        }
                        if let Some((exposure, background, weighted)) = r.scene {
                            u.color[2] = if working == WorkingEncoding::LinearLight {
                                2.0
                            } else {
                                3.0
                            };
                            u.color[3] =
                                f32::from(background.is_some()) + 2.0 * f32::from(weighted);
                            let bg = background.unwrap_or([0.0; 3]);
                            u.scene = [bg[0], bg[1], bg[2], exposure];
                        }
                        data[at..at + size_of::<QuadUniform>()].copy_from_slice(bytes_of(&u));
                    }
                }
            },
        );
        let base = base as u32;
        let quad_bind = self
            .pipelines
            .resample
            .bind_uniform(self.device, self.binds, &buffer);
        let mut transient_binds: Option<crate::binds::BindCache> = None;
        let sample_binds: Vec<Option<wgpu::BindGroup>> = if sample_uniforms.is_empty() {
            Vec::new()
        } else {
            resolved
                .iter()
                .zip(&level2)
                .map(|(r, u)| {
                    u.as_ref().and(r.pyramid.as_ref()).map(|p| {
                        let cache = if r.transient_source {
                            transient_binds.get_or_insert_with(Default::default)
                        } else {
                            &mut *self.binds
                        };
                        self.pipelines.resample.bind(self.device, cache, p)
                    })
                })
                .collect()
        };
        let fill_bind = match &plan.background {
            Background::Gradient(g) if clear => {
                let mut u = FillUniform::default();
                for (i, (rgb, pos)) in g.stops.iter().take(8).enumerate() {
                    u.stops[i] = [rgb[0] as f32, rgb[1] as f32, rgb[2] as f32, *pos as f32];
                }
                for i in g.stops.len().min(8)..8 {
                    u.stops[i] = [0.0, 0.0, 0.0, 1.0];
                }
                u.params = [
                    g.stops.len().min(8) as f32,
                    if g.radial { 2.0 } else { 1.0 },
                    g.angle_degrees as f32,
                    th as f32,
                ];
                // `backgroundView` with a preview viewport: the gradient
                // spans the composition at today's scale, from the level's
                // output origin (its y from the top, as today's `u_view`
                // adds it to GL's bottom-up `v_st`).
                u.view = match plan.view {
                    Some(v) => [
                        (v.origin[0] + ox) as f32,
                        (v.resolution[1] - v.origin[1] - f64::from(plan.height) + oy) as f32,
                        v.resolution[0] as f32,
                        v.resolution[1] as f32,
                    ],
                    None => [ox as f32, oy as f32, plan.width as f32, plan.height as f32],
                };
                u.flags = [
                    if self.working == WorkingEncoding::LinearLight {
                        1.0
                    } else {
                        0.0
                    },
                    0.0,
                    0.0,
                    0.0,
                ];
                let (fill_buf, fill_base) = self.effects.uniforms.put_with(
                    self.device,
                    size_of::<FillUniform>() as u64,
                    |dst| dst.copy_from_slice(bytes_of(&u)),
                );
                let bind = self.binds.fill(
                    self.device,
                    &self.pipelines.fill_layout,
                    &fill_buf,
                    size_of::<FillUniform>() as u64,
                );
                Some((bind, fill_base as u32))
            }
            _ => None,
        };
        let texture_binds: Vec<Option<wgpu::BindGroup>> = resolved
            .iter()
            .map(|r| {
                r.view.as_ref().filter(|_| r.level2.is_none()).map(|view| {
                    let cache = if r.transient_source {
                        transient_binds.get_or_insert_with(Default::default)
                    } else {
                        &mut *self.binds
                    };
                    cache.texture(
                        self.device,
                        &self.pipelines.texture_layout,
                        &self.pipelines.linear,
                        view,
                    )
                })
            })
            .collect();
        let load = if clear {
            wgpu::LoadOp::Clear(match &plan.background {
                Background::Transparent => wgpu::Color::TRANSPARENT,
                Background::Solid(c) => {
                    let c = crate::composite::color::premultiplied_to_working(*c, self.working);
                    wgpu::Color {
                        r: c[0],
                        g: c[1],
                        b: c[2],
                        a: c[3],
                    }
                }
                Background::Gradient(_) => wgpu::Color::BLACK,
            })
        } else {
            wgpu::LoadOp::Load
        };
        // What the last draw over the whole target hides, and the background,
        // are not drawn.
        let area = [
            ox as u32,
            oy as u32,
            ox as u32 + target.width(),
            oy as u32 + th,
        ];
        let cover = match blend {
            PassBlend::Over => resolved.iter().rposition(|r| hides(r, area)),
            PassBlend::Additive => None,
        };
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("pm composite"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &target.view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        region_viewport(&mut pass, region, fw, fh, th);
        if let Some((fill, fill_offset)) = fill_bind.as_ref().filter(|_| cover.is_none()) {
            pass.set_pipeline(self.pipelines.background(format));
            pass.set_bind_group(0, &quad_bind, &[base]);
            pass.set_bind_group(1, fill, &[*fill_offset]);
            pass.draw(0..4, 0..1);
        }
        // Consecutive draws of one kind keep their pipeline, and a repeated
        // source keeps its group; a pipeline change rebinds the source.
        let mut bound = Bound::default();
        for (i, r) in resolved.iter().enumerate().skip(cover.unwrap_or(0)) {
            let offset = base + ((i + 1) as u64 * UNIFORM_STRIDE) as u32;
            if r.level2.is_some() && r.solid.is_none() {
                // Level 2: the resampler, or nothing when no part of the
                // content is in front of the camera and in the frame.
                if let Some(Some(bind)) = sample_binds.get(i) {
                    bound.pipeline(&mut pass, self.pipelines.resample.pipeline(format, blend));
                    pass.set_bind_group(0, &quad_bind, &[offset]);
                    bound.source(&mut pass, bind);
                    pass.draw(0..4, 0..1);
                }
            } else if r.solid.is_some() {
                bound.pipeline(
                    &mut pass,
                    if r.uv[2] == 0.0 {
                        self.pipelines.rect_with(format, blend)
                    } else {
                        self.pipelines.solid_with(format, blend)
                    },
                );
                pass.set_bind_group(0, &quad_bind, &[offset]);
                pass.draw(0..4, 0..1);
            } else if let Some(bind) = &texture_binds[i] {
                bound.pipeline(
                    &mut pass,
                    if r.scene.is_some() {
                        self.pipelines.scene_with(format, blend)
                    } else if r.sample_bounds.is_some() && matches!(blend, PassBlend::Over) {
                        self.pipelines.draw_bounded(format)
                    } else {
                        self.pipelines.draw_with(format, blend)
                    },
                );
                pass.set_bind_group(0, &quad_bind, &[offset]);
                bound.source(&mut pass, bind);
                pass.draw(0..4, 0..1);
            }
        }
        drop(pass);
    }

    /// Records the depth and id surface of the top-level draws.
    pub fn render_ids(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        resolved: &[Resolved],
        region: Option<Region>,
        full: (u32, u32),
        target: &Target,
    ) {
        let th = target.height();
        let slots = resolved.len().max(1) as u64;
        let (buffer, base) = self.effects.uniforms.put_with(
            self.device,
            slots * UNIFORM_STRIDE,
            |data| {
                for (i, r) in resolved.iter().enumerate() {
                    let id = i as u32;
                    let alpha = r.solid.map_or(r.alpha, |c| c[3]);
                    let u = QuadUniform {
                        m: r.uniform_matrix(),
                        res: [full.0 as f32, full.1 as f32, 0.0, 0.0],
                        uv: r.uv.map(|v| v as f32),
                        color: [
                            alpha as f32,
                            (id & 0x7ff) as f32,
                            (id >> 11) as f32,
                            if r.from_fbo { 1.0 } else { 0.0 },
                        ],
                        scene: [0.0; 4],
                    };
                    let at = i * UNIFORM_STRIDE as usize;
                    data[at..at + size_of::<QuadUniform>()].copy_from_slice(bytes_of(&u));
                }
            },
        );
        let base = base as u32;
        let quad_bind = self.binds.quads(
            self.device,
            &self.pipelines.quad_layout,
            &buffer,
            DRAW_UNIFORM_SIZE,
        );
        let mut transient_binds: Option<crate::binds::BindCache> = None;
        let binds: Vec<(Option<wgpu::BindGroup>, Option<wgpu::BindGroup>)> = resolved
            .iter()
            .map(|r| {
                let tex = r.view.as_ref().map(|view| {
                    let cache = if r.transient_source {
                        transient_binds.get_or_insert_with(Default::default)
                    } else {
                        &mut *self.binds
                    };
                    cache.texture(
                        self.device,
                        &self.pipelines.texture_layout,
                        &self.pipelines.linear,
                        view,
                    )
                });
                let depth = r.depth.as_ref().map(|view| {
                    self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("pm id depth"),
                        layout: &self.pipelines.depth_layout,
                        entries: &[wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(view),
                        }],
                    })
                });
                (tex, depth)
            })
            .collect();
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("pm depth and id"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &target.view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color {
                        r: f64::INFINITY,
                        g: 0.0,
                        b: 0.0,
                        a: 0.0,
                    }),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        region_viewport(&mut pass, region, full.0, full.1, th);
        for (i, r) in resolved.iter().enumerate() {
            let offset = base + (i as u64 * UNIFORM_STRIDE) as u32;
            match (&binds[i], r.solid) {
                (_, Some(_)) => {
                    pass.set_pipeline(self.pipelines.id_solid());
                    pass.set_bind_group(0, &quad_bind, &[offset]);
                    pass.draw(0..4, 0..1);
                }
                ((Some(tex), Some(depth)), None) => {
                    pass.set_pipeline(self.pipelines.id_3d());
                    pass.set_bind_group(0, &quad_bind, &[offset]);
                    pass.set_bind_group(1, tex, &[]);
                    pass.set_bind_group(2, depth, &[]);
                    pass.draw(0..4, 0..1);
                }
                ((Some(tex), None), None) => {
                    pass.set_pipeline(self.pipelines.id_draw());
                    pass.set_bind_group(0, &quad_bind, &[offset]);
                    pass.set_bind_group(1, tex, &[]);
                    pass.draw(0..4, 0..1);
                }
                _ => {}
            }
        }
    }

    /// Copies `source` (GL row order) into `target` top-down, exactly.
    pub fn flip(&mut self, encoder: &mut wgpu::CommandEncoder, source: &Target, target: &Target) {
        let (w, h) = (target.width(), target.height());
        let u = QuadUniform {
            m: m3(&[f64::from(w), 0.0, 0.0, f64::from(h), 0.0, 0.0]),
            res: [w as f32, h as f32, 0.0, 0.0],
            uv: [0.0, 0.0, 1.0, 1.0],
            color: [0.0; 4],
            scene: [0.0; 4],
        };
        // The flip entries never read the scene-output fields.
        let (buffer, base) = self.effects.uniforms.put(
            self.device,
            &bytes_of(&u)[..std::mem::offset_of!(QuadUniform, scene)],
        );
        let quad = self.binds.quads(
            self.device,
            &self.pipelines.quad_layout,
            &buffer,
            DRAW_UNIFORM_SIZE,
        );
        let mut transient = crate::binds::BindCache::default();
        let cache = if self.pool.playback_retention() {
            &mut transient
        } else {
            &mut *self.binds
        };
        let tex = cache.texture(
            self.device,
            &self.pipelines.texture_layout,
            &self.pipelines.linear,
            &source.view,
        );
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("pm flip"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &target.view,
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
        pass.set_pipeline(self.pipelines.flip(target.format()));
        pass.set_bind_group(0, &quad, &[base as u32]);
        pass.set_bind_group(1, &tex, &[]);
        pass.draw(0..4, 0..1);
    }
}

/// The coverage scenes `content` resolves through the vector cache.
fn vector_scenes<'c>(content: &'c Content, out: &mut Vec<&'c crate::vector::VectorSource>) {
    match content {
        Content::Texture {
            source: Source::Vector(v),
            ..
        } if matches!(**v, crate::vector::VectorSource::Scene { .. }) => out.push(v.as_ref()),
        Content::Placed(p) => vector_scenes(&p.content, out),
        _ => {}
    }
}

#[cfg(test)]
mod uniform_pool_tests {
    use super::*;

    fn read(gpu: &pm_gpu::Gpu, buffer: &wgpu::Buffer, at: u64, len: u64) -> Vec<u8> {
        let back = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: len,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        encoder.copy_buffer_to_buffer(buffer, at, &back, 0, len);
        gpu.queue.submit([encoder.finish()]);
        back.slice(..).map_async(wgpu::MapMode::Read, |_| {});
        let _ = gpu.device.poll(wgpu::PollType::wait_indefinitely());
        back.slice(..).get_mapped_range().unwrap().to_vec()
    }

    #[test]
    fn uniforms_reach_the_gpu_at_each_flush_and_a_frame_reuses_its_chunk() {
        let gpu = pm_gpu::Gpu::new("uniform pool test").unwrap();
        let mut pool = UniformPool::default();
        let mut buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 4,
            usage: wgpu::BufferUsages::UNIFORM,
            mapped_at_creation: false,
        });
        for frame in 0..3u8 {
            pool.reset();
            // 600 bytes take a 1024-byte chunk with room after them.
            let (a, at_a) = pool.put(&gpu.device, &[frame + 1; 600]);
            // A mid-frame submit flushes what the frame has drawn so far.
            pool.flush(&gpu.queue);
            assert_eq!(read(&gpu, &a, at_a, 600), vec![frame + 1; 600]);
            let (b, at_b) = pool.put(&gpu.device, &[frame + 100; 32]);
            assert_eq!(b, a, "passes share the frame's chunk");
            assert_eq!(at_b, at_a + 600u64.next_multiple_of(UNIFORM_STRIDE));
            pool.flush(&gpu.queue);
            assert_eq!(read(&gpu, &b, at_b, 32), vec![frame + 100; 32]);
            assert_eq!(read(&gpu, &a, at_a, 600), vec![frame + 1; 600]);
            if frame > 0 {
                assert_eq!(a, buffer, "the next frame reuses the chunk");
            }
            buffer = a;
        }
    }
}

#[cfg(test)]
mod sequence_read_tests {
    use crate::{MapResolver, RenderRequest, Renderer};
    use pm_protocol::color::Precision;
    use pm_protocol::common::{Size, Ticks};
    use std::path::{Path, PathBuf};

    /// A 16×16 grey BMP of level `v`, written as a renderer does (a new
    /// file renamed over the old one).
    fn render(path: &Path, v: u8) {
        let (w, h) = (16u32, 16u32);
        let mut b = Vec::new();
        b.extend_from_slice(b"BM");
        b.extend_from_slice(&(54 + w * h * 3).to_le_bytes());
        b.extend_from_slice(&[0; 4]);
        b.extend_from_slice(&54u32.to_le_bytes());
        b.extend_from_slice(&40u32.to_le_bytes());
        b.extend_from_slice(&(w as i32).to_le_bytes());
        b.extend_from_slice(&(h as i32).to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&24u16.to_le_bytes());
        b.extend_from_slice(&[0; 24]);
        b.extend(std::iter::repeat_n(v, (w * h * 3) as usize));
        let staged = path.with_extension("tmp");
        std::fs::write(&staged, b).unwrap();
        std::fs::rename(staged, path).unwrap();
    }

    struct Sequence {
        _dir: tempfile::TempDir,
        frames: Vec<PathBuf>,
        document: pm_model::Document,
        resolver: MapResolver,
    }

    /// Three frames (levels 40, 80, 120) at 30 fps, drawn over a 16×16
    /// composition with no background.
    fn sequence() -> Sequence {
        // The card names its file: as every renderer with fonts does.
        #[cfg(target_os = "linux")]
        crate::text::host::install_svg_fonts();
        let dir = tempfile::tempdir().unwrap();
        let frames: Vec<PathBuf> = (1..=3)
            .map(|n| dir.path().join(format!("shot.{n:04}.bmp")))
            .collect();
        for (n, frame) in frames.iter().enumerate() {
            render(frame, 40 * (n as u8 + 1));
        }
        let manifest = pm_media::image::sequence::Manifest {
            powermove_image_sequence: 1,
            dir: dir.path().to_owned(),
            prefix: "shot.".into(),
            suffix: ".bmp".into(),
            padding: 4,
            first: 1,
            last: 3,
            rate: [30, 1],
        };
        let retained = dir.path().join("retained");
        std::fs::write(&retained, manifest.to_bytes()).unwrap();
        let ch = |v: f64| format!(r#"{{"v":{v},"kf":[],"expr":null}}"#);
        let transform = [
            ("position.x", 8.),
            ("position.y", 8.),
            ("anchor.x", 0.),
            ("anchor.y", 0.),
            ("scale.x", 100.),
            ("scale.y", 100.),
            ("rotation", 0.),
            ("opacity", 100.),
        ]
        .map(|(k, v)| format!(r#""{k}":{}"#, ch(v)))
        .join(",");
        let project = format!(
            r##"{{"id":"P","name":"P","compId":"C","compName":"C","w":16,"h":16,"fps":30,"dur":1,"bg":"#000000",
            "backgroundFill":{{"type":"none","angle":0,"stops":[{{"id":"s1","color":"#000000","position":0}}]}},
            "layers":[{{"id":"s","type":"video","name":"shot","from":0,"dur":1,"on":true,"solo":false,"mblur":false,
              "p":{{{transform}}},"fx":[],"masks":[],"d":{{"asset":"clip","fit":"stretch","w":16,"h":16}}}}],
            "comps":{{}},"assets":{{"clip":{{"id":"clip","type":"video","name":"shot","w":16,"h":16,"dur":0.1,
              "fps":30,"imageSequence":{{"fps":30,"frames":3,"first":1,"last":3}}}}}},
            "markers":[],"work":[0,1],"params":{{}}}}"##
        );
        let document = pm_model::Document::new(
            Some(pm_model::canonical::canonical_project(
                pm_model::json::parse(&project).unwrap(),
            )),
            1,
        );
        let mut resolver = MapResolver::default();
        resolver.paths.insert("clip".into(), retained);
        Sequence {
            _dir: dir,
            frames,
            document,
            resolver,
        }
    }

    /// Frame `n`'s picture at the centre (RGBA), and its layer failures.
    fn draw(renderer: &mut Renderer, s: &Sequence, n: i64) -> ([f32; 4], Vec<String>) {
        let request = RenderRequest::at_scale(Size::new(16, 16), 1.0, Precision::Float16);
        let time = Ticks::new(n * pm_protocol::common::TICKS_PER_SECOND / 30).unwrap();
        let frame = renderer
            .render(&s.document, "C", time, &request, &s.resolver)
            .unwrap();
        let rgba = renderer.read_rgba(&frame).unwrap();
        let at = (8 * 16 + 8) * 4;
        (
            [rgba[at], rgba[at + 1], rgba[at + 2], rgba[at + 3]],
            frame.failures.iter().map(|f| f.message.clone()).collect(),
        )
    }

    fn while_read(hook: impl FnMut(&Path) + 'static) {
        crate::media::DURING_READ.with(|h| *h.borrow_mut() = Some(Box::new(hook)));
    }

    fn level(rgba: [f32; 4]) -> u8 {
        (rgba[0] * 255.0).round() as u8
    }

    /// A sequence's file written again while it is read (as a renderer
    /// writes its output) is never drawn from what was read then: an
    /// export reads it again and draws the new file; a viewer draws the
    /// frame again; a file that keeps changing shows its card in a viewer
    /// and fails an export, naming it.
    #[test]
    fn a_file_changing_while_it_is_read_is_never_drawn() {
        let s = sequence();
        // Export: the first read is spoilt by a write; the second is whole.
        let mut export = Renderer::headless().unwrap();
        let (frame, reads) = (
            s.frames[0].clone(),
            std::rc::Rc::new(std::cell::Cell::new(0)),
        );
        let counted = reads.clone();
        while_read(move |_| {
            counted.set(counted.get() + 1);
            if counted.get() == 1 {
                render(&frame, 200);
            }
        });
        let (picture, failures) = draw(&mut export, &s, 0);
        assert!(failures.is_empty(), "{failures:?}");
        assert_eq!(reads.get(), 2, "read again");
        assert!(level(picture) > 180, "the new file: {picture:?}");

        // Viewer: the frame is a stand-in and is drawn again.
        let mut viewer = Renderer::headless().unwrap();
        viewer.set_isolate_layers(true);
        let (frame, writes) = (
            s.frames[1].clone(),
            std::rc::Rc::new(std::cell::Cell::new(0)),
        );
        let counted = writes.clone();
        while_read(move |_| {
            counted.set(counted.get() + 1);
            if counted.get() == 1 {
                render(&frame, 220);
            }
        });
        let landed = viewer.media_landed();
        let (_, failures) = draw(&mut viewer, &s, 1);
        assert!(failures.is_empty(), "{failures:?}");
        assert_eq!(viewer.media_landed(), landed + 1, "asked to be drawn again");
        let (picture, _) = draw(&mut viewer, &s, 1);
        assert!(level(picture) > 200, "the file as written: {picture:?}");

        // A file that changes at every read: the viewer shows its card after
        // a few attempts; an export fails naming it.
        let frame = s.frames[2].clone();
        let mut flip = false;
        while_read(move |_| {
            flip = !flip;
            render(&frame, if flip { 10 } else { 250 });
        });
        let mut last = None;
        for _ in 0..8 {
            let landed = viewer.media_landed();
            let drawn = draw(&mut viewer, &s, 2);
            if viewer.media_landed() == landed {
                last = Some(drawn);
                break;
            }
        }
        let (card, failures) = last.expect("the viewer kept drawing the frame again");
        assert!(failures.is_empty(), "{failures:?}");
        assert!(
            card[3] > 0.99 && ![10, 250].contains(&level(card)),
            "its card: {card:?}"
        );
        // Written once more before the export reads it (its card held only
        // for the state it was seen in).
        render(&s.frames[2], 99);
        let (_, failures) = draw(&mut Renderer::headless().unwrap(), &s, 2);
        assert!(
            failures
                .iter()
                .any(|f| f.contains("shot.0003.bmp") && f.contains("changed while it was read")),
            "{failures:?}"
        );
        crate::media::DURING_READ.with(|h| *h.borrow_mut() = None);
    }

    /// A file whose facts were read already (at this stamp) and whose
    /// pixels then fail to decode shows its card in a viewer, never a
    /// blank layer.
    #[test]
    fn a_decode_failing_after_good_facts_shows_the_card() {
        let s = sequence();
        let (picture, failures) = draw(&mut Renderer::headless().unwrap(), &s, 0);
        assert!(
            failures.is_empty() && level(picture) > 30,
            "{failures:?} {picture:?}"
        );
        let mut viewer = Renderer::headless().unwrap();
        viewer.set_isolate_layers(true);
        crate::media::FAIL_DECODE.with(|f| f.set(true));
        let landed = viewer.media_landed();
        let (_, failures) = draw(&mut viewer, &s, 0);
        assert!(failures.is_empty(), "a blank layer: {failures:?}");
        assert_eq!(viewer.media_landed(), landed + 1);
        let (card, failures) = draw(&mut viewer, &s, 0);
        crate::media::FAIL_DECODE.with(|f| f.set(false));
        assert!(failures.is_empty(), "{failures:?}");
        assert!(card[3] > 0.99, "its card: {card:?}");
    }
}

#[cfg(test)]
mod source_edge_tests {
    use super::{source_density, source_edge};

    #[test]
    fn video_density_measures_visible_texels_in_the_uv_window() {
        let uv = [0.25, 0.25, 0.75, 0.75];
        let plane = [100., 0., 1., 0., 100., 0., -50., 0., 0.01];
        let whole = source_density(&[0.; 6], uv, Some(&plane), None).unwrap();
        let visible = source_density(&[0.; 6], uv, Some(&plane), Some((100, 100))).unwrap();
        assert!(whole.0 > 1_000_000);
        assert_eq!(visible, (555, 393));
    }

    /// A still on a 2.5D plane is read at the size its densest corner draws
    /// it, as an affine draw is: a flat plane reads the affine edge, a
    /// tilted one its near side's, and a corner behind the camera the whole.
    #[test]
    fn a_plane_reads_its_still_at_its_densest_corner() {
        let uv = [0.0, 0.0, 1.0, 1.0];
        // 600 x 400 pixels at (100, 50), column-major (u, v, 1) -> (x, y, w).
        let flat = [600.0, 0.0, 0.0, 0.0, 400.0, 0.0, 100.0, 50.0, 1.0];
        let affine = [600.0, 0.0, 0.0, 400.0, 100.0, 50.0];
        assert_eq!(source_edge(&affine, uv, None), Some(1024));
        assert_eq!(source_edge(&affine, uv, Some(&flat)), Some(1024));
        // Tilted away along v: the near side (v = 0, w = 1) keeps 600 px,
        // the far side shrinks; the near side is what is read.
        let tilted = [600.0, 0.0, 0.0, 0.0, 400.0, 1.0, 100.0, 50.0, 1.0];
        assert_eq!(source_edge(&affine, uv, Some(&tilted)), Some(1024));
        // Closer, the near side is drawn larger: so is the still read.
        let near = [1500.0, 0.0, 0.0, 0.0, 400.0, 1.0, 100.0, 50.0, 1.0];
        assert_eq!(source_edge(&affine, uv, Some(&near)), Some(2048));
        let behind = [600.0, 0.0, 0.0, 0.0, 400.0, -2.0, 100.0, 50.0, 1.0];
        assert_eq!(source_edge(&affine, uv, Some(&behind)), None);
    }
}
