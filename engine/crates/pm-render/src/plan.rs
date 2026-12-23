//! The render graph of one frame, built from the document through
//! `pm-eval` (plan section 8, "Render graph").
//!
//! [`build`] walks a composition the way the legacy compositor's
//! `renderProject` does (`legacy/gl/compositor.ts`): the compositing pass of
//! the composition or of one group (non-boundary groups flattened, boundary
//! groups as one entry), bottom to top, with today's skip rules (matte
//! sources, solo, non-visual types, inactive layers, opacity ≤ 0.001), and
//! for each drawn layer the content quad today's `contentQuad` computes:
//! size, anchor, UV window, and the layer's world matrix scaled to output
//! pixels. Every number keeps the TypeScript expression order, so the
//! matrices the GPU receives equal today's after the same f32 conversion.
//!
//! The plan is pure data: the executor (`gpu`) prepares sources and draws
//! it; the same document, composition, time, and request always give the
//! same plan.

use std::path::PathBuf;
use std::sync::Arc;

use pm_eval::groups::ActiveTransition;
use pm_eval::node;
use pm_eval::retime::RetimeCache;
use pm_eval::transform::{Mat2d, mul};
use pm_eval::{Comp, Evaluator, JsResult, JsValue, Scope};
use pm_model::{JsString, Node};
use pm_protocol::color::BlendMode;

use crate::assets::AssetResolver;
use crate::capability::{self, Feature, Unsupported};
use crate::composite::{self, EffectHost};
use crate::error::LayerFailure;
use crate::js;
use crate::scene3d::Object3dPlan;

/// One composition (or one group's members) rendered into a target.
#[derive(Debug, Clone, PartialEq)]
pub struct CompPlan {
    pub composition: String,
    /// A group's compositing boundary: drawn 1:1 in its parent's pixel
    /// space (a precomp is sampled through its layer's transform).
    pub group: bool,
    /// Target size in pixels (the full output of this level).
    pub width: u32,
    pub height: u32,
    pub background: Background,
    /// Bottom to top.
    pub draws: Vec<Draw>,
    /// The level's output origin, when it is not `(0, 0)`
    /// ([`RenderRequest::origin`](crate::RenderRequest::origin)): the
    /// background gradient and effect coordinates follow it.
    pub view: Option<OutputView>,
}

/// Where a level's output sits in its composition at today's scale
/// (`effectViewportCoordinates`, `backgroundView` with a preview viewport).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OutputView {
    /// Output pixel (0, 0) in scaled composition pixels (`viewport.x × sx`).
    pub origin: [f64; 2],
    /// The whole composition in output pixels
    /// (`max(1, comp.w || W) × sx`).
    pub resolution: [f64; 2],
}

/// The [`OutputView`] of a level with output origin `origin`. A level at
/// `(0, 0)` has none unless `windowed`: then it shows only part of its
/// composition, so the output is not the composition's whole resolution.
fn level_view(
    scope: &Scope<'_, '_>,
    origin: (f64, f64),
    windowed: bool,
    width: u32,
    height: u32,
    scale: (f64, f64),
) -> Option<OutputView> {
    if origin == (0.0, 0.0) && !windowed {
        return None;
    }
    let (cw, ch) = scope.comp_size();
    let side = |c: f64, w: u32| {
        js::max(
            1.0,
            if c.is_nan() || c == 0.0 {
                f64::from(w)
            } else {
                c
            },
        )
    };
    Some(OutputView {
        origin: [origin.0, origin.1],
        resolution: [side(cw, width) * scale.0, side(ch, height) * scale.1],
    })
}

/// `m` followed by the output origin: composition pixel `(x, y)` at the
/// level's scale lands at `(x − ox, y − oy)` (today's `scaledWorld` with a
/// preview viewport). Exact (`m` unchanged) at the origin.
pub(crate) fn at_origin(m: Mat2d, origin: (f64, f64)) -> Mat2d {
    if origin == (0.0, 0.0) {
        return m;
    }
    [m[0], m[1], m[2], m[3], m[4] - origin.0, m[5] - origin.1]
}

/// A plane (column-major homography to output pixels) followed by the
/// output origin.
pub(crate) fn plane_at_origin(
    p: crate::space25d::Plane,
    origin: (f64, f64),
) -> crate::space25d::Plane {
    if origin == (0.0, 0.0) {
        return p;
    }
    let mut q = p;
    for c in 0..3 {
        q[c * 3] = p[c * 3] - origin.0 * p[c * 3 + 2];
        q[c * 3 + 1] = p[c * 3 + 1] - origin.1 * p[c * 3 + 2];
    }
    q
}

/// How a target starts.
#[derive(Debug, Clone, PartialEq)]
pub enum Background {
    Transparent,
    /// Premultiplied clear color.
    Solid([f64; 4]),
    /// Opaque black, then the gradient (`FRAG_BACKGROUND_FILL`).
    Gradient(Gradient),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Gradient {
    pub radial: bool,
    pub angle_degrees: f64,
    /// RGB (E) and position 0..1, at most 8, sorted.
    pub stops: Vec<([f64; 3], f64)>,
}

/// One quad drawn into a target with premultiplied source-over.
#[derive(Debug, Clone, PartialEq)]
pub struct Draw {
    /// The layer this draw belongs to at the top of the frame (the depth
    /// and id surface reports it).
    pub layer: String,
    /// Unit quad to target pixels, `[a, b, c, d, e, f]` (x' = a·x + c·y + e).
    pub matrix: Mat2d,
    pub content: Content,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Content {
    /// A solid layer's rectangle.
    Solid(Solid),
    /// A layer through its own target or an adjustment of the accumulator
    /// (masks, effects, matte, blend mode; `crate::composite`). Its draw's
    /// matrix covers the target.
    Composite(Box<crate::composite::Node>),
    /// Solid or texture content drawn through a 2.5D plane or with level 2
    /// sampling (`crate::space25d`, `crate::sampling`).
    Placed(Box<Placed>),
    /// A source sampled through a UV window (`u_uv`: offset, scale), hard
    /// edges outside 0..1, multiplied by `alpha`.
    Texture {
        source: Source,
        uv: [f64; 4],
        alpha: f64,
    },
}

/// A solid layer: its premultiplied color over its box (the draw's unit
/// quad), with `radius` circular corners, covered analytically
/// (`fs_solid`).
#[derive(Debug, Clone, PartialEq)]
pub struct Solid {
    pub color: [f64; 4],
    /// The box in layer units (`d.w || W`, `d.h || H`).
    pub size: [f64; 2],
    /// `min(radius, |w|/2, |h|/2)`; 0 for none, a negative or a missing one.
    pub radius: f64,
}

/// Content with a projective placement or a level 2 resampler.
#[derive(Debug, Clone, PartialEq)]
pub struct Placed {
    /// [`Content::Solid`] or [`Content::Texture`].
    pub content: Content,
    /// A 2.5D layer's homography: unit quad to target pixels, column-major
    /// (replaces the draw's affine matrix for drawing).
    pub plane: Option<crate::space25d::Plane>,
    /// Level 2 raster content: the resampler and analytic edges.
    pub level2: Option<crate::sampling::Sampling>,
}

/// A compatibility raster drawn as a source (identity: the raster itself).
#[derive(Debug, Clone)]
pub struct CompatDraw(pub std::sync::Arc<crate::compat::CompatRaster>);

impl PartialEq for CompatDraw {
    fn eq(&self, other: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.0, &other.0)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Source {
    Image {
        asset: String,
        path: PathBuf,
        /// The asset's Interpret Footage overrides (section 9).
        interpret: Option<pm_media::interpret::Interpretation>,
        /// The files the next frames of a playing image sequence show, read
        /// ahead on workers as a video's decoder runs ahead (empty for a
        /// still, and for a sequence while paused or exporting).
        ahead: Arc<[PathBuf]>,
        /// A sequence's file in a frame that draws Media Offline cards: a
        /// file found unreadable as it is drawn asks for the frame again,
        /// which draws its card ([`crate::media::still_unreadable`]).
        card_when_unreadable: bool,
        /// A sequence's file: the pixel size of its sequence (its first
        /// frame's). A file of another size is not drawn stretched: it is
        /// that frame's card, or a failure naming it.
        sequence_size: Option<(u32, u32)>,
    },
    Video {
        level2: bool,
        /// Persisted image-sequence/animation WebM (converter BT.601 default).
        sequence: bool,
        asset: String,
        path: PathBuf,
        /// Source time in seconds after retiming and today's end clamp.
        time: f64,
        /// The asset's Interpret Footage overrides (section 9). With a
        /// frame-rate override frame n shows at n / rate
        /// (`crate::retime::override_frame`).
        interpret: Option<pm_media::interpret::Interpretation>,
        /// The rate of the composition the layer is in: field-rate or
        /// frame-rate deinterlacing depends on it (section 13).
        composition_rate: pm_time::Rate,
    },
    /// A nested composition (precomp) or a group's compositing boundary.
    Comp(Arc<CompPlan>),
    /// The 3D scene pass output for one object layer.
    Object3d(Box<Object3dPlan>),
    /// Shape content (`crate::vector`).
    Vector(Arc<crate::vector::VectorSource>),
    /// A shader layer or an extension fragment layer
    /// (`crate::shader_layers`).
    Shader(Box<crate::shader_layers::ShaderSource>),
    /// A text or captions raster (`crate::text`).
    Text(Box<crate::text::TextPlan>),
    /// A raster the document's renderer drew for the layer (a `raster`
    /// override's result; `crate::compat`).
    Compat(CompatDraw),
    /// Motion-blur samples accumulated with additive blending into a
    /// transparent target in the parent's pixel space (`crate::motion`).
    Accumulate(Arc<CompPlan>),
}

/// An SVG image layer of a frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SvgLayer {
    pub path: std::path::PathBuf,
    pub composition: String,
    pub layer: String,
}

/// A composition-space lease also depends on the raster frame it was
/// produced for; the same child composition can be displayed at two densities.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct InputPlanKey {
    composition: String,
    request: pm_fx_defs::inputs::Request,
    size: [u32; 2],
    scale: [u64; 2],
    origin: [u64; 2],
}

/// Inputs and outputs of a build.
pub struct Build<'r> {
    source_bytes: u64,
    source_raster: Option<(String, String, composite::effects::SourceRaster)>,
    input_active: std::collections::BTreeSet<(String, pm_fx_defs::inputs::Request)>,
    input_cache: std::collections::BTreeMap<InputPlanKey, crate::effects::resources::Producer>,
    pub assets: &'r dyn AssetResolver,
    pub failures: Vec<LayerFailure>,
    /// SVG image layers whose document has a feature the float painter
    /// does not draw (their file, composition and layer): the frame's SVG
    /// diagnostics name them.
    pub svg_layers: Vec<SvgLayer>,
    pub unsupported: Vec<Unsupported>,
    pub(crate) retime: RetimeCache,
    pub(crate) precomp_depth: u32,
    nested_comps: NestedComps,
    /// The 3D state of the compositing passes being built (innermost last).
    pass3d: Vec<crate::scene3d::Pass3d>,
    options3d: crate::scene3d::Options3d,
    material: Option<MaterialPlan>,
    /// Prepares effects (`crate::composite::EffectHost`); without one,
    /// layers with renderable effects are unsupported.
    effects: Option<&'r dyn EffectHost>,
    /// Today's `opt.matteDepth`: matte passes entered so far (carried into
    /// precomps, as `PM._renderOptions3D` carries it).
    pub(crate) matte_depth: u32,
    /// The matte source a matte pass renders, which draws even when it is
    /// switched off (`{ ...source, on: true }`).
    pub(crate) forced_on: Option<*const Node>,
    /// A decision 19 fallback runner draws programs the native pipeline
    /// cannot (`crate::shader_layers::fallback`); without one they route.
    shader_fallback: bool,
    /// Text layout and glyph caches (`None`: text layers are unsupported).
    text: Option<&'r mut crate::text::TextContext>,
    /// Motion blur for layers with their switch on; `None` when the request
    /// has it off or inside a group's samples (today's `mblur: false`).
    pub(crate) blur: Option<crate::motion::Blur>,
    /// The composition time at which video sources select their frame
    /// inside motion-blur samples (the center time of their level).
    pub(crate) video_center: Option<f64>,
    pub(crate) studio_shutters: u32,
    pub(crate) studio_sample: u32,
    /// The resampler of level 2 raster content.
    pub(crate) sampling: crate::sampling::Sampling,
    /// A playing viewer frame ([`BuildOptions::read_ahead`]).
    pub(crate) read_ahead: bool,
    /// [`BuildOptions::keep_empty_groups`].
    keep_empty_groups: bool,
    /// The output origin of the level being built (the request's at the
    /// top level, in its groups, mattes, and motion-blur samples; `(0, 0)`
    /// inside a precomp, which renders its own target).
    pub(crate) origin: (f64, f64),
    /// The level is a window onto its composition: the request gave an
    /// origin, which can be `(0, 0)`. Follows `origin` into nested levels.
    windowed: bool,
    /// See [`BuildOptions::final_output`].
    pub(crate) final_output: bool,
    /// What every pass over one composition's layers reads of all of them
    /// (each boundary group is a pass), by the layer list's address and
    /// length (the document is borrowed for the whole build).
    passes: Vec<((usize, usize), std::sync::Arc<PassFacts>)>,
    /// Whether any layer in `(layers_ptr, layers_len)` at `time` requires
    /// rendering at composition density (`needs_composition_density`).
    composition_density: Vec<((usize, usize, u64), bool)>,
    /// The session's compatibility rasters (`crate::compat`): layers a
    /// producer draws, and what the frame still needs from it.
    compat: Option<&'r dyn crate::compat::CompatRasters>,
    pub compat_missing: Vec<crate::compat::CompatNeed>,
    compat_probe_only: bool,
    /// See [`BuildOptions::offline_cards`].
    offline_cards: bool,
    /// [`BuildOptions::preview`].
    preview: Option<crate::compat_crop::PreviewWindow>,
    /// Layer draws kept from the last frame (`crate::reuse`): the
    /// interactive viewer's renders only.
    pub(crate) reuse: Option<&'r mut crate::reuse::DrawReuse>,
    pub(crate) record_projection: bool,
    pub(crate) plane_draw: Option<crate::reuse::PlaneDraw>,
    pub(crate) raster_projection: Option<crate::reuse::RasterProjection>,
    /// Interactive viewer group focus: only this group and its descendants
    /// draw at the top composition level (`precomp_depth == 0`).
    focus_group: Option<String>,
    point_edit_layer: Option<String>,
}

use crate::pass_facts::PassFacts;

impl Build<'_> {
    /// Whether the frame nests as many compositions as it may: the precomp
    /// `layer` is then left out, and so is every later one.
    fn nests_too_many(&mut self, comp: &Comp<'_>, layer: &Node) -> bool {
        let n = &mut self.nested_comps;
        if n.past.is_none() {
            n.past = if n.held >= n.held_max {
                Some(n.held_max)
            } else {
                (n.planned >= n.planned_max).then_some(n.planned_max)
            };
        }
        let Some(limit) = n.past else {
            return false;
        };
        let id = js::layer_id(layer);
        if n.reported.insert((comp.id().clone(), id.clone())) {
            self.failures.push(LayerFailure {
                composition: comp.id().to_string_lossy(),
                layer: id,
                message: format!("the frame nests more than {limit} compositions"),
            });
        }
        true
    }

    /// A nested composition is planned.
    fn nest(&mut self) {
        self.nested_comps.held += 1;
        self.nested_comps.planned += 1;
    }

    /// The nested compositions the plan holds so far.
    pub(crate) fn nested_held(&self) -> u32 {
        self.nested_comps.held
    }

    /// The compositions planned since `held` was read were dropped again.
    pub(crate) fn drop_nested_to(&mut self, held: u32) {
        self.nested_comps.held = held;
    }

    pub(crate) fn level_view(
        &self,
        scope: &Scope<'_, '_>,
        width: u32,
        height: u32,
        scale: (f64, f64),
    ) -> Option<OutputView> {
        level_view(scope, self.origin, self.windowed, width, height, scale)
    }
    fn charge_source(&mut self, bytes: u64) -> Result<(), Feature> {
        let total = self.source_bytes.checked_add(bytes);
        if total.is_none_or(|n| n > 384 * 1024 * 1024) {
            return Err(Feature::Definition(
                "Source rasters exceed framebuffer memory budget".into(),
            ));
        }
        self.source_bytes = total.unwrap();
        Ok(())
    }
    pub(crate) fn world<'d>(
        &self,
        scope: &mut Scope<'_, 'd>,
        layer: &'d Node,
        time: f64,
        scale: (f64, f64),
    ) -> JsResult<Mat2d> {
        if let Some((comp, id, raster)) = &self.source_raster
            && *comp == scope.comp.id().to_string_lossy()
            && *id == js::layer_id(layer)
        {
            return Ok(raster.world());
        }
        if let Some(material) = self.material.filter(|m| m.in_comp(scope.comp)) {
            let local = if material.owns(layer) {
                [1., 0., 0., 1., 0., 0.]
            } else {
                mul(&material.inverse, &scope.world_matrix(layer, time)?)
            };
            return Ok(mul(
                &[
                    scale.0,
                    0.,
                    0.,
                    scale.1,
                    -material.bounds.x * scale.0,
                    -material.bounds.y * scale.1,
                ],
                &local,
            ));
        }
        scaled_world(scope, layer, time, scale, self.origin)
    }
    pub(crate) fn has_studio(&self) -> bool {
        self.options3d.studio.is_some()
    }

    pub(crate) fn can_reuse_draws(&self) -> bool {
        !self.compat_probe_only
            && self.material.is_none()
            && self.source_raster.is_none()
            && self
                .compat
                .is_none_or(|raster| !raster.producing(crate::compat::CompatSource::RasterOverride))
    }

    pub(crate) fn interactive_rasters(&self) -> bool {
        !self.final_output
            && (self.read_ahead || self.sampling == crate::sampling::Sampling::Playback)
    }

    pub(crate) fn export_reuse(&self) -> bool {
        self.reuse.as_ref().is_some_and(|r| r.is_export())
    }

    pub(crate) fn camera_preview(&self) -> bool {
        !self.final_output
            && self.sampling == crate::sampling::Sampling::Playback
            && self.options3d.plane_camera.is_some()
            && self.source_raster.is_none()
            && self.material.is_none()
    }

    fn pass_facts(&mut self, comp: &Comp<'_>, all: &[&Node]) -> std::sync::Arc<PassFacts> {
        let layers = comp.layers();
        let key = (layers.as_ptr() as usize, layers.len());
        if let Some((_, facts)) = self.passes.iter().find(|(k, _)| *k == key) {
            return facts.clone();
        }
        let facts = match self.reuse.as_deref_mut() {
            Some(reuse) => reuse.pass_facts(comp, all),
            None => std::sync::Arc::new(PassFacts::of(all)),
        };
        self.passes.push((key, facts.clone()));
        facts
    }
}

/// Options of a build beyond the frame's geometry.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BuildOptions {
    /// Local material capture; addresses are compared only while the borrowed
    /// document is alive. No pointer is dereferenced or retained by a frame.
    pub material: Option<MaterialPlan>,
    /// Resolved motion blur (`crate::motion::resolve`).
    pub blur: Option<crate::motion::Blur>,
    pub sampling: crate::sampling::Sampling,
    /// A decision 19 fallback runner draws programs the native pipeline
    /// cannot translate (`crate::shader_layers::fallback`); without one
    /// they route.
    pub shader_fallback: bool,
    /// The viewer's visible window when this is a viewer frame of the open
    /// root composition (today's preview source clipping, which a `raster`
    /// override sees as its `crop` argument: `crate::compat_crop`).
    pub preview: Option<crate::compat_crop::PreviewWindow>,
    /// Draw the Media Offline card for offline media (frames that isolate
    /// failing layers); otherwise offline media is a layer failure.
    pub offline_cards: bool,
    /// The top level's output origin
    /// ([`RenderRequest::origin`](crate::RenderRequest::origin)).
    pub origin: Option<(f64, f64)>,
    /// Final output (exports, captures, render fills: `OutputKind::Final`):
    /// every level whose effects need the composition's pixel grid draws
    /// at the composition's density ([`comp_pass`]).
    pub final_output: bool,
    /// A playing viewer frame ([`RenderRequest::read_ahead`](crate::RenderRequest::read_ahead)):
    /// image sequences name the files their next frames show.
    pub read_ahead: bool,
    /// Keep boundary groups whose members draw nothing at this time
    /// (frames with the depth and id surface: its legend lists every
    /// top-level draw). Otherwise such a group is left out of the plan when
    /// leaving it out cannot change a pixel ([`draw_layer`]).
    pub keep_empty_groups: bool,
    /// Collect outstanding raster overrides without building native content.
    pub compat_probe_only: bool,
    /// Interactive viewer group focus (`RenderRequest::focus_group`).
    pub focus_group: Option<String>,
    pub point_edit_layer: Option<String>,
    /// Export-scoped build (`RenderRequest::export`): isolated from preview caches.
    pub export: bool,
}

/// A bounded source-local material canvas, without its receiving model.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MaterialPlan {
    pub composition: usize,
    pub layer: usize,
    pub inverse: Mat2d,
    pub bounds: pm_fx_defs::spatial::Extent,
    pub group: bool,
}
impl MaterialPlan {
    fn in_comp(self, comp: &Comp<'_>) -> bool {
        self.composition == std::ptr::from_ref(comp.node()) as usize
    }
    fn owns(self, layer: &Node) -> bool {
        self.layer == std::ptr::from_ref(layer) as usize
    }
}

/// Today's `PC_MAX_DEPTH`.
pub const PRECOMP_MAX_DEPTH: u32 = 6;

/// The nested compositions one frame's plan holds at most. The depth limit
/// alone does not bound them: a composition holding N layers of itself holds
/// N to the sixth, which a few dozen layers turn into a frame that never
/// finishes. This is what bounds the plan's memory.
pub const NESTED_COMPS_MAX: u32 = 1 << 18;
/// The nested compositions one viewer frame plans at most, those included
/// that motion blur plans once a shutter sample and drops again because the
/// samples are the same ([`crate::motion::plan::blur_layer`]). Blurred
/// precomps inside each other multiply them by the sample count at every
/// level. This is what bounds the time a plan takes.
pub const PLANNED_COMPS_MAX: u32 = 1 << 22;
/// [`PLANNED_COMPS_MAX`] in final output, which samples the shutter more
/// often and may take its time: the export's 16 samples fit at every level
/// the depth limit allows.
pub const PLANNED_COMPS_MAX_FINAL: u32 = 1 << 25;

/// The nested compositions of the frame being planned. Past a limit, every
/// further precomp layer is left out and reported as failed, once.
struct NestedComps {
    /// Those the plan holds, and the most it may.
    held: u32,
    held_max: u32,
    /// All that were planned, and the most that may be.
    planned: u32,
    planned_max: u32,
    /// The limit the frame went past.
    past: Option<u32>,
    /// The layers reported.
    reported: std::collections::HashSet<(JsString, String)>,
}
impl NestedComps {
    fn new(final_output: bool) -> Self {
        let limits = (
            NESTED_COMPS_MAX,
            if final_output {
                PLANNED_COMPS_MAX_FINAL
            } else {
                PLANNED_COMPS_MAX
            },
        );
        #[cfg(test)]
        let limits = tests::nested_compositions::LIMITS.get().unwrap_or(limits);
        Self {
            held: 0,
            held_max: limits.0,
            planned: 0,
            planned_max: limits.1,
            past: None,
            reported: Default::default(),
        }
    }
}

/// Builds the plan of `composition` at `time` (seconds) with the renderer's draw reuse.
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_reusing<'r>(
    ev: &mut Evaluator,
    root_comp: &Comp<'_>,
    project: &Comp<'_>,
    time: f64,
    width: u32,
    height: u32,
    scale: (f64, f64),
    assets: &'r dyn AssetResolver,
    effects: Option<&'r dyn EffectHost>,
    options3d: crate::scene3d::Options3d,
    mut text: Option<&'r mut crate::text::TextContext>,
    options: BuildOptions,
    compat: Option<&'r dyn crate::compat::CompatRasters>,
    reuse: Option<&'r mut crate::reuse::DrawReuse>,
) -> (CompPlan, Build<'r>) {
    let mut reuse = reuse;
    if let Some(r) = reuse.as_deref_mut() {
        r.begin(
            root_comp.root(),
            root_comp.revision(),
            time,
            crate::reuse::BuildKey {
                sampling: options.sampling,
                blur: options.blur,
                view: options3d.view.clone(),
                text: text.as_deref_mut().map(crate::text::TextContext::reuse_generation),
                preview: options.preview,
                keep_empty_groups: options.keep_empty_groups,
                offline_cards: options.offline_cards,
                studio: options3d.studio.is_some(),
                origin: options.origin.map(|(x, y)| (x.to_bits(), y.to_bits())),
                final_output: options.final_output,
                read_ahead: options.read_ahead,
                camera_preview: options3d.plane_camera.is_some(),
                focus_group: options.focus_group.clone(),
                point_edit_layer: options.point_edit_layer.clone(),
                export: options.export,
            },
            !options.final_output && options.sampling == crate::sampling::Sampling::Playback
                && options3d.plane_camera.is_some(),
        );
    }
    let mut b = Build {
        source_raster: None,
        source_bytes: 0,
        assets,
        failures: Vec::new(),
        svg_layers: Vec::new(),
        unsupported: Vec::new(),
        retime: RetimeCache::new(),
        precomp_depth: 0,
        nested_comps: NestedComps::new(options.final_output),
        pass3d: Vec::new(),
        options3d,
        material: options.material,
        effects,
        matte_depth: 0,
        forced_on: None,
        input_active: Default::default(),
        input_cache: Default::default(),
        shader_fallback: options.shader_fallback,
        text,
        blur: options.blur,
        video_center: None,
        studio_shutters: 1,
        studio_sample: 0,
        sampling: options.sampling,
        origin: options.origin.unwrap_or((0.0, 0.0)),
        windowed: options.origin.is_some(),
        final_output: options.final_output,
        read_ahead: options.read_ahead,
        keep_empty_groups: options.keep_empty_groups,
        passes: Vec::new(),
        composition_density: Vec::new(),
        compat,
        compat_missing: Vec::new(),
        compat_probe_only: options.compat_probe_only,
        preview: options.preview,
        offline_cards: options.offline_cards,
        reuse,
        record_projection: false,
        plane_draw: None,
        raster_projection: None,
        focus_group: options.focus_group,
        point_edit_layer: options.point_edit_layer,
    };
    let mut scope = Scope::new(ev, root_comp, project);
    scope.view_camera = b.options3d.plane_camera;
    // One frame at one time: each layer's local matrix once per scope.
    scope.memoize_transforms();
    let plan = comp_pass(&mut scope, &mut b, time, width, height, scale, false, None);
    if let Some(reuse) = b.reuse.as_deref_mut() {
        reuse.end();
    }
    (plan, b)
}

/// The legacy scale of a composition into `W` × `H`
/// (`W / max(1, Number(comp.w) || W)`).
pub fn derived_scale(comp: &Comp<'_>, width: u32, height: u32) -> (f64, f64) {
    let (w, h) = (f64::from(width), f64::from(height));
    let cw = node::to_number(comp.member("w"));
    let ch = node::to_number(comp.member("h"));
    let or = |v: f64, f: f64| if v.is_nan() || v == 0.0 { f } else { v };
    (w / js::max(1.0, or(cw, w)), h / js::max(1.0, or(ch, h)))
}

fn layer_failure(b: &mut Build<'_>, comp: &Comp<'_>, layer: &Node, message: String) {
    b.failures.push(LayerFailure {
        composition: comp.id().to_string_lossy(),
        layer: js::layer_id(layer),
        message,
    });
}

#[derive(Default)]
struct TextDrawRun {
    paint: crate::text::Level1PaintRun,
    draws: Vec<TextDrawSlot>,
    pending: Option<TextDrawSlot>,
}

struct DeferredText<'a> {
    paint: &'a mut crate::text::Level1PaintRun,
    slot: usize,
    local: &'a mut Option<LocalTextPlacement>,
}

struct LocalTextPlacement {
    raster: pm_eval::text_geom::TextRaster,
    world: Mat2d,
    offset: pm_eval::anchor::Offset,
}

enum TextDrawSlot {
    Ready(Vec<Draw>),
    Pending {
        layer: String,
        alpha: f64,
        local: Option<LocalTextPlacement>,
        clip: Option<kurbo::Rect>,
    },
}

impl TextDrawRun {
    fn flush(&mut self, b: &mut Build<'_>, out: &mut Vec<Draw>) {
        if self.draws.is_empty() {
            return;
        }
        self.paint
            .flush(b.text.as_deref_mut().expect("configured fonts"));
        let mut ready = self.paint.completed.drain(..).peekable();
        for (slot, draw) in self.draws.drain(..).enumerate() {
            let painted = ready
                .next_if(|(index, _)| *index == slot)
                .and_then(|(_, p)| p);
            match draw {
                TextDrawSlot::Ready(draws) => out.extend(draws),
                TextDrawSlot::Pending {
                    layer,
                    alpha,
                    local,
                    clip,
                } => {
                    let Some(plan) = painted else {
                        continue;
                    };
                    if let Some(local) = local {
                        let mut quad =
                            text_texture(crate::text::TextContext::local_quad(plan, local.raster));
                        quad.offset_anchor(local.offset);
                        if clip.is_some_and(|rect| {
                            !clip_local_raster(
                                &mut quad,
                                local.world,
                                rect,
                                b.interactive_rasters(),
                            )
                        }) {
                            continue;
                        }
                        let Quad::Texture {
                            source,
                            w,
                            h,
                            ax,
                            ay,
                            uv,
                        } = quad
                        else {
                            unreachable!("local text is a texture");
                        };
                        out.push(Draw {
                            layer,
                            matrix: mul(&local.world, &[w, 0., 0., h, -ax, -ay]),
                            content: Content::Texture { source, uv, alpha },
                        });
                    } else {
                        let [x0, y0, x1, y1] = plan.crop.map(f64::from);
                        out.push(device_draw(
                            layer,
                            Source::Text(Box::new(plan)),
                            [x0, y0, x1 - x0, y1 - y0],
                            alpha,
                        ));
                    }
                }
            }
        }
    }
}

fn device_draw(layer: String, source: Source, rect: [f64; 4], alpha: f64) -> Draw {
    Draw {
        layer,
        matrix: [rect[2], 0.0, 0.0, rect[3], rect[0], rect[1]],
        content: Content::Texture {
            source,
            uv: [0.0, 0.0, 1.0, 1.0],
            alpha,
        },
    }
}

/// `renderProject(proj, T, W, H, opt)` for one pass.
#[allow(clippy::too_many_arguments)]
pub(crate) fn comp_pass<'d>(
    scope: &mut Scope<'_, 'd>,
    b: &mut Build<'_>,
    time: f64,
    width: u32,
    height: u32,
    scale: (f64, f64),
    transparent: bool,
    group_parent: Option<&'d Node>,
) -> CompPlan {
    pm_perf::bump(pm_perf::Counter::CompPasses);
    let comp_id = scope.comp.id().to_string_lossy();
    let all: Vec<&'d Node> = scope.layers().iter().collect();
    let background = if transparent {
        Background::Transparent
    } else {
        background(scope.comp)
    };
    let view = b.level_view(scope, width, height, scale);
    let facts = b.pass_facts(scope.comp, &all);
    // The built-in pixel contract: an effect or transition without an owner
    // binding reads its pixel sizes (`u_texel`, `u_res`, `v_px`,
    // `texelFetch`) on the grid it is drawn on. At another density than the
    // composition's (a resized export, a viewer zoom or playback scale) a
    // level whose chains need the composition's grid (every such chain in
    // final output; in a viewer frame, one whose shader addresses physical
    // texels) is drawn whole at the composition's size and density, then
    // resampled to its output, so an export's look never depends on its size.
    // Electron extension effects use the output raster directly in final
    // output and do not request this replay; in a viewer frame one that
    // addresses physical texels does. A window onto the composition keeps
    // its density.
    if view.is_none()
        && !b.interactive_rasters()
        && ((scale.0 - 1.0).abs() > 1e-9 || (scale.1 - 1.0).abs() > 1e-9)
        && let Some(host) = b.effects
    {
        let layers_slice = scope.comp.layers();
        let density_key = (
            layers_slice.as_ptr() as usize,
            layers_slice.len(),
            time.to_bits(),
        );
        let needs = if let Some(&(_, cached)) =
            b.composition_density.iter().find(|(k, _)| *k == density_key)
        {
            cached
        } else {
            let mut found = false;
            for &idx in &facts.density_candidates {
                let layer = all[idx];
                match host.needs_composition_density(scope, layer, time, b.final_output) {
                    Ok(true) => {
                        found = true;
                        break;
                    }
                    Ok(false) => {}
                    Err(_) => {}
                }
            }
            b.composition_density.push((density_key, found));
            found
        };
        if needs {
            let (cw, ch) = scope.comp_size();
            let side = |c: f64, w: u32, s: f64| {
                if c.is_finite() && c > 0.0 {
                    c.round().max(1.0) as u32
                } else {
                    ((f64::from(w) / s).round().max(1.0)) as u32
                }
            };
            let (w1, h1) = (
                side(cw, width, scale.0.abs()),
                side(ch, height, scale.1.abs()),
            );
            // A density replay has no output origin (view is None).
            // Map the viewport through the same resize as its output quad.
            let outer_preview = b.preview;
            b.preview = outer_preview.map(|window| {
                let sx = f64::from(w1) / f64::from(width);
                let sy = f64::from(h1) / f64::from(height);
                crate::compat_crop::PreviewWindow {
                    x: window.x * sx,
                    y: window.y * sy,
                    width: window.width * sx,
                    height: window.height * sy,
                }
            });
            let inner = comp_pass(
                scope,
                b,
                time,
                w1,
                h1,
                (1.0, 1.0),
                transparent,
                group_parent,
            );
            b.preview = outer_preview;
            return CompPlan {
                composition: comp_id.clone(),
                group: group_parent.is_some(),
                width,
                height,
                background: Background::Transparent,
                // Resampled as level 2 raster content: the request's
                // resampler (Lanczos-3 in final output) and exact edges.
                draws: vec![Draw {
                    layer: String::new(),
                    matrix: [f64::from(width), 0.0, 0.0, f64::from(height), 0.0, 0.0],
                    content: Content::Placed(Box::new(Placed {
                        content: Content::Texture {
                            source: Source::Comp(Arc::new(inner)),
                            uv: [0.0, 0.0, 1.0, 1.0],
                            alpha: 1.0,
                        },
                        plane: None,
                        level2: Some(b.sampling),
                    })),
                }],
                view,
            };
        }
    }
    let mut plan = CompPlan {
        composition: comp_id.clone(),
        group: group_parent.is_some(),
        width,
        height,
        background,
        draws: Vec::new(),
        view,
    };
    if group_parent.is_none()
        && b.precomp_depth == 0
        && let Some(material) = b.material.filter(|m| m.in_comp(scope.comp))
    {
        if let Some(layer) = all.iter().copied().find(|l| material.owns(l)) {
            match draw_layer(
                scope, b, layer, time, width, height, scale, false, &all, None,
            ) {
                Ok(Some(draws)) => plan.draws = draws,
                Ok(None) => {}
                Err(error) => {
                    let comp = scope.comp.clone();
                    layer_failure(b, &comp, layer, error.to_string());
                }
            }
        }
        plan.background = Background::Transparent;
        return plan;
    }
    let parent_id = group_parent.map(|g| node::get(g, b"id").to_js());
    let has_3d = facts.needs_3d_order_at(time);
    let omit_empty_groups = b.interactive_rasters()
        && b.material.is_none()
        && b.matte_depth == 0
        && b.blur.is_none()
        && !b.keep_empty_groups;
    // `compositingPass`: boundary groups stay one entry.
    let pass = {
        // `PM.transitionDef`: a host knows its registered transitions.
        let host = b.effects;
        let known = |ty: &JsString| host.is_none_or(|h| h.transition_known(ty));
        // A group with motion blur is a boundary only while motion blur
        // applies (`opt.mblur !== false`).
        let blur_on = b.blur.is_some();
        // Unexpanded children can be ordering barriers in a 3D pass.
        let early_boundary = |layer: &Node, at| {
            omit_empty_groups
                && !has_3d
                && (facts.group_outside(layer, at)
                    || (statically_disabled(layer) && facts.has_group_span(layer)))
        };
        let point_edit = point_edit_target(scope, b);
        let fast_root = group_parent.is_none()
            && b.material.is_none()
            && omit_empty_groups
            && time.is_finite()
            && !has_3d
            && point_edit.is_none()
            && b.matte_depth == 0;
        let compute = |s: &mut Scope<'_, 'd>, groups: &mut Vec<&'d Node>| {
            s.compositing_layers_with(&all, &facts.owners, parent_id.as_ref(), &mut |s, l| {
                groups.push(l);
                if early_boundary(l, time) {
                    return Ok(true);
                }
                if let Some(selected) = point_edit
                    && point_edit_branch_opacity(s, selected, l)? < 1.
                {
                    return Ok(true);
                }
                s.group_creates_compositing_boundary(l, time, blur_on, &known)
            })
        };
        let result = if fast_root {
            let active = facts.active_root_layers(&all, time);
            scope.compositing_layers_from(&all, &facts.owners, active, &mut |s, l| {
                if early_boundary(l, time) {
                    return Ok(true);
                }
                s.group_creates_compositing_boundary(l, time, blur_on, &known)
            })
        } else if b.can_reuse_draws()
            && point_edit.is_none()
            && b.matte_depth == 0
            && let Some(reuse) = b.reuse.as_deref_mut().filter(|r| r.geometry_active)
        {
            reuse
                .geometry
                .membership(scope, group_parent, time, blur_on, early_boundary, compute)
        } else {
            compute(scope, &mut Vec::new())
        };
        match result {
            Ok(p) => p,
            Err(e) => {
                b.failures.push(LayerFailure {
                    composition: comp_id,
                    layer: group_parent.map(js::layer_id).unwrap_or_default(),
                    message: e.to_string(),
                });
                return plan;
            }
        }
    };
    // `compositionOrderedLayers` and the pass's 3D state.
    let pass = match crate::scene3d::order_pass(
        scope,
        &b.pass3d,
        pass,
        time,
        width,
        height,
        b.assets,
        b.options3d.view.as_ref(),
        b.precomp_depth == 0,
        b.material.is_none(),
        has_3d,
        b.options3d.studio.is_some(),
        b.reuse
            .as_deref_mut()
            .filter(|r| r.geometry_active)
            .map(|r| &mut r.geometry),
    ) {
        Ok((ordered, ctx)) => {
            b.pass3d.push(ctx);
            ordered
        }
        Err(e) => {
            b.failures.push(LayerFailure {
                composition: comp_id,
                layer: group_parent.map(js::layer_id).unwrap_or_default(),
                message: e.to_string(),
            });
            return plan;
        }
    };
    // The incoming side of a reciprocal pair renders over its outgoing
    // side regardless of their document stack order. The timeline cut and
    // stored layer order remain unchanged.
    let mut pass = pass;
    let regular_pass = b.material.is_none();
    let outside_span =
        |layer: &Node| regular_pass && pm_eval::evaluator::outside_layer_span(layer, time);
    let pairs: Vec<_> = if facts.has_paired_transitions {
        pass.iter()
            .filter(|&&layer| !outside_span(layer))
            .filter_map(|&layer| {
                let overlap = pm_eval::cut_transition::overlap(
                    scope.comp.root(),
                    layer,
                    scope.layers(),
                    time,
                )?;
                overlap.incoming.then_some((layer, overlap.peer))
            })
            .collect()
    } else {
        Vec::new()
    };
    // Very short clips can overlap both neighbouring cuts. Resolve their
    // ordering as a chain, even when the stored stack interleaves the clips.
    for _ in 0..pairs.len() {
        let mut changed = false;
        for &(layer, peer) in &pairs {
            if let (Some(incoming), Some(outgoing)) = (
                pass.iter().position(|p| std::ptr::eq(*p, layer)),
                pass.iter().position(|p| std::ptr::eq(*p, peer)),
            ) && incoming > outgoing
            {
                let incoming = pass.remove(incoming);
                pass.insert(outgoing, incoming);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    let solo = facts.solo;
    let mut text_run = TextDrawRun::default();
    // Repeated paused frames keep finalized text draws. The first pass at
    // a time still batches any cold glyph work as a wave.
    let batch_text = !(b.can_reuse_draws() && b.reuse.as_ref().is_some_and(|r| r.active()))
        && !b.compat_probe_only
        && pm_text::render::scene::CanvasRows::available()
        && b.text.as_deref().is_some_and(|text| text.has_fonts())
        && b.material.is_none()
        && b.source_raster.is_none()
        && b.forced_on.is_none()
        && b.options3d.studio.is_none()
        && b.video_center.is_none()
        && b.matte_depth == 0;
    // Bottom (last) to top (first).
    for &layer in pass.iter().rev() {
        // Outside its span a regular layer cannot draw. Avoid collecting
        // its render dependencies just to let draw_layer reject it.
        if outside_span(layer) {
            continue;
        }
        let id = node::get(layer, b"id");
        if facts.matte_sources.contains_got(&id) {
            continue;
        }
        let ty = js::layer_type_str(layer);
        if omit_empty_groups
            && ty == "group"
            && (facts.group_outside(layer, time) || statically_disabled(layer))
        {
            continue;
        }
        let has = |key| node::array(node::member(Some(layer), key)).is_some_and(|v| !v.is_empty());
        let candidate = batch_text
            && ty == "text"
            && !pm_eval::text_level2::is_level2(layer)
            && !has("fx")
            && !has("masks")
            && ["matteSource", "transitionIn", "transitionOut"]
                .into_iter()
                .all(|key| !node::truthy(node::member(Some(layer), key)));
        // Nested passes and other text painters may sync fonts or change
        // the glyph cache. Ordinary interleaved draws share this wave.
        if !text_run.draws.is_empty()
            && !candidate
            && (matches!(ty.as_ref(), "text" | "captions" | "group" | "precomp")
                || has("fx")
                || js::flag(layer, "matteSource"))
        {
            text_run.flush(b, &mut plan.draws);
        }
        let drawn = crate::reuse::draw(
            scope, b, layer, &ty, time, width, height, scale, &facts,
            |s, b| {
                pm_perf::bump(pm_perf::Counter::LayersPlanned);
                draw_layer(
                    s,
                    b,
                    layer,
                    time,
                    width,
                    height,
                    scale,
                    solo,
                    &all,
                    candidate.then_some(&mut text_run),
                )
            },
        );
        let draws = match drawn {
            Ok(draws) => draws,
            Err(e) => {
                let comp = scope.comp.clone();
                layer_failure(b, &comp, layer, e.to_string());
                None
            }
        };
        if let Some(pending) = text_run.pending.take() {
            text_run.draws.push(pending);
        } else if let Some(draws) = draws {
            if text_run.draws.is_empty() {
                plan.draws.extend(draws);
            } else {
                text_run.draws.push(TextDrawSlot::Ready(draws));
            }
        }
    }
    text_run.flush(b, &mut plan.draws);
    b.pass3d.pop();
    plan
}

fn statically_disabled(layer: &Node) -> bool {
    matches!(
        layer.get("on").map(Node::kind),
        Some(pm_model::NodeKind::Bool(false))
    )
}

/// `groupContainsSolo(group, layers, ancestors)`, with `all` the layers of
/// the composition.
fn group_contains_solo<'d>(
    scope: &mut Scope<'_, 'd>,
    b: &mut Build<'_>,
    group: &'d Node,
    all: &[&'d Node],
) -> JsResult<bool> {
    if js::layer_type(group) != "group" {
        return Ok(false);
    }
    // A matte pass draws its one source with that source's own `solo`, so
    // it never asks.
    debug_assert_eq!(all.len(), scope.layers().len());
    let facts = b.pass_facts(scope.comp, all);
    facts.group_holds_solo(scope, all, &node::get(group, b"id"))
}

/// Whether `group` is an ancestor of the layer with id `target_id`.
fn group_contains_id<'d>(
    scope: &mut Scope<'_, 'd>,
    group: &'d Node,
    target: &'d Node,
) -> JsResult<bool> {
    if js::layer_type(group) != "group" {
        return Ok(false);
    }
    let gid = node::get(group, b"id").to_js();
    for a in scope.group_ancestors(target)? {
        if pm_eval::js_sem::strict_eq(&node::get(a, b"id").to_js(), &gid) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Dim an unselected branch once, even when it contains a nested group.
fn point_edit_opacity<'d>(
    scope: &mut Scope<'_, 'd>,
    b: &Build<'_>,
    layer: &'d Node,
) -> JsResult<f64> {
    let Some(selected) = point_edit_target(scope, b) else { return Ok(1.); };
    point_edit_branch_opacity(scope, selected, layer)
}

fn point_edit_target<'d>(scope: &mut Scope<'_, 'd>, b: &Build<'_>) -> Option<&'d Node> {
    if b.precomp_depth != 0 || b.matte_depth != 0 || b.material.is_some() {
        return None;
    }
    let id = b.point_edit_layer.as_deref()?;
    let &(index, _) = scope.layer_index().strings.get(&JsString::from(id))?;
    scope.layers().get(index)
}

fn point_edit_branch_opacity<'d>(
    scope: &mut Scope<'_, 'd>, selected: &'d Node, layer: &'d Node,
) -> JsResult<f64> {
    if std::ptr::eq(selected, layer) {
        return Ok(1.);
    }
    let keep = scope.group_ancestors(selected)?;
    if keep.iter().any(|&group| std::ptr::eq(group, layer)) {
        return Ok(1.);
    }
    for group in scope.group_ancestors(layer)? {
        if !keep.iter().any(|&ancestor| std::ptr::eq(ancestor, group)) {
            return Ok(1.);
        }
    }
    Ok(0.3)
}

/// The draws of one pass entry, or `None` when it draws nothing.
#[allow(clippy::too_many_arguments)]
fn draw_layer<'d>(
    scope: &mut Scope<'_, 'd>,
    b: &mut Build<'_>,
    layer: &'d Node,
    time: f64,
    width: u32,
    height: u32,
    scale: (f64, f64),
    solo: bool,
    all: &[&'d Node],
    mut text_run: Option<&mut TextDrawRun>,
) -> JsResult<Option<Vec<Draw>>> {
    // Whether the matte is visited depends on its consumer producing
    // content, including an empty boundary group's elision.
    if b.compat_probe_only && js::flag(layer, "matteSource") {
        b.compat_probe_only = false;
        let drawn = draw_layer(scope, b, layer, time, width, height, scale, solo, all, None);
        b.compat_probe_only = true;
        return drawn.map(|_| None);
    }
    let ty = js::layer_type_str(layer);
    if b.precomp_depth == 0
        && !b.forced_on.is_some_and(|p| std::ptr::eq(p, layer))
        && let Some(focus) = b.focus_group.as_deref()
    {
        let focus_id = JsString::from(focus);
        if let Some(&(i, duplicate)) = scope.layer_index().strings.get(&focus_id) {
            let focus_layer = &scope.layers()[i];
            let focus_js = JsValue::String(focus_id);
            let is_focus_group = js::layer_type_str(focus_layer) == "group"
                || (duplicate
                    && all.iter().any(|&l| {
                        js::layer_type_str(l) == "group"
                            && pm_eval::js_sem::strict_eq(&node::get(l, b"id").to_js(), &focus_js)
                    }));
            if is_focus_group
                && !pm_eval::js_sem::strict_eq(&node::get(layer, b"id").to_js(), &focus_js)
            {
                let ancestors = scope.group_ancestors(layer)?;
                let under_focus = ancestors
                    .iter()
                    .any(|g| pm_eval::js_sem::strict_eq(&node::get(g, b"id").to_js(), &focus_js));
                if !under_focus && !group_contains_id(scope, layer, focus_layer)? {
                    return Ok(None);
                }
            }
        }
    }
    if solo && !js::flag(layer, "solo") {
        let ancestors = scope.group_ancestors(layer)?;
        if !ancestors.iter().any(|g| js::flag(g, "solo"))
            && !group_contains_solo(scope, b, layer, all)?
        {
            return Ok(None);
        }
    }
    if ty != "group" && matches!(ty.as_ref(), "null" | "audio") {
        return Ok(None);
    }
    let active = if b.forced_on.is_some_and(|p| std::ptr::eq(p, layer)) {
        scope.active_forced_on(layer, time)?
    } else {
        scope.active(layer, time)?
    };
    if !active {
        return Ok(None);
    }
    let material_root = b
        .material
        .is_some_and(|m| m.in_comp(scope.comp) && m.owns(layer));
    let edit_opacity = point_edit_opacity(scope, b, layer)?;
    let alpha = edit_opacity * if material_root {
        1.
    } else {
        js::clamp(scope.num(layer, "opacity", time)? / 100.0, 0.0, 1.0)
    };
    if alpha <= 0.001 {
        return Ok(None);
    }
    let comp_id = scope.comp.id();
    let refuse = |b: &mut Build<'_>, f: Feature| {
        b.unsupported
            .push(Unsupported::layer(&comp_id.to_string_lossy(), layer, f));
    };
    let has_fx = scope.has_renderable_effects(layer, time)?;
    let source_owner = has_fx && node::is_str(node::member(Some(layer), "effectSpace"), "source");
    let has_masks = composite::build::has_masks(scope, layer, time)?;
    let blend = composite::build::blend_mode(scope, layer, time)?;
    if (has_fx || has_masks || blend != BlendMode::Normal)
        && let Some(run) = text_run.take()
    {
        run.paint
            .flush(b.text.as_deref_mut().expect("configured fonts"));
    }
    // Effects prepared by the host (the effects lane); without one, a layer
    // with renderable effects is routed.
    let effects = if has_fx && !source_owner {
        let capture_owner = if let Some(material) = b.material.filter(|m| m.in_comp(scope.comp)) {
            Some(composite::effects::OwnerSpace {
                world: b.world(scope, layer, time, scale)?,
                bounds: material.owns(layer).then_some(material.bounds),
            })
        } else {
            None
        };
        let frame = composite::effects::EffectFrame {
            owner: capture_owner,
            width,
            height,
            scale,
            time,
            final_output: b.final_output,
            bounds3d: None,
        };
        match b.effects {
            None => {
                refuse(
                    b,
                    if ty == "adjustment" {
                        Feature::Adjustment
                    } else {
                        Feature::Effects
                    },
                );
                return Ok(None);
            }
            Some(host) => match prepare_effects(scope, b, layer, frame, None)? {
                Ok(e) => e,
                Err(f) => {
                    if !host.bypasses_refusals() {
                        refuse(b, f);
                        return Ok(None);
                    }
                    layer_failure(b, scope.comp, layer, format!("effects bypassed: {f}"));
                    None
                }
            },
        }
    } else {
        None
    };
    let effects = match effects {
        Some(effects) => match effect_inputs(scope, b, layer, effects, width, height, scale, time)?
        {
            Ok(effects) => Some(effects),
            Err(f) => {
                if !b.effects.is_some_and(|h| h.bypasses_refusals()) {
                    refuse(b, f);
                    return Ok(None);
                }
                layer_failure(b, scope.comp, layer, format!("effects bypassed: {f}"));
                None
            }
        },
        None => None,
    };
    // The transition node (`activeTransition`, `runTransition`): prepared by
    // the host; without one, a layer in a transition is routed.
    let transition = match b.effects {
        None => {
            let active: Option<ActiveTransition<'d>> =
                scope.active_transition(layer, time, &|_| true)?;
            if active.is_some() && ty != "adjustment" {
                refuse(b, Feature::Transition);
                return Ok(None);
            }
            None
        }
        Some(_) if ty == "adjustment" => None,
        Some(host) => {
            let frame = composite::effects::EffectFrame {
                owner: None,
                width,
                height,
                scale,
                time,
                final_output: b.final_output,
                bounds3d: None,
            };
            match host.prepare_transition(scope, layer, frame)? {
                Ok(t) => t,
                Err(f) => {
                    refuse(b, f);
                    return Ok(None);
                }
            }
        }
    };
    let id = js::layer_id(layer);
    let full = [f64::from(width), 0.0, 0.0, f64::from(height), 0.0, 0.0];
    let node = |n: composite::Node| Draw {
        layer: id.clone(),
        matrix: full,
        content: Content::Composite(Box::new(n)),
    };
    if ty == "adjustment" {
        // An adjustment layer without an effect that renders is a no-op.
        let Some(effects) = effects else {
            return Ok(None);
        };
        let masks = layer_masks(scope, b, layer, time, scale, width, height, has_masks)?;
        return Ok(Some(vec![node(composite::Node::Adjustment(
            composite::AdjustmentNode {
                layer: id.clone(),
                effects,
                masks,
                blend,
                alpha,
            },
        ))]));
    }
    let mblur = scope.evaluated(layer, node::member(Some(layer), "mblur"), time, "l.mblur")?;
    let blur = if mblur.truthy() {
        b.blur.map(|blur| {
            if b.options3d.studio.is_some() {
                studio_layer_motion_blur(scope.comp.node(), layer, blur)
            } else {
                blur
            }
        })
    } else {
        None
    };
    let matted = js::flag(layer, "matteSource");
    let dof = if b.options3d.studio.is_some() && is_studio_3d_layer(layer) {
        // Native Studio 3D objects and extruded geometry trace physical
        // thin-lens depth of field directly in Studio; applying the flat 2.5D
        // card plane DoF pass on top double-blurs them with a bogus plane and
        // forces N offscreen blur passes + breaks multi-layer coalescing.
        None
    } else {
        let is_3d = scope.is_3d_layer(layer)?;
        let camera_dof = if is_3d {
            scope.camera_dof_3d(time)?
        } else {
            None
        };
        let layer_dof = if camera_dof.is_none() {
            scope.dof_25d(layer, time)?
        } else {
            None
        };
        if camera_dof.is_some() || layer_dof.is_some() {
            let h = scope.depth_plane(layer, time)?;
            let (sx, sy) = scale;
            let h_out = plane_at_origin(
                [
                    h[0] * sx,
                    h[1] * sy,
                    h[2],
                    h[3] * sx,
                    h[4] * sy,
                    h[5],
                    h[6] * sx,
                    h[7] * sy,
                    h[8],
                ],
                b.origin,
            );
            pm_eval::space3d::inverse_plane(&h_out).map(|inv| {
                let scale_px = sx.max(sy).max(0.01);
                let (focus_w, blur_px) = if let Some((focus_dist, blur_pct)) = camera_dof {
                    // With a 3D camera, `depth_plane`'s `w` IS the exact depth
                    // from the camera in scene units.
                    (focus_dist.max(0.05), blur_pct * 0.85 * scale_px)
                } else {
                    let (focus_z, blur_pct) = layer_dof.unwrap();
                    let (cw, ch) = scope.comp_size();
                    let focus_w = if let Some(cam) = scope.projection_camera_3d(time).ok().flatten() {
                        let [fwd, _, _] = cam.basis();
                        let origin_depth = (-cam.position[0] * fwd[0]
                            - cam.position[1] * fwd[1]
                            - cam.position[2] * fwd[2])
                            .max(0.5);
                        (origin_depth + focus_z * pm_eval::space3d::scene_units_per_pixel(ch))
                            .max(0.05)
                    } else {
                        let f =
                            cw.max(1.0) * scope.perspective_amount(layer, time).unwrap_or(50.0) / 36.0;
                        (1.0 + focus_z / f).max(0.05)
                    };
                    (focus_w, blur_pct * 0.65 * scale_px)
                };
                let max_radius = (blur_px * 1.5).clamp(1.0, 48.0 * scale_px);
                composite::Dof25d {
                    inv_w: [inv[2], inv[5], inv[8]],
                    focus_w,
                    blur_px,
                    max_radius,
                }
            })
        } else {
            None
        }
    };
    // Today's fast path draws straight into the accumulator; anything else
    // goes through the layer's own target.
    let slow = has_masks
        || has_fx
        || blend != BlendMode::Normal
        || matted
        || transition.is_some()
        || dof.is_some();
    if (slow || blur.is_some())
        && let Some(run) = text_run.take()
    {
        run.paint
            .flush(b.text.as_deref_mut().expect("configured fonts"));
    }
    // Motion blur samples draw straight into their accumulation. A blurred
    // layer that also needs its own target (masks, effects, matte, blend
    // mode, transition) takes the accumulation as its layer target, as
    // today's slow path does (`lf` holds the samples; masks, effects, and
    // the matte read it at the center time).
    // The layer's own target: masks, effects, matte, then the composite.
    let wrap = |scope: &mut Scope<'_, 'd>,
                b: &mut Build<'_>,
                content: Vec<Draw>,
                composite_alpha: f64|
     -> JsResult<Option<Vec<Draw>>> {
        let masks = layer_masks(
            scope,
            b,
            layer,
            time,
            scale,
            width,
            height,
            has_masks && !source_owner,
        )?;
        let matte = if matted {
            layer_matte(scope, b, layer, time, width, height, scale)?
        } else {
            None
        };
        Ok(Some(vec![node(composite::Node::Layer(
            composite::LayerNode {
                layer: id.clone(),
                content,
                masks,
                effects: effects.clone(),
                matte,
                blend,
                alpha: composite_alpha,
                transition: transition.clone(),
                dof,
            },
        ))]))
    };
    if source_owner {
        let n = blur.map_or(1, |b| b.samples.max(1));
        let mut draws = Vec::new();
        for sample in 0..n {
            let at = blur.map_or(time, |blur| {
                time + crate::motion::sample_offset(
                    sample,
                    n,
                    blur.shutter_frames,
                    crate::motion::level_fps(scope.comp),
                )
            });
            let (plan, raster) = match source_plan(
                scope,
                b,
                layer,
                at,
                width,
                height,
                scale,
                pm_fx_defs::inputs::Stage::Effects,
                None,
                true,
            )? {
                Ok(p) => p,
                Err(f) => {
                    refuse(b, f);
                    return Ok(None);
                }
            };
            let e = raster.extent;
            let world = b.world(scope, layer, at, scale)?;
            let opacity = if material_root {
                1.
            } else {
                js::clamp(scope.num(layer, "opacity", at)? / 100., 0., 1.)
            } * edit_opacity / n as f64;
            draws.push(Draw {
                layer: id.clone(),
                matrix: mul(&world, &[e.width, 0., 0., e.height, e.x, e.y]),
                content: Content::Texture {
                    source: Source::Comp(Arc::new(plan)),
                    uv: [0., 0., 1., 1.],
                    alpha: opacity,
                },
            });
        }
        if n > 1 {
            draws = vec![Draw {
                layer: id.clone(),
                matrix: full,
                content: Content::Texture {
                    source: Source::Accumulate(Arc::new(CompPlan {
                        composition: comp_id.to_string_lossy(),
                        group: true,
                        width,
                        height,
                        background: Background::Transparent,
                        draws,
                        view: b.level_view(scope, width, height, scale),
                    })),
                    uv: [0., 0., 1., 1.],
                    alpha: 1.,
                },
            }];
        }
        return wrap(scope, b, draws, 1.);
    }
    if ty == "group" {
        if b.forced_on.is_some_and(|p| std::ptr::eq(p, layer)) {
            // Today's matte pass of a group renders the group inside itself
            // until the stack overflows; the matte is empty and the layer
            // reported. The editor never makes a group a matte source.
            return Err(pm_eval::JsThrow {
                kind: "RangeError",
                message: "Maximum call stack size exceeded (a group used as a track matte)"
                    .to_owned(),
            });
        }
        if let Some(blur) = blur {
            // The group's members at every sample time, accumulated; the
            // sum is drawn at the group's opacity, or is the layer target
            // of the slow path (composited at the group's opacity).
            if !slow {
                let draw = crate::motion::plan::blur_group(
                    scope, b, layer, time, width, height, scale, alpha, blur,
                );
                return Ok(Some(vec![draw]));
            }
            let draw = crate::motion::plan::blur_group(
                scope, b, layer, time, width, height, scale, 1.0, blur,
            );
            return wrap(scope, b, vec![draw], alpha);
        }
        // A boundary group: its members composite into their own target,
        // drawn with the group's opacity.
        // Members that draw nothing at this time (a group is active at any
        // time, `Evaluator::active_base`; only its members' spans gate
        // drawing): the group's target stays its clear, all `+0`. When the
        // group's own stages keep it so and its composite cannot change the
        // stack beneath, the group is left out, and with it two working
        // targets and their passes. Bit-identical:
        // - no masks or track matte (their passes, and what planning them
        //   reports, stay as they were); every effect a reviewed program
        //   that maps all `+0` to all `+0` reading nothing else
        //   (`EffectPasses::preserves_zero`; generators such as `gradient`,
        //   unreviewed or changed extension sources, and backdrop or
        //   reference reads keep the group); no transition;
        // - a normal blend: `src + dst·(1 − src.a)` with `src = +0` is `dst`
        //   (`dst·1 = dst`, `dst + (+0) = dst`; only a `−0` texel of the
        //   stack would become `+0`, and an encoded export cannot tell
        //   them apart);
        // - everything the group's planning reports (its effects, inputs,
        //   transition, and its members' failures) is recorded above, as
        //   before.
        // Not with the depth and id surface (its legend indexes every
        // top-level draw) or a material capture.
        let omit_empty = !b.keep_empty_groups
            && b.material.is_none()
            && !has_masks
            && !matted
            && transition.is_none()
            && blend == BlendMode::Normal
            && effects
                .as_ref()
                .is_none_or(|e| !e.backdrop && e.passes.preserves_zero());
        // Keep the boundary in 3D ordering. Only skip building the pass once
        // it is known that every child and nested content generator is idle.
        if omit_empty
            && b.matte_depth == 0
            && b.pass_facts(scope.comp, all).children_outside(layer, time)
        {
            return Ok(None);
        }
        let inner = comp_pass(scope, b, time, width, height, scale, true, Some(layer));
        if omit_empty && inner.draws.is_empty() {
            return Ok(None);
        }
        let draw = |alpha: f64| Draw {
            layer: id.clone(),
            matrix: full,
            content: Content::Texture {
                source: Source::Comp(Arc::new(inner)),
                uv: [0.0, 0.0, 1.0, 1.0],
                alpha,
            },
        };
        if !slow {
            return Ok(Some(vec![draw(alpha)]));
        }
        return wrap(scope, b, vec![draw(1.0)], alpha);
    }
    if let Some(blur) = blur {
        let draw = crate::motion::plan::blur_layer(
            scope, b, layer, time, width, height, scale, alpha, blur,
        )?;
        return match draw {
            Some(d) if slow => wrap(scope, b, vec![d], 1.0),
            Some(d) => Ok(Some(vec![d])),
            None => Ok(None),
        };
    }
    let padding = effects
        .as_ref()
        .map_or(composite::effects::Padding::NONE, |e| e.padding);
    // Per-unit text animator effect-control overrides: when a text layer has
    // active effects AND at least one enabled text animator targets an effect
    // control (`fx.<fxId>.<paramKey>`), partition glyphs into weight buckets so
    // each unit renders with its modulated effect parameters.
    if ty == "text"
        && !source_owner
        && let Some(ref layer_effects) = effects
        && pm_eval::text_anim::has_effect_channels(layer)
        && !node::array(node::member(node::member(Some(layer), "d"), "paths"))
            .is_some_and(|p| !p.is_empty())
        && b.text.as_deref().is_some_and(|t| t.has_fonts())
    {
        let world = b.world(scope, layer, time, scale)?;
        let density = crate::text::continuous_raster_scale(&world);
        let active_fx = |fx_id: &str| layer_effects.passes.has_effect_instance(fx_id);
        let bucketed = b
            .text
            .as_deref_mut()
            .expect("checked above")
            .text_layer_effect_buckets(scope, layer, time, density, &active_fx)?;
        for what in b
            .text
            .as_deref_mut()
            .expect("checked above")
            .take_unsupported()
        {
            b.unsupported.push(Unsupported::layer(
                &comp_id.to_string_lossy(),
                layer,
                Feature::Text(what),
            ));
        }
        if let Some((fx_animators, buckets)) = bucketed {
            if buckets.is_empty() {
                return Ok(None);
            }
            let plane_matrix = if scope.is_3d_layer(layer)? {
                let world3d = scope.world3d(layer, time, false)?;
                scope.view_camera.map(|camera| {
                    let (cw, ch) = scope.comp_size();
                    camera.project_plane(&world3d, cw, ch)
                })
            } else {
                None
            };
            let camera_preview = b.camera_preview() && scope.view_camera.is_some();
            if buckets.len() == 1 {
                let (weights, quad) = buckets.into_iter().next().unwrap();
                let pairs: Vec<_> = fx_animators.iter().zip(weights.iter().copied()).collect();
                let bucket_effects = layer_effects
                    .passes
                    .with_text_animator_overrides(&pairs)
                    .map(|(passes, pad)| composite::PreparedEffects {
                        padding: pad,
                        backdrop: layer_effects.backdrop,
                        passes,
                    })
                    .unwrap_or_else(|| layer_effects.clone());
                let Some(draw) = place_layer_quad(
                    scope,
                    b,
                    layer,
                    &ty,
                    time,
                    (width, height),
                    scale,
                    1.0,
                    bucket_effects.padding,
                    text_texture(quad),
                    world,
                    plane_matrix,
                    camera_preview,
                )?
                else {
                    return Ok(None);
                };
                let masks = layer_masks(
                    scope,
                    b,
                    layer,
                    time,
                    scale,
                    width,
                    height,
                    has_masks && !source_owner,
                )?;
                let matte = if matted {
                    layer_matte(scope, b, layer, time, width, height, scale)?
                } else {
                    None
                };
                return Ok(Some(vec![node(composite::Node::Layer(
                    composite::LayerNode {
                        layer: id.clone(),
                        content: vec![draw],
                        masks,
                        effects: Some(bucket_effects),
                        matte,
                        blend,
                        alpha,
                        transition: transition.clone(),
                        dof,
                    },
                ))]));
            }
            let mut bucket_draws = Vec::with_capacity(buckets.len());
            for (weights, quad) in buckets {
                let pairs: Vec<_> = fx_animators.iter().zip(weights.iter().copied()).collect();
                let bucket_effects = layer_effects
                    .passes
                    .with_text_animator_overrides(&pairs)
                    .map(|(passes, pad)| composite::PreparedEffects {
                        padding: pad,
                        backdrop: layer_effects.backdrop,
                        passes,
                    })
                    .unwrap_or_else(|| layer_effects.clone());
                let Some(draw) = place_layer_quad(
                    scope,
                    b,
                    layer,
                    &ty,
                    time,
                    (width, height),
                    scale,
                    1.0,
                    bucket_effects.padding,
                    text_texture(quad),
                    world,
                    plane_matrix,
                    camera_preview,
                )?
                else {
                    continue;
                };
                bucket_draws.push(node(composite::Node::Layer(composite::LayerNode {
                    layer: id.clone(),
                    content: vec![draw],
                    masks: None,
                    effects: Some(bucket_effects),
                    matte: None,
                    blend: BlendMode::Normal,
                    alpha: 1.0,
                    transition: None,
                    dof: None,
                })));
            }
            if bucket_draws.is_empty() {
                return Ok(None);
            }
            let combined = Draw {
                layer: id.clone(),
                matrix: full,
                content: Content::Texture {
                    source: Source::Comp(Arc::new(CompPlan {
                        composition: comp_id.to_string_lossy(),
                        group: true,
                        width,
                        height,
                        background: Background::Transparent,
                        draws: bucket_draws,
                        view: b.level_view(scope, width, height, scale),
                    })),
                    uv: [0.0, 0.0, 1.0, 1.0],
                    alpha: 1.0,
                },
            };
            let masks = layer_masks(
                scope,
                b,
                layer,
                time,
                scale,
                width,
                height,
                has_masks && !source_owner,
            )?;
            let matte = if matted {
                layer_matte(scope, b, layer, time, width, height, scale)?
            } else {
                None
            };
            return Ok(Some(vec![node(composite::Node::Layer(
                composite::LayerNode {
                    layer: id.clone(),
                    content: vec![combined],
                    masks,
                    effects: None,
                    matte,
                    blend,
                    alpha,
                    transition: transition.clone(),
                    dof,
                },
            ))]));
        }
    }
    let draw = if let Some(run) = text_run {
        let slot = run.draws.len();
        let mut local = None;
        let result = layer_draw_with_padding(
            scope,
            b,
            layer,
            time,
            width,
            height,
            scale,
            alpha,
            padding,
            Some(DeferredText {
                paint: &mut run.paint,
                slot,
                local: &mut local,
            }),
            false,
        )?;
        if run.paint.is_queued(slot) {
            let clip = match padding {
                composite::effects::Padding::Pixels(margin) if b.precomp_depth == 0 => Some(
                    kurbo::Rect::new(0., 0., width.into(), height.into())
                        .inflate(margin.into(), margin.into()),
                ),
                _ => None,
            };
            run.pending = Some(TextDrawSlot::Pending {
                layer: id.clone(),
                alpha,
                local,
                clip,
            });
        }
        result
    } else {
        layer_draw_with_padding(
            scope,
            b,
            layer,
            time,
            width,
            height,
            scale,
            alpha,
            padding,
            None,
            !slow && !solo && !mblur.truthy(),
        )?
    };
    let Some(draw) = draw else {
        return Ok(None);
    };
    if slow {
        return wrap(scope, b, vec![draw], 1.0);
    }
    Ok(Some(vec![draw]))
}

/// `drawContent(L, T, W, H, alpha)`: the layer's content quad at `time`
/// through its world matrix, or its 2.5D plane, with `alpha` folded in.
#[allow(clippy::too_many_arguments)]
pub(crate) fn layer_draw<'d>(
    scope: &mut Scope<'_, 'd>,
    b: &mut Build<'_>,
    layer: &'d Node,
    time: f64,
    width: u32,
    height: u32,
    scale: (f64, f64),
    alpha: f64,
) -> JsResult<Option<Draw>> {
    // Shutter samples paint into the same bounded target individually. Source
    // captures, mattes, nested precomps and effects without a finite contract
    // retain their existing source until graph-wide ROI propagation is added.
    let padding = if scope.has_renderable_effects(layer, time)? {
        composite::effects::Padding::Full
    } else {
        composite::effects::Padding::NONE
    };
    layer_draw_with_padding(
        scope, b, layer, time, width, height, scale, alpha, padding, None, false,
    )
}

#[allow(clippy::too_many_arguments)]
fn layer_draw_with_padding<'d>(
    scope: &mut Scope<'_, 'd>,
    b: &mut Build<'_>,
    layer: &'d Node,
    time: f64,
    width: u32,
    height: u32,
    scale: (f64, f64),
    alpha: f64,
    padding: composite::effects::Padding,
    text: Option<DeferredText<'_>>,
    retain_local: bool,
) -> JsResult<Option<Draw>> {
    let mut geometry_key = None;
    let ty = js::layer_type(layer);
    let camera_preview = b.camera_preview() && scope.view_camera.is_some();
    if camera_preview
        && !b.record_projection
        && matches!(ty.as_ref(), "shape" | "solid")
        && b.compat
            .is_none_or(|raster| !raster.producing(crate::compat::CompatSource::RasterOverride))
        && !node::truthy(node::member(
            node::member(node::member(Some(layer), "d"), "extrusion"),
            "enabled",
        ))
        && text.is_none()
        && b.matte_depth == 0
        && b.forced_on.is_none()
        && b.reuse.as_ref().is_some_and(|r| r.geometry_active)
        && scope.is_3d_layer(layer)?
    {
        geometry_key = Some((
            crate::reuse::scope_key(scope, time),
            crate::reuse::address(layer),
            [
                u64::from(width),
                u64::from(height),
                scale.0.to_bits(),
                scale.1.to_bits(),
                b.origin.0.to_bits(),
                b.origin.1.to_bits(),
            ],
        ));
    }
    let cached = geometry_key
        .and_then(|key| b.reuse.as_ref()?.geometry.quads.get(&key))
        .filter(|entry| entry.quad.reusable_local());
    let (quad, world, plane_matrix) = if let Some(entry) = cached {
        (entry.quad.clone(), entry.affine, Some(entry.world))
    } else {
        let failures = b.failures.len();
        let unsupported = b.unsupported.len();
        let quad = if retain_local && text.is_none() {
            crate::reuse::local_quad(
                scope,
                b,
                layer,
                &ty,
                time,
                (width, height),
                scale,
                |scope, b| content_quad(scope, b, layer, time, width, height, scale, None),
            )?
        } else {
            content_quad(scope, b, layer, time, width, height, scale, text)?
        };
        let Some(quad) = quad else { return Ok(None) };
        let affine = b.world(scope, layer, time, scale)?;
        let mut plane_matrix = None;
        if let Some(key) = geometry_key
            && quad.reusable_local()
            && b.failures.len() == failures
            && b.unsupported.len() == unsupported
        {
            let world = scope.world3d(layer, time, false)?;
            b.reuse.as_mut().unwrap().geometry.quads.insert(
                key,
                crate::reuse::LayerGeometry {
                    quad: quad.clone(),
                    affine,
                    world,
                },
            );
            plane_matrix = Some(world);
        }
        (quad, affine, plane_matrix)
    };
    let plane_matrix = match (plane_matrix, scope.view_camera) {
        (Some(matrix), Some(camera)) => {
            let (w, h) = scope.comp_size();
            Some(camera.project_plane(&matrix, w, h))
        }
        _ => None,
    };
    place_layer_quad(
        scope,
        b,
        layer,
        &ty,
        time,
        (width, height),
        scale,
        alpha,
        padding,
        quad,
        world,
        plane_matrix,
        camera_preview,
    )
}

#[allow(clippy::too_many_arguments)]
fn place_layer_quad<'d>(
    scope: &mut Scope<'_, 'd>,
    b: &mut Build<'_>,
    layer: &'d Node,
    ty: &str,
    time: f64,
    (width, height): (u32, u32),
    scale: (f64, f64),
    alpha: f64,
    padding: composite::effects::Padding,
    mut quad: Quad,
    world: Mat2d,
    plane_matrix: Option<crate::space25d::Plane>,
    camera_preview: bool,
) -> JsResult<Option<Draw>> {
    if matches!(quad, Quad::Screen { .. })
        && b.source_raster.as_ref().is_some_and(|(comp, id, _)| {
            *comp == scope.comp.id().to_string_lossy() && *id == js::layer_id(layer)
        })
    {
        return Err(pm_eval::JsThrow {
            kind: "EffectInputError",
            message: "Screen-space content cannot supply an unclipped source raster".into(),
        });
    }
    // Clip the retained texels on the original local grid, after the size
    // anchor has been applied. Every shutter sample and intermediate pass
    // reaches here with its own transform and actual target dimensions.
    if !scope.is_3d_layer(layer)?
        && b.precomp_depth == 0
        && b.source_raster.is_none()
        && b.forced_on.is_none()
        && b.material.is_none()
        && !js::flag(layer, "matteSource")
        && let composite::effects::Padding::Pixels(margin) = padding
        && !clip_local_raster(
            &mut quad,
            world,
            kurbo::Rect::new(0., 0., width.into(), height.into())
                .inflate(margin.into(), margin.into()),
            b.interactive_rasters(),
        )
    {
        return Ok(None);
    }
    let id = js::layer_id(layer);
    let full = [f64::from(width), 0.0, 0.0, f64::from(height), 0.0, 0.0];
    if b.record_projection {
        let reusable_quad = match &quad {
            Quad::Solid { w, h, ax, ay, .. } => Some([*w, *h, *ax, *ay]),
            Quad::Texture {
                source,
                w,
                h,
                ax,
                ay,
                ..
            } if matches!(source, Source::Image { .. }) || b.raster_projection.is_some() => {
                Some([*w, *h, *ax, *ay])
            }
            _ => None,
        };
        if let Some(quad) = reusable_quad {
            let raster = match b.raster_projection.take() {
                Some(raster) => Some((raster, scope.size_anchor_offset(layer, time)?)),
                None => None,
            };
            b.plane_draw = Some(crate::reuse::PlaneDraw {
                affine: world,
                world: scope.world3d(layer, time, false)?,
                quad,
                raster,
            });
        }
    }
    let mut project = |w, h, ax, ay| -> JsResult<Option<crate::space25d::Plane>> {
        if let Some(matrix) = plane_matrix {
            Ok(Some(plane_at_origin(
                crate::space25d::fold(&matrix, scale, w, h, ax, ay),
                b.origin,
            )))
        } else {
            Ok(
                crate::space25d::projected(scope, layer, time, scale, w, h, ax, ay)?
                    .map(|p| plane_at_origin(p, b.origin)),
            )
        }
    };
    let draw = match quad {
        Quad::Solid {
            rgb,
            a,
            w,
            h,
            radius,
            ax,
            ay,
        } => {
            let alpha = alpha * a;
            let plane = project(w, h, ax, ay)?;
            // `NaN > 0` is false: a missing radius is none.
            let radius = if radius > 0.0 { radius } else { 0.0 };
            Draw {
                layer: id.clone(),
                matrix: mul(&world, &[w, 0.0, 0.0, h, -ax, -ay]),
                content: placed(
                    Content::Solid(Solid {
                        color: [rgb[0] * alpha, rgb[1] * alpha, rgb[2] * alpha, alpha],
                        size: [w, h],
                        radius: radius.min(w.abs() / 2.0).min(h.abs() / 2.0),
                    }),
                    plane,
                    None,
                ),
            }
        }
        Quad::Texture {
            source,
            w,
            h,
            ax,
            ay,
            uv,
        } => {
            let plane = project(w, h, ax, ay)?;
            // Moving the camera projects the prepared layer-space raster
            // directly. Building a new mip pyramid per visible quad would
            // spend most of the preview on GPU setup.
            let local_preview = camera_preview
                && plane.is_some()
                && matches!(
                    &source,
                    Source::Text(_)
                        | Source::Vector(_)
                        | Source::Shader(_)
                        | Source::Image { .. }
                        | Source::Video { .. }
                        | Source::Comp(_)
                );
            // Settled level-2 planes and media use the output-density sampler.
            let sampling = (!local_preview
                && (matches!(
                    ty,
                    "image" | "video" | "precomp" | "shader" | "extension"
                ) || (plane.is_some() && crate::sampling::is_level2(layer))))
            .then_some(b.sampling);
            Draw {
                layer: id.clone(),
                matrix: mul(&world, &[w, 0.0, 0.0, h, -ax, -ay]),
                content: placed(Content::Texture { source, uv, alpha }, plane, sampling),
            }
        }
        Quad::Screen { source } => Draw {
            layer: id.clone(),
            matrix: full,
            content: Content::Texture {
                source,
                uv: [0.0, 0.0, 1.0, 1.0],
                alpha,
            },
        },
        Quad::Device { source, rect } => device_draw(id, source, rect, alpha),
    };
    Ok(Some(draw))
}

/// A motion-blur sample of a 3D object layer at `time`: pushes the
/// enclosing pass's 3D state rebuilt at that time (today's
/// `compositionRuntime(PM, T + dt)`); [`pop_sample_3d`] removes it. Returns
/// whether a state was pushed (other layer types, or no enclosing pass).
pub(crate) fn push_sample_3d<'d>(
    scope: &mut Scope<'_, 'd>,
    b: &mut Build<'_>,
    layer: &'d Node,
    time: f64,
    width: u32,
    height: u32,
) -> JsResult<bool> {
    if pm_eval::parenting::Role3d::of(layer) != Some(pm_eval::parenting::Role3d::Object) {
        return Ok(false);
    }
    let Some(center) = b.pass3d.last() else {
        return Ok(false);
    };
    let ctx = center.at_time(
        scope,
        time,
        width,
        height,
        b.assets,
        b.options3d.view.as_ref(),
    )?;
    b.pass3d.push(ctx);
    Ok(true)
}

pub(crate) fn is_studio_3d_layer(layer: &pm_model::Node) -> bool {
    let is_object =
        pm_eval::parenting::Role3d::of(layer) == Some(pm_eval::parenting::Role3d::Object);
    let ty = js::layer_type(layer);
    let is_extruded = matches!(ty.as_str(), "text" | "shape")
        && node::truthy(node::member(Some(layer), "threeD"))
        && node::truthy(node::member(
            node::member(node::member(Some(layer), "d"), "extrusion"),
            "enabled",
        ));
    is_object || is_extruded
}

pub(crate) fn uses_studio_3d(b: &Build<'_>, layer: &pm_model::Node) -> bool {
    b.options3d.studio.is_some() && is_studio_3d_layer(layer)
}

/// Cap motion-blur shutter samples for Studio 3D layers to the composition's
/// `studioQuality.motionBlurSamples` (default 2, matching the production preset)
/// so 3D exports do not multiply full path-traced frames by 16–20x.
fn studio_layer_motion_blur(
    comp: &pm_model::Node,
    layer: &pm_model::Node,
    blur: crate::motion::Blur,
) -> crate::motion::Blur {
    if !is_studio_3d_layer(layer) {
        return blur;
    }
    let quality = node::member(Some(comp), "studioQuality");
    let cap = node::member(quality, "motionBlurSamples")
        .map(|v| node::to_number(Some(v)))
        .filter(|n| n.is_finite() && *n >= 1.0)
        .map(|n| (n.floor() as u32).clamp(1, crate::motion::MAX_SAMPLES))
        .unwrap_or(2);
    crate::motion::Blur {
        samples: blur.samples.min(cap),
        ..blur
    }
}

/// Removes the state [`push_sample_3d`] pushed.
pub(crate) fn pop_sample_3d(b: &mut Build<'_>) {
    b.pass3d.pop();
}

/// `content` as it is, or wrapped with its plane and resampler.
fn placed(
    content: Content,
    plane: Option<crate::space25d::Plane>,
    level2: Option<crate::sampling::Sampling>,
) -> Content {
    if plane.is_none() && level2.is_none() {
        return content;
    }
    Content::Placed(Box::new(Placed {
        content,
        plane,
        level2,
    }))
}

/// The layer's masks for its node (`None` when nothing is masked). The
/// path route's coverage canvas is the `width × height` output.
#[allow(clippy::too_many_arguments)]
fn layer_masks<'d>(
    scope: &mut Scope<'_, 'd>,
    b: &mut Build<'_>,
    layer: &'d Node,
    time: f64,
    scale: (f64, f64),
    width: u32,
    height: u32,
    has_masks: bool,
) -> JsResult<Option<composite::Masks>> {
    if !has_masks {
        return Ok(None);
    }
    let world = b.world(scope, layer, time, scale)?;
    let plane = if scope.is_3d_layer(layer)? {
        let h = scope.plane_matrix(layer, time, false)?;
        let (sx, sy) = scale;
        Some([
            h[0] * sx,
            h[1] * sy,
            h[2],
            h[3] * sx,
            h[4] * sy,
            h[5],
            h[6] * sx,
            h[7] * sy,
            h[8],
        ])
        .map(|p| plane_at_origin(p, b.origin))
    } else {
        None
    };
    match composite::build::masks(scope, layer, time, world, plane, width, height)? {
        composite::build::MaskRoute::Unmasked => Ok(None),
        composite::build::MaskRoute::Parametric(m) | composite::build::MaskRoute::Path(m) => {
            Ok(Some(m))
        }
    }
}

/// `applyTrackMatte`: the matte source rendered alone (`renderProject`
/// with `mattePass`, `explicitLayers`, and `{ ...source, on: true }`), or
/// `None` when the source is missing or the matte depth limit is reached.
#[allow(clippy::too_many_arguments)]
fn layer_matte<'d>(
    scope: &mut Scope<'_, 'd>,
    b: &mut Build<'_>,
    layer: &'d Node,
    time: f64,
    width: u32,
    height: u32,
    scale: (f64, f64),
) -> JsResult<Option<composite::Matte>> {
    let source = composite::build::matte_source(scope, layer);
    let (luma, inverted) = composite::build::matte_mode(scope, layer, time)?;
    let Some(source) = source else {
        return Ok(None);
    };
    if b.matte_depth >= composite::MATTE_MAX_DEPTH {
        return Ok(None);
    }
    b.matte_depth += 1;
    let outer = b.forced_on.replace(source as *const Node);
    let pass = matte_pass(scope, b, source, time, width, height, scale);
    b.forced_on = outer;
    b.matte_depth -= 1;
    Ok(Some(composite::Matte {
        luma,
        inverted,
        source: Box::new(pass),
    }))
}

/// One layer rendered alone into a transparent target in its parent's
/// pixel space (the matte pass). Solo and matte-source skipping do not
/// apply.
fn matte_pass<'d>(
    scope: &mut Scope<'_, 'd>,
    b: &mut Build<'_>,
    source: &'d Node,
    time: f64,
    width: u32,
    height: u32,
    scale: (f64, f64),
) -> CompPlan {
    let mut plan = CompPlan {
        composition: scope.comp.id().to_string_lossy(),
        group: true,
        width,
        height,
        background: Background::Transparent,
        draws: Vec::new(),
        view: b.level_view(scope, width, height, scale),
    };
    let all = [source];
    let solo = js::flag(source, "solo");
    match draw_layer(
        scope, b, source, time, width, height, scale, solo, &all, None,
    ) {
        Ok(Some(draws)) => plan.draws.extend(draws),
        Ok(None) => {}
        Err(e) => {
            let comp = scope.comp.clone();
            layer_failure(b, &comp, source, e.to_string());
        }
    }
    plan
}

fn clip_local_raster(
    quad: &mut Quad,
    world: Mat2d,
    viewport: kurbo::Rect,
    keep_small_raster: bool,
) -> bool {
    if let Quad::Texture {
        source,
        w,
        h,
        ax,
        ay,
        ..
    } = quad
    {
        let old = match source {
            Source::Vector(v) => match &**v {
                crate::vector::VectorSource::Scene { rect, .. } => Some(*rect),
                _ => None,
            },
            Source::Text(p) => Some(pm_vector::render::scene::PixelRect::new(
                p.crop[0] as i32,
                p.crop[1] as i32,
                p.width(),
                p.height(),
            )),
            _ => None,
        };
        if let Some(old) = old {
            let sx = *w / old.width as f64;
            let sy = *h / old.height as f64;
            let map = kurbo::Affine::new(world)
                * kurbo::Affine::translate((-*ax, -*ay))
                * kurbo::Affine::scale_non_uniform(sx, sy)
                * kurbo::Affine::translate((-(old.x as f64), -(old.y as f64)));
            let Some(rect) = crate::raster_roi::visible(old, map, viewport) else {
                return false;
            };
            if keep_small_raster && old.area() <= 256 * 1024 {
                return true;
            }
            *ax -= (rect.x - old.x) as f64 * sx;
            *ay -= (rect.y - old.y) as f64 * sy;
            *w = rect.width as f64 * sx;
            *h = rect.height as f64 * sy;
            match source {
                Source::Vector(v) => {
                    if let crate::vector::VectorSource::Scene { rect: r, .. } = Arc::make_mut(v) {
                        *r = rect;
                    }
                }
                Source::Text(p) => p.retain_rect(rect),
                _ => unreachable!(),
            }
        }
    }
    true
}

/// `scaledWorld(L, T, W, H)`: the output origin is the preview viewport's
/// (`(world[4] − viewport.x) × sx`, as `x · sx − origin`).
fn scaled_world<'d>(
    scope: &mut Scope<'_, 'd>,
    layer: &'d Node,
    time: f64,
    scale: (f64, f64),
    origin: (f64, f64),
) -> JsResult<Mat2d> {
    let w = scope.world_matrix(layer, time)?;
    let (sx, sy) = scale;
    Ok(at_origin(
        [
            w[0] * sx,
            w[1] * sy,
            w[2] * sx,
            w[3] * sy,
            w[4] * sx,
            w[5] * sy,
        ],
        origin,
    ))
}

#[derive(Clone)]
pub(crate) enum Quad {
    Solid {
        rgb: [f64; 3],
        a: f64,
        w: f64,
        h: f64,
        radius: f64,
        ax: f64,
        ay: f64,
    },
    Texture {
        source: Source,
        w: f64,
        h: f64,
        ax: f64,
        ay: f64,
        uv: [f64; 4],
    },
    /// Screen-space content covering the whole target (3D layers).
    Screen { source: Source },
    /// Target-space content covering exactly `rect` (x, y, width, height):
    /// level 2 vectors, and level 2 text drawn at output resolution.
    Device { source: Source, rect: [f64; 4] },
}

/// `contentQuad(L, T, W, H)`: `nativeContentQuad` plus the size anchor.
#[allow(clippy::too_many_arguments)]
fn content_quad<'d>(
    scope: &mut Scope<'_, 'd>,
    b: &mut Build<'_>,
    layer: &'d Node,
    time: f64,
    width: u32,
    height: u32,
    scale: (f64, f64),
    text: Option<DeferredText<'_>>,
) -> JsResult<Option<Quad>> {
    let quad = native_content_quad(scope, b, layer, time, width, height, scale, text)?;
    let Some(mut quad) = quad else {
        return Ok(None);
    };
    if matches!(quad, Quad::Screen { .. } | Quad::Device { .. }) {
        return Ok(Some(quad));
    }
    quad.offset_anchor(scope.size_anchor_offset(layer, time)?);
    Ok(Some(quad))
}

impl Quad {
    fn reusable_local(&self) -> bool {
        match self {
            Self::Solid { .. } => true,
            Self::Texture { source, .. } => match source {
                Source::Text(_) | Source::Vector(_) => true,
                Source::Shader(source) => {
                    if let crate::shader_layers::ProgramRef::Code { key, .. } = &source.program {
                        source.scene_error.is_none()
                            && !crate::shader_layers::translate::native_failed(key)
                    } else {
                        false
                    }
                }
                _ => false,
            },
            _ => false,
        }
    }

    fn offset_anchor(&mut self, offset: pm_eval::anchor::Offset) {
        if offset.x != 0.0 || offset.y != 0.0 {
            match self {
                Self::Solid { ax, ay, .. } | Self::Texture { ax, ay, .. } => {
                    *ax -= offset.x;
                    *ay -= offset.y;
                }
                _ => {}
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn native_content_quad<'d>(
    scope: &mut Scope<'_, 'd>,
    b: &mut Build<'_>,
    layer: &'d Node,
    time: f64,
    width: u32,
    height: u32,
    scale: (f64, f64),
    text: Option<DeferredText<'_>>,
) -> JsResult<Option<Quad>> {
    let ty = js::layer_type(layer);
    let camera_preview = b.camera_preview() && scope.view_camera.is_some();
    let comp_id = scope.comp.id().to_string_lossy();
    if let Some(settings) = b.options3d.studio {
        let extrusion = node::member(node::member(Some(layer), "d"), "extrusion");
        if matches!(ty.as_str(), "text" | "shape")
            && node::truthy(node::member(Some(layer), "threeD"))
            && node::truthy(node::member(extrusion, "enabled"))
        {
            return Ok(Some(Quad::Screen {
                source: Source::Object3d(Box::new(Object3dPlan {
                    layer: js::layer_id(layer),
                    scene: std::sync::Arc::new(crate::scene3d::Scene3d::empty(width, height)),
                    kind: crate::scene3d::Render3d::Studio {
                        request: crate::scene3d::provider::SceneRequest {
                            composition: comp_id.clone(),
                            revision: settings.revision,
                            ticks: crate::compat::ticks_of(time).get(),
                            width,
                            height,
                            still: None,
                        },
                        settings: settings.for_shutter(b.studio_sample),
                        final_output: b.options3d.studio_final,
                        shutter_samples: b.studio_shutters,
                    },
                })),
            }));
        }
    }
    // What today's preview crop measured of a plain text layer, handed to
    // its native draw below instead of measured again.
    let mut measured = None;
    let answer = compat_quad(scope, b, layer, &ty, time, scale, &mut measured)?;
    if b.compat_probe_only && ty != "precomp" {
        return Ok(None);
    }
    if let Some(quad) = answer {
        return Ok(quad);
    }
    let (wf, hf) = b
        .source_raster
        .as_ref()
        .filter(|(comp, id, _)| {
            *comp == scope.comp.id().to_string_lossy() && *id == js::layer_id(layer)
        })
        .map_or((f64::from(width), f64::from(height)), |(_, _, raster)| {
            (raster.bounds.width, raster.bounds.height)
        });
    let d = scope.ev.resolve_drawn_content(scope.comp, layer, time)?;
    match ty.as_str() {
        "shape" => {
            let on_plane = scope.is_3d_layer(layer)?;
            // Shapes and editable paths are analytic coverage at every
            // compatibility level, in 2D, in a 3D group and as explicit 3D:
            // a local Canvas raster resampled through the layer transform
            // lost up to 18% of their area against the references (PM-510).
            if on_plane {
                let mut plan = |scope: &mut Scope<'_, 'd>, world: &Mat2d, target| {
                    crate::vector::plan_shape(scope, layer, &d, time, world, target)
                };
                let playback =
                    b.interactive_rasters() && b.source_raster.is_none() && b.material.is_none();
                return local_level2(
                    scope,
                    layer,
                    time,
                    scale,
                    b.origin,
                    pm_vector::render::scene::PixelRect::new(0, 0, width, height),
                    playback,
                    camera_preview,
                    b.record_projection.then_some(&mut b.raster_projection),
                    &mut plan,
                );
            }
            let world = vector_world(scope, b, layer, time, scale)?;
            let target = pm_vector::render::scene::PixelRect::new(0, 0, width, height);
            if b.interactive_rasters()
                && b.source_raster.is_none()
                && b.material.is_none()
                && b.matte_depth == 0
                && !js::flag(layer, "matteSource")
                && !scope.has_renderable_effects(layer, time)?
                && playback_shape_route(&world)
            {
                return playback_shape(
                    scope,
                    layer,
                    &d,
                    time,
                    &world,
                    target,
                    b.record_projection.then_some(&mut b.raster_projection),
                );
            }
            let quad = crate::vector::plan_shape(scope, layer, &d, time, &world, target)?;
            Ok(quad.map(device_quad))
        }
        "solid" => {
            // The inspector edits and animates `radius` on solids
            // (SOLID-RADIUS-1): the corners are rounded as authored.
            let color = js::string(js::get(&d, "color"));
            let c = pm_color::standard::parse_hex(&color);
            Ok(Some(Quad::Solid {
                rgb: c.rgb,
                a: c.alpha,
                w: js::or_number(js::get(&d, "w"), wf),
                h: js::or_number(js::get(&d, "h"), hf),
                radius: js::get(&d, "radius").to_number(),
                ax: 0.0,
                ay: 0.0,
            }))
        }
        "image" | "video" => {
            let asset_id = js::string(js::get(&d, "asset"));
            let root = scope.comp.root();
            let Some(record) = node::member(node::member(Some(root), "assets"), &asset_id) else {
                return Ok(None);
            };
            let Some(path) = b.assets.path(&asset_id, Some(record)) else {
                // Not offline yet: its file is still being looked up.
                if b.assets.resolving(&asset_id) {
                    return Ok(None);
                }
                // Frames that isolate failing layers (the viewer, agent
                // stills) draw the Media Offline card in the layer's box;
                // exports never do (the job refuses offline originals).
                if b.offline_cards {
                    let file =
                        js::member_string(record, "name").unwrap_or_else(|| asset_id.clone());
                    let bw = js::or_number(js::get(&d, "w"), wf);
                    let bh = js::or_number(js::get(&d, "h"), hf);
                    if let Some(card) = offline_card(
                        scope,
                        b,
                        layer,
                        time,
                        scale,
                        (width, height),
                        (bw, bh),
                        &file,
                    )? {
                        return Ok(card);
                    }
                }
                b.failures.push(LayerFailure {
                    composition: comp_id,
                    layer: js::layer_id(layer),
                    message: format!("media for asset {asset_id} is offline"),
                });
                return Ok(None);
            };
            let rec = |k: &str| node::js_value_opt(node::member(Some(record), k));
            let format = js::string(&rec("format")).to_ascii_lowercase();
            if ty == "image" && format == "svg" {
                // Every SVG image is drawn at output resolution (`vector::svg`).
                // A document Chromium shows as a broken `<img>` paints nothing.
                let drawable = pm_media::image::svg::broken_image_file(&path)
                    .map_err(|e| format!("{}: {e}", path.display()))
                    .and_then(|broken| {
                        if broken {
                            return Ok(None);
                        }
                        crate::vector::svg::document(&path)
                            .map(|(doc, _)| Some(doc.unsupported_feature().is_some()))
                    });
                match drawable {
                    Ok(Some(unsupported)) => {
                        if unsupported {
                            b.svg_layers.push(SvgLayer {
                                path: path.clone(),
                                composition: comp_id.clone(),
                                layer: js::layer_id(layer),
                            });
                        }
                    }
                    Ok(None) => return Ok(None),
                    Err(message) => {
                        b.failures.push(LayerFailure {
                            composition: comp_id,
                            layer: js::layer_id(layer),
                            message,
                        });
                        return Ok(None);
                    }
                }
                // `const bw = d.w || W, bh = d.h || H` with the asset's
                // `w`/`h` (its natural size, persisted).
                let sw = js::or_number(&rec("w"), 1.0);
                let sh = js::or_number(&rec("h"), 1.0);
                let bw = js::or_number(js::get(&d, "w"), wf);
                let bh = js::or_number(js::get(&d, "h"), hf);
                let uv = fit_uv(&js::string(js::get(&d, "fit")), sw, sh, bw, bh);
                let target = pm_vector::render::scene::PixelRect::new(0, 0, width, height);
                // Frames while playing reproject a cached source raster.
                let playback = b.sampling == crate::sampling::Sampling::Playback;
                // The document parsed above; a planning error is one there.
                let mut plan = |_: &mut Scope<'_, 'd>, world: &Mat2d, target| {
                    Ok(
                        crate::vector::svg::plan_svg(&path, bw, bh, uv, world, target, playback)
                            .ok()
                            .flatten()
                            .map(|q| *q),
                    )
                };
                if scope.is_3d_layer(layer)? {
                    return local_level2(
                        scope,
                        layer,
                        time,
                        scale,
                        b.origin,
                        target,
                        (b.read_ahead || playback)
                            && !b.final_output
                            && b.source_raster.is_none()
                            && b.material.is_none(),
                        camera_preview,
                        None,
                        &mut plan,
                    );
                }
                let world = vector_world(scope, b, layer, time, scale)?;
                return match crate::vector::svg::plan_svg(
                    &path, bw, bh, uv, &world, target, playback,
                ) {
                    Ok(quad) => Ok(quad.map(|q| device_quad(*q))),
                    Err(message) => {
                        b.failures.push(LayerFailure {
                            composition: comp_id,
                            layer: js::layer_id(layer),
                            message,
                        });
                        Ok(None)
                    }
                };
            }
            let sequence = crate::footage::is_sequence(record);
            let mut interpret = crate::footage::interpretation(record);
            let mut path = path;
            // Drawn from a proxy or optimized copy: the interpretation as
            // the copy carries it, or the original when it can't.
            if let Some(original) = b.assets.original(&asset_id).filter(|o| *o != path) {
                let i = interpret.take().unwrap_or_default();
                interpret = match crate::footage::for_copy(i, &path, &original, sequence) {
                    crate::footage::CopyReading::Copy(i) => i,
                    crate::footage::CopyReading::Original(i) => {
                        path = original;
                        Some(i)
                    }
                };
            }
            if ty == "video"
                && let Some(manifest) = crate::media::native_sequence(&path)
            {
                return sequence_frame(
                    scope,
                    b,
                    layer,
                    time,
                    scale,
                    (width, height),
                    (wf, hf),
                    &d,
                    record,
                    asset_id,
                    &manifest,
                );
            }
            if sequence {
                match crate::media::sequence_rendition(&path) {
                    Ok(true) => {}
                    Ok(false) => {
                        b.unsupported.push(Unsupported::layer(
                            &comp_id,
                            layer,
                            Feature::ImageSequence,
                        ));
                        return Ok(None);
                    }
                    Err(message) => {
                        b.failures.push(LayerFailure {
                            composition: comp_id,
                            layer: js::layer_id(layer),
                            message,
                        });
                        return Ok(None);
                    }
                }
            }
            let sw = js::or_number(&rec("w"), 1.0);
            let sh = js::or_number(&rec("h"), 1.0);
            let bw = js::or_number(js::get(&d, "w"), wf);
            let bh = js::or_number(js::get(&d, "h"), hf);
            let fit = js::string(js::get(&d, "fit"));
            let uv = fit_uv(&fit, sw, sh, bw, bh);
            let source = if ty == "video" {
                // Inside motion-blur samples video keeps the center time's
                // frame (`crate::motion`).
                let at = b.video_center.unwrap_or(time);
                let st = scope.source_time(layer, at, Some(&mut b.retime))?;
                let rate = interpret.as_ref().and_then(|i| i.frame_rate);
                // Native selection uses the source's PTS (or conformed
                // grid) and holds its last frame. Browser seek padding
                // hid valid frames and made preview differ from export.
                // A sequence's rendition shows the slot its files show
                // (`pm_media::image::sequence::sequence_slot`), at the
                // conformed rate when there is one.
                let time = sequence
                    .then(|| crate::media::sequence_playback_time(record, st, rate))
                    .flatten()
                    .unwrap_or_else(|| js::max(0.0, st));
                Source::Video {
                    level2: crate::sampling::is_level2(layer),
                    sequence,
                    asset: asset_id,
                    path,
                    time,
                    interpret,
                    composition_rate: scope.comp.rate().map_or(pm_time::Rate::FPS_30, |r| r.rate),
                }
            } else {
                Source::Image {
                    asset: asset_id,
                    path,
                    interpret,
                    ahead: Arc::from([]),
                    card_when_unreadable: false,
                    sequence_size: None,
                }
            };
            Ok(Some(Quad::Texture {
                source,
                w: bw,
                h: bh,
                ax: bw / 2.0,
                ay: bh / 2.0,
                uv,
            }))
        }
        "precomp" => {
            if b.precomp_depth >= PRECOMP_MAX_DEPTH {
                return Ok(None);
            }
            if b.nests_too_many(scope.comp, layer) {
                return Ok(None);
            }
            let root = scope.comp.root();
            let Some((sub_id, _)) = capability::precomp_target(root, layer) else {
                return Ok(None);
            };
            let cw = node::to_number(scope.comp.member("w"));
            let ch = node::to_number(scope.comp.member("h"));
            let w = js::max(1.0, or_chain(js::get(&d, "w"), cw, wf));
            let hh = js::max(1.0, or_chain(js::get(&d, "h"), ch, hf));
            let sub = match Comp::in_root(root, &sub_id, scope.comp.revision()) {
                Ok(c) => c,
                Err(_) => return Ok(None),
            };
            let continuous = crate::sampling::is_level2(layer)
                || node::truthy(node::member(Some(layer), "continuousRaster"));
            let is_source_raster = b.source_raster.as_ref().is_some_and(|(comp, id, _)| {
                *comp == scope.comp.id().to_string_lossy() && *id == js::layer_id(layer)
            });
            let (raw_dx, raw_dy) = if continuous && !is_source_raster && !camera_preview {
                let offset = scope.size_anchor_offset(layer, time)?;
                let (ax, ay) = (-offset.x, -offset.y);
                let d_xy = match crate::space25d::projected(scope, layer, time, scale, w, hh, ax, ay)? {
                    Some(plane) => match crate::space25d::corner_density(&plane) {
                        Some((du, dv)) => (du / w.max(1e-9), dv / hh.max(1e-9)),
                        None => scale,
                    },
                    None => {
                        let m = scope.world_matrix(layer, time)?;
                        (
                            (m[0] * scale.0).hypot(m[1] * scale.1),
                            (m[2] * scale.0).hypot(m[3] * scale.1),
                        )
                    }
                };
                (
                    if d_xy.0.is_finite() { js::max(scale.0, d_xy.0) } else { scale.0 },
                    if d_xy.1.is_finite() { js::max(scale.1, d_xy.1) } else { scale.1 },
                )
            } else {
                scale
            };

            let full_tw_uncapped = js::max(2.0, js::round(w * raw_dx));
            let full_th_uncapped = js::max(2.0, js::round(hh * raw_dy));
            let oversize_w = (f64::from(width) * 1.15).max(2048.0);
            let oversize_h = (f64::from(height) * 1.15).max(2048.0);

            // When a continuously-rasterized precomp is zoomed far past the
            // parent viewport (e.g. a 2425% scale-in), render only the visible
            // sub-window instead of allocating a giant full-canvas texture.
            let sub_has_screen3d = sub.layers().iter().any(|child| {
                pm_eval::parenting::Role3d::of(child).is_some()
                    || (js::layer_type(child) == "extension" && {
                        let def = node::string(node::member(
                            node::member(Some(child), "d"),
                            "definition",
                        ))
                        .map(pm_model::JsString::to_string_lossy)
                        .unwrap_or_default();
                        def == crate::scene3d::legacy::SCENE3D_DEFINITION
                            || b.options3d.mesh_definitions.contains_key(&def)
                    })
            });
            let try_window = continuous
                && !is_source_raster
                && b.source_raster.is_none()
                && b.material.is_none()
                && !sub_has_screen3d
                && (full_tw_uncapped > oversize_w || full_th_uncapped > oversize_h)
                && !scope.has_renderable_effects(layer, time)?;

            let windowed_rect = if try_window {
                let offset = scope.size_anchor_offset(layer, time)?;
                let sub_has_fx = sub.layers().iter().any(|child| {
                    let is_source = node::string(node::member(Some(child), "effectSpace"))
                        .is_some_and(|s| s.as_bytes() == b"source");
                    !is_source
                        && node::array(node::member(Some(child), "fx"))
                            .is_some_and(|fx| !fx.is_empty())
                });
                let pad = 8.0 + if sub_has_fx { 128.0 } else { 0.0 };
                let vw = f64::from(width);
                let vh = f64::from(height);
                let vp_corners = [
                    [-pad, -pad],
                    [vw + pad, -pad],
                    [vw + pad, vh + pad],
                    [-pad, vh + pad],
                ];
                let local_bounds = if scope.is_3d_layer(layer)? {
                    crate::space25d::projected(scope, layer, time, scale, w, hh, -offset.x, -offset.y)?
                        .map(|p| plane_at_origin(p, b.origin))
                        .and_then(|p| pm_eval::space3d::inverse_plane(&p))
                        .and_then(|inv| {
                            let mut lo = [f64::INFINITY; 2];
                            let mut hi = [f64::NEG_INFINITY; 2];
                            for [px, py] in vp_corners {
                                let denom = inv[2] * px + inv[5] * py + inv[8];
                                if !denom.is_finite() || denom <= 1e-6 {
                                    return None;
                                }
                                let lx = ((inv[0] * px + inv[3] * py + inv[6]) / denom) * w;
                                let ly = ((inv[1] * px + inv[4] * py + inv[7]) / denom) * hh;
                                if !(lx.is_finite() && ly.is_finite()) {
                                    return None;
                                }
                                lo[0] = lo[0].min(lx);
                                lo[1] = lo[1].min(ly);
                                hi[0] = hi[0].max(lx);
                                hi[1] = hi[1].max(ly);
                            }
                            Some((lo, hi))
                        })
                } else {
                    let world = b.world(scope, layer, time, scale)?;
                    let m = mul(&world, &[1.0, 0.0, 0.0, 1.0, offset.x, offset.y]);
                    let det = m[0] * m[3] - m[1] * m[2];
                    if det.is_finite() && det.abs() > 1e-12 {
                        let mut lo = [f64::INFINITY; 2];
                        let mut hi = [f64::NEG_INFINITY; 2];
                        for [px, py] in vp_corners {
                            let dx = px - m[4];
                            let dy = py - m[5];
                            let lx = (m[3] * dx - m[2] * dy) / det;
                            let ly = (-m[1] * dx + m[0] * dy) / det;
                            lo[0] = lo[0].min(lx);
                            lo[1] = lo[1].min(ly);
                            hi[0] = hi[0].max(lx);
                            hi[1] = hi[1].max(ly);
                        }
                        Some((lo, hi))
                    } else {
                        None
                    }
                };
                if let Some((lo, hi)) = local_bounds {
                    let u0 = lo[0].clamp(0.0, w);
                    let v0 = lo[1].clamp(0.0, hh);
                    let u1 = hi[0].clamp(0.0, w);
                    let v1 = hi[1].clamp(0.0, hh);
                    if u1 <= u0 + 1e-6 || v1 <= v0 + 1e-6 {
                        return Ok(None);
                    }
                    let playback = !b.final_output
                        && (b.read_ahead || b.sampling == crate::sampling::Sampling::Playback);
                    let max_edge = if playback {
                        f64::from(width.max(height)).mul_add(1.25, 256.0).clamp(2048.0, 4096.0)
                    } else {
                        (f64::from(width.max(height)) * 2.0).clamp(8192.0, crate::sampling::MAX_TARGET)
                    };
                    let mut eff_dx = raw_dx;
                    let mut eff_dy = raw_dy;
                    let raw_win_w = (u1 - u0) * eff_dx;
                    let raw_win_h = (v1 - v0) * eff_dy;
                    let peak = raw_win_w.max(raw_win_h);
                    if peak > max_edge && peak.is_finite() {
                        let shrink = max_edge / peak;
                        eff_dx *= shrink;
                        eff_dy *= shrink;
                    }
                    let full_tw = (w * eff_dx).max(2.0);
                    let full_th = (hh * eff_dy).max(2.0);
                    let full_tw_lim = full_tw.floor().max(2.0);
                    let full_th_lim = full_th.floor().max(2.0);
                    let mut x0 = (u0 * eff_dx).floor().clamp(0.0, (full_tw_lim - 2.0).max(0.0));
                    let mut y0 = (v0 * eff_dy).floor().clamp(0.0, (full_th_lim - 2.0).max(0.0));
                    let mut x1 = (u1 * eff_dx).ceil().clamp(x0 + 2.0, full_tw_lim);
                    let mut y1 = (v1 * eff_dy).ceil().clamp(y0 + 2.0, full_th_lim);
                    // Snap playback window dimensions to 64px buckets so animated
                    // scale-ins reuse the same GPU target in TargetPool every frame.
                    if playback {
                        let snap = |start: &mut f64, end: &mut f64, lim: f64| {
                            let target_len = ((*end - *start) / 64.0).ceil() * 64.0;
                            let len = target_len.clamp(2.0, lim.min(max_edge.floor()));
                            if *start + len <= lim {
                                *end = *start + len;
                            } else {
                                *end = lim;
                                *start = (lim - len).max(0.0);
                            }
                        };
                        snap(&mut x0, &mut x1, full_tw_lim);
                        snap(&mut y0, &mut y1, full_th_lim);
                    }
                    let win_w = (x1 - x0).round().clamp(2.0, crate::sampling::MAX_TARGET) as u32;
                    let win_h = (y1 - y0).round().clamp(2.0, crate::sampling::MAX_TARGET) as u32;
                    Some((x0, y0, win_w, win_h, full_tw, full_th))
                } else {
                    None
                }
            } else {
                None
            };

            let child_time = scope.source_time(layer, time, Some(&mut b.retime))?;
            let child_time = crate::retime::keep_frame_rate(layer, &sub, child_time);
            // The child's video frames follow the center time of this level
            // inside motion-blur samples.
            let outer_center = b.video_center;
            if let Some(center) = outer_center {
                let c = scope.source_time(layer, center, Some(&mut b.retime))?;
                b.video_center = Some(crate::retime::keep_frame_rate(layer, &sub, c));
            }

            if let Some((ox, oy, win_w, win_h, full_tw, full_th)) = windowed_rect {
                let cw_sub = node::to_number(sub.member("w"));
                let ch_sub = node::to_number(sub.member("h"));
                let or_dim = |v: f64, f: f64| if v.is_nan() || v == 0.0 { f } else { v };
                let inner_scale = (
                    full_tw / js::max(1.0, or_dim(cw_sub, w)),
                    full_th / js::max(1.0, or_dim(ch_sub, hh)),
                );
                b.precomp_depth += 1;
                b.nest();
                let outer_origin = std::mem::replace(&mut b.origin, (ox, oy));
                let outer_windowed = std::mem::replace(&mut b.windowed, true);
                let project = scope.project;
                let inner = {
                    let mut inner_scope = Scope::new(&mut *scope.ev, &sub, project);
                    inner_scope.memoize_transforms();
                    comp_pass(
                        &mut inner_scope,
                        b,
                        child_time,
                        win_w,
                        win_h,
                        inner_scale,
                        true,
                        None,
                    )
                };
                b.precomp_depth -= 1;
                b.origin = outer_origin;
                b.windowed = outer_windowed;
                b.video_center = outer_center;
                let local_x0 = (ox / full_tw) * w;
                let local_y0 = (oy / full_th) * hh;
                let local_w = (f64::from(win_w) / full_tw) * w;
                let local_h = (f64::from(win_h) / full_th) * hh;
                return Ok(Some(Quad::Texture {
                    source: Source::Comp(Arc::new(inner)),
                    w: local_w,
                    h: local_h,
                    ax: -local_x0,
                    ay: -local_y0,
                    uv: [0.0, 0.0, 1.0, 1.0],
                }));
            }

            let (tw, th) = if continuous && !camera_preview {
                let density = if is_source_raster {
                    scale
                } else {
                    crate::sampling::precomp_density(scope, layer, time, scale, w, hh)?
                };
                (
                    js::max(2.0, js::round(w * js::max(scale.0, density.0))),
                    js::max(2.0, js::round(hh * js::max(scale.1, density.1))),
                )
            } else {
                (
                    js::max(2.0, js::round(w * scale.0)),
                    js::max(2.0, js::round(hh * scale.1)),
                )
            };
            if !(tw.is_finite() && th.is_finite()) {
                b.video_center = outer_center;
                b.failures.push(LayerFailure {
                    composition: comp_id,
                    layer: js::layer_id(layer),
                    message: format!("precomp target {tw}×{th} is outside 2..16384"),
                });
                return Ok(None);
            }
            // In interactive viewer frames (not final export), a grazing 3D
            // precomp whose horizon crosses the viewport cannot use the
            // sub-window fast path; cap its fallback target so corner_density
            // near w -> 0 cannot allocate a 16384x16384 (2 GiB) working target.
            let target_cap = if !b.final_output && scope.is_3d_layer(layer)? {
                (f64::from(width.max(height)) * 2.0).clamp(2048.0, 4096.0)
            } else {
                crate::sampling::MAX_TARGET
            };
            let (tw, th) = (
                tw.min(target_cap) as u32,
                th.min(target_cap) as u32,
            );
            let inner_scale = derived_scale(&sub, tw, th);
            b.precomp_depth += 1;
            b.nest();
            // A precomp renders its own target from its own origin (today's
            // preview viewport applies only to the open composition's
            // canvas).
            let outer_origin = std::mem::replace(&mut b.origin, (0.0, 0.0));
            let outer_windowed = std::mem::take(&mut b.windowed);
            let project = scope.project;
            let inner = {
                let mut inner_scope = Scope::new(&mut *scope.ev, &sub, project);
                inner_scope.memoize_transforms();
                comp_pass(
                    &mut inner_scope,
                    b,
                    child_time,
                    tw,
                    th,
                    inner_scale,
                    true,
                    None,
                )
            };
            b.precomp_depth -= 1;
            b.origin = outer_origin;
            b.windowed = outer_windowed;
            b.video_center = outer_center;
            Ok(Some(Quad::Texture {
                source: Source::Comp(Arc::new(inner)),
                w,
                h: hh,
                ax: 0.0,
                ay: 0.0,
                uv: [0.0, 0.0, 1.0, 1.0],
            }))
        }
        "shader" => {
            let planned = crate::shader_layers::plan::shader_layer(
                scope,
                layer,
                &d,
                time,
                (wf.ceil() as u32, hf.ceil() as u32),
                scale,
                b.shader_fallback,
                b.origin,
                b.interactive_rasters(),
            )?;
            Ok(shader_quad(b, &comp_id, layer, planned))
        }
        "extension" => {
            let def = js::string(js::get(&d, "definition"));
            // Legacy scene layers and mesh layers the 3D pass knows are its
            // own (`crate::scene3d::legacy`), by id as today.
            if pm_eval::parenting::Role3d::of(layer).is_none()
                && def != crate::scene3d::legacy::SCENE3D_DEFINITION
                && !b.options3d.mesh_definitions.contains_key(&def)
                && let Some(planned) = crate::shader_layers::plan::extension_layer(
                    scope,
                    layer,
                    &d,
                    &def,
                    time,
                    (width, height),
                    scale,
                    b.effects.and_then(|e| e.layer_definitions()),
                    b.shader_fallback,
                    b.origin,
                    b.interactive_rasters(),
                )?
            {
                return Ok(shader_quad(b, &comp_id, layer, planned));
            }
            match pm_eval::parenting::Role3d::of(layer) {
                Some(pm_eval::parenting::Role3d::Object) => {
                    match if let Some(settings) = b.options3d.studio {
                        Ok(crate::scene3d::Object3dPlan {
                            layer: js::layer_id(layer),
                            scene: std::sync::Arc::new(crate::scene3d::Scene3d::empty(
                                width, height,
                            )),
                            kind: crate::scene3d::Render3d::Studio {
                                request: crate::scene3d::provider::SceneRequest {
                                    composition: comp_id.clone(),
                                    revision: settings.revision,
                                    ticks: crate::compat::ticks_of(time).get(),
                                    width,
                                    height,
                                    still: None,
                                },
                                settings: settings.for_shutter(b.studio_sample),
                                final_output: b.options3d.studio_final,
                                shutter_samples: b.studio_shutters,
                            },
                        })
                    } else {
                        crate::scene3d::plan_layer(b.pass3d.last(), layer)
                    } {
                        Ok(plan) => Ok(Some(Quad::Screen {
                            source: Source::Object3d(Box::new(plan)),
                        })),
                        // The composition's scene did not build (today's
                        // `compositionScene` throws): every object layer
                        // draws nothing and fails, as the compositor's
                        // catch does (an export fails with it).
                        Err(message) => {
                            b.failures.push(LayerFailure {
                                composition: comp_id,
                                layer: js::layer_id(layer),
                                message,
                            });
                            Ok(None)
                        }
                    }
                }
                Some(_) => Ok(None),
                None => match crate::scene3d::legacy::plan_extension(
                    scope,
                    layer,
                    &d,
                    &def,
                    time,
                    (width, height),
                    scale,
                    b.assets,
                    &b.options3d,
                )? {
                    Some(Ok((source, w, h))) => Ok(Some(Quad::Texture {
                        source,
                        w,
                        h,
                        ax: 0.0,
                        ay: 0.0,
                        uv: [0.0, 0.0, 1.0, 1.0],
                    })),
                    // A legacy scene that does not sync, or a mesh layer
                    // that does not build: the compositor's catch falls
                    // through to the missing-definition checkerboard.
                    Some(Err(error)) => {
                        let mut planned = crate::shader_layers::plan::missing_placeholder(
                            scope,
                            layer,
                            &d,
                            time,
                            (width, height),
                            scale,
                            b.shader_fallback,
                            b.origin,
                            b.interactive_rasters(),
                        )?;
                        if let crate::shader_layers::plan::Planned::Draw { source, .. } =
                            &mut planned
                        {
                            source.scene_error = Some(error);
                        }
                        Ok(shader_quad(b, &comp_id, layer, planned))
                    }
                    None => {
                        b.unsupported.push(Unsupported::layer(
                            &comp_id,
                            layer,
                            Feature::ExtensionDefinition(def),
                        ));
                        Ok(None)
                    }
                },
            }
        }
        "text" | "captions" => text_quad(
            scope,
            b,
            layer,
            &ty,
            time,
            (width, height),
            scale,
            measured,
            text,
        ),
        "null" | "audio" | "group" => Ok(None),
        other => {
            b.unsupported.push(Unsupported::layer(
                &comp_id,
                layer,
                Feature::LayerType(other.to_owned()),
            ));
            Ok(None)
        }
    }
}

/// A layer a compatibility producer draws (`crate::compat`): the layers
/// today's compositor rasterizes through `PM.raster` (text, captions, and
/// shapes, at `continuousRasterScale(scaledWorld(L, T, W, H))`), when the
/// session has a `raster` override. `None`: drawn natively. `Some(None)`:
/// nothing is drawn (between caption cues, or still missing: the frame
/// then needs it).
#[allow(clippy::too_many_arguments)]
fn compat_quad<'d>(
    scope: &mut Scope<'_, 'd>,
    b: &mut Build<'_>,
    layer: &'d Node,
    ty: &str,
    time: f64,
    scale: (f64, f64),
    measured: &mut Option<crate::text::Level1Measured>,
) -> JsResult<Option<Option<Quad>>> {
    use crate::compat::{CompatAnswer, CompatSource};
    let Some(compat) = b.compat else {
        return Ok(None);
    };
    if !matches!(ty, "text" | "captions" | "shape")
        || !compat.producing(CompatSource::RasterOverride)
    {
        return Ok(None);
    }
    // `compat` level 2 layers are the engine's own: no `PM.raster` today.
    let level2 = node::to_number(node::member(Some(layer), "compat")) >= 2.0
        || (ty == "shape" && crate::vector::level2(layer));
    if level2 {
        return Ok(None);
    }
    if ty == "captions" && b.text.as_deref().is_some_and(|t| t.captions_hidden()) {
        return Ok(Some(None));
    }
    let world = b.world(scope, layer, time, scale)?;
    let raster_scale = crate::text::continuous_raster_scale(&world);
    // Today's preview source clipping: the window the compositor passes to
    // `PM.raster` in a viewer frame, or no raster call at all.
    let (crop, text) = preview_crop(scope, b, layer, ty, time, scale, raster_scale)?;
    let crop = match crop {
        crate::compat_crop::CropPlan::Outside => return Ok(Some(None)),
        crate::compat_crop::CropPlan::Solid => {
            *measured = text;
            return Ok(None);
        }
        crate::compat_crop::CropPlan::Full => None,
        crate::compat_crop::CropPlan::Crop(window) => Some(window),
    };
    let comp_id = scope.comp.id().to_string_lossy();
    let id = js::layer_id(layer);
    match compat.answer(
        &comp_id,
        &id,
        time,
        raster_scale,
        CompatSource::RasterOverride,
        crop,
    ) {
        CompatAnswer::Native => {
            *measured = text;
            Ok(None)
        }
        CompatAnswer::Raster(raster) => {
            let [w, h] = raster.size;
            // Today's compositor centres a plain shape's raster on the layer
            // whatever anchor it reports (`nativeContentQuad`): a wrapper that
            // passes a shape through without the crop argument hands back the
            // whole raster anchored at its padding, drawn centred all the same.
            let paths = node::member(node::member(Some(layer), "d"), "paths")
                .is_some_and(|v| matches!(v.kind(), pm_model::NodeKind::Array(a) if !a.is_empty()));
            let [ax, ay] = if ty == "shape" && !paths {
                [w / 2.0, h / 2.0]
            } else {
                raster.anchor
            };
            let uv = raster.uv;
            Ok(Some(Some(Quad::Texture {
                source: Source::Compat(CompatDraw(raster)),
                w,
                h,
                ax,
                ay,
                uv,
            })))
        }
        CompatAnswer::Missing => {
            let need = crate::compat::CompatNeed {
                composition: comp_id.as_str().into(),
                layer: id.as_str().into(),
                time: crate::compat::ticks_of(time),
                source: CompatSource::RasterOverride,
                scale: raster_scale,
                crop,
            };
            if !b.compat_missing.contains(&need) {
                b.compat_missing.push(need);
            }
            Ok(Some(None))
        }
        CompatAnswer::Failed(message) => {
            b.failures.push(LayerFailure {
                composition: comp_id,
                layer: id,
                message: format!("raster override failed: {message}"),
            });
            Ok(Some(None))
        }
    }
}

/// Today's preview source clipping of a layer `PM.raster` draws
/// (`nativeContentQuad`, `canClipPreviewSources`): only in a viewer frame
/// of the open root composition, for a plain 2D text or shape layer (no
/// paths, renderable effects, masks, track matte, or transitions; text
/// without animators, styles, or typography anchoring). Anything else is
/// drawn from the whole raster, as today. With it, what was measured of a
/// plain text layer ([`crate::text::TextContext::level1_raster`]), for the
/// layer's native draw.
#[allow(clippy::too_many_arguments)]
fn preview_crop<'d>(
    scope: &mut Scope<'_, 'd>,
    b: &mut Build<'_>,
    layer: &'d Node,
    ty: &str,
    time: f64,
    scale: (f64, f64),
    raster_scale: f64,
) -> JsResult<(
    crate::compat_crop::CropPlan,
    Option<crate::text::Level1Measured>,
)> {
    use crate::compat_crop::{CropPlan, ShapeFacts, TextGeometry};
    let Some(window) = b.preview else {
        return Ok((CropPlan::Full, None));
    };
    if !matches!(ty, "text" | "shape")
        || !(scope.comp.at_root() || scope.comp.is_open_canonical())
        || b.precomp_depth > 0
    {
        return Ok((CropPlan::Full, None));
    }
    let d = node::member(Some(layer), "d");
    let listed = |n: Option<&Node>, key: &str| {
        node::member(n, key).is_some_and(|v| match v.kind() {
            pm_model::NodeKind::Array(items) => !items.is_empty(),
            _ => false,
        })
    };
    if listed(d, "paths")
        || listed(Some(layer), "masks")
        || node::truthy(node::member(Some(layer), "matteSource"))
        || node::truthy(node::member(Some(layer), "transitionIn"))
        || node::truthy(node::member(Some(layer), "transitionOut"))
        || scope.has_renderable_effects(layer, time)?
    {
        return Ok((CropPlan::Full, None));
    }
    // A 3D layer's plane: drawn from the whole raster here (see
    // docs/engine/extensions-compat.md, "Crop").
    if scope.is_3d_layer(layer)? {
        return Ok((CropPlan::Full, None));
    }
    let mut visible = vector_world(scope, b, layer, time, scale)?;
    visible[4] -= window.x;
    visible[5] -= window.y;
    if ty == "shape" {
        let content = scope.ev.resolve_content(scope.comp, layer, time)?;
        let (shape, _) = crate::vector::shape_content(&content);
        let color = js::string(js::get(&content, "color"));
        let hex6 = color.len() == 7
            && color.starts_with('#')
            && color[1..].bytes().all(|c| c.is_ascii_hexdigit());
        let plain_rect = matches!(js::get(&content, "shape"), pm_eval::JsValue::String(s) if s.to_string_lossy() == "rect")
            && hex6;
        let facts = ShapeFacts {
            w: shape.w,
            h: shape.h,
            stroke: shape.stroke,
            plain_rect,
            corner_inset: pm_vector::corner::corner_inset(&shape.corners()),
        };
        let plan = crate::compat_crop::shape_plan(
            &facts,
            raster_scale,
            &visible,
            window.width,
            window.height,
        );
        return Ok((plan, None));
    }
    if listed(d, "animators")
        || listed(d, "styles")
        || node::truthy(node::member(d, "fontAnchorBounds"))
    {
        return Ok((CropPlan::Full, None));
    }
    let Some(text) = b.text.as_deref_mut().filter(|t| t.has_fonts()) else {
        return Ok((CropPlan::Full, None));
    };
    // `scope.text_raster` with the fonts as they stand (not synced here),
    // and what it was measured from.
    let (placed, measured) = text.level1_raster(scope, layer, time)?;
    let g = TextGeometry::at(
        placed.w,
        placed.h,
        placed.anchor_x,
        placed.anchor_y,
        raster_scale,
    );
    let plan = crate::compat_crop::text_plan(&g, &visible, window.width, window.height);
    Ok((plan, measured))
}

/// The quad of a planned shader or extension fragment layer: `{tex, w, h,
/// ax: 0, ay: 0, uv: [0, 0, 1, 1], fromFbo: true}`.
fn shader_quad(
    b: &mut Build<'_>,
    comp_id: &str,
    layer: &Node,
    planned: crate::shader_layers::plan::Planned,
) -> Option<Quad> {
    use crate::shader_layers::plan::Planned;
    match planned {
        Planned::Draw { source, w, h } => Some(Quad::Texture {
            source: Source::Shader(source),
            w,
            h,
            ax: 0.0,
            ay: 0.0,
            uv: [0.0, 0.0, 1.0, 1.0],
        }),
        Planned::Refused(message) => {
            b.failures.push(LayerFailure {
                composition: comp_id.to_owned(),
                layer: js::layer_id(layer),
                message,
            });
            None
        }
        Planned::Unsupported(feature) => {
            b.unsupported
                .push(Unsupported::layer(comp_id, layer, feature));
            None
        }
    }
}

/// Composition frames a playing image sequence reads ahead of the playhead.
const SEQUENCE_AHEAD: usize = 6;

/// An image sequence read in place: the frame its source time selects,
/// drawn as a still (at the file's depth, with its alpha, tags and
/// profile). A number with no file is that frame's Media Offline card
/// where frames isolate failing layers, and a named failure elsewhere.
#[allow(clippy::too_many_arguments)]
fn sequence_frame<'d>(
    scope: &mut Scope<'_, 'd>,
    b: &mut Build<'_>,
    layer: &'d Node,
    time: f64,
    scale: (f64, f64),
    size: (u32, u32),
    (wf, hf): (f64, f64),
    d: &pm_eval::Content,
    record: &Node,
    asset: String,
    manifest: &pm_media::image::sequence::Manifest,
) -> JsResult<Option<Quad>> {
    let interpret = crate::footage::interpretation(record);
    // Interpret Footage's rate, else the rate it was imported at (exact:
    // 24000/1001 for 23.976).
    let fps = interpret
        .as_ref()
        .and_then(|i| i.frame_rate)
        .or_else(|| manifest.rate())
        .map_or(30.0, |r| r.to_f64());
    // Inside motion-blur samples the center time's frame, as for video.
    let at = b.video_center.unwrap_or(time);
    let seconds = scope.source_time(layer, at, Some(&mut b.retime))?;
    let number = manifest.number_at(seconds, fps);
    let path = manifest.file(number);
    // While playing, the files of the next frames are read ahead: each is a
    // whole still to decode, and one frame's time is too short for that.
    let mut ahead = Vec::new();
    if b.read_ahead {
        let step = 1.0 / scope.comp.rate().map_or(30.0, |r| r.rate.to_f64());
        let mut last = number;
        for i in 1..=SEQUENCE_AHEAD {
            let s = scope.source_time(layer, at + i as f64 * step, Some(&mut b.retime))?;
            let next = manifest.number_at(s, fps);
            if next != last && next != number {
                ahead.push(manifest.file(next));
                last = next;
            }
        }
    }
    let bw = js::or_number(js::get(d, "w"), wf);
    let bh = js::or_number(js::get(d, "h"), hf);
    let rec = |k: &str| node::js_value_opt(node::member(Some(record), k));
    let sw = js::or_number(&rec("w"), 1.0);
    let sh = js::or_number(&rec("h"), 1.0);
    // A missing file, one that exists but can't be read (truncated,
    // corrupt, no permission) and one of another size than the sequence's
    // is that frame's Media Offline card.
    let missing = crate::media::stamp(&path).is_none();
    let other_size =
        crate::media::still_size(&path).filter(|&(w, h)| (w as f64, h as f64) != (sw, sh));
    if missing
        || other_size.is_some()
        || crate::media::still_unreadable(&path)
        || crate::media::decode_failed(&path)
    {
        let file = path
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        if b.offline_cards
            && let Some(card) = offline_card(scope, b, layer, time, scale, size, (bw, bh), &file)?
        {
            return Ok(card);
        }
        let message = match other_size {
            _ if missing => format!("frame {number} of the image sequence is missing: {file}"),
            Some((w, h)) => other_size_message(Some(number), (w, h), (sw, sh), &file),
            // There, but it does not read: reading it again tells access
            // from damage.
            None => crate::UnreadFrame {
                file: path.clone(),
                seconds: None,
                cause: crate::ReadCause::of_file(&path),
                reason: format!("frame {number} of the image sequence can't be read"),
            }
            .message(),
        };
        b.failures.push(LayerFailure {
            composition: scope.comp.id().to_string_lossy(),
            layer: js::layer_id(layer),
            message,
        });
        return Ok(None);
    }
    let uv = fit_uv(&js::string(js::get(d, "fit")), sw, sh, bw, bh);
    Ok(Some(Quad::Texture {
        source: Source::Image {
            asset,
            path,
            interpret,
            ahead: ahead.into(),
            card_when_unreadable: b.offline_cards,
            sequence_size: Some((sw as u32, sh as u32)),
        },
        w: bw,
        h: bh,
        ax: bw / 2.0,
        ay: bh / 2.0,
        uv,
    }))
}

/// Why a sequence's file of another size is not drawn.
pub(crate) fn other_size_message(
    number: Option<i64>,
    (w, h): (usize, usize),
    (sw, sh): (f64, f64),
    file: &str,
) -> String {
    let frame = number.map_or_else(|| "a frame".to_owned(), |n| format!("frame {n}"));
    format!("{frame} of the image sequence is {w}×{h}, not {sw}×{sh} like the sequence: {file}")
}

/// The Media Offline card in a layer's `bw`×`bh` box naming `file`, as
/// frames that isolate failing layers draw it; None when it cannot be drawn.
#[allow(clippy::too_many_arguments)]
fn offline_card<'d>(
    scope: &mut Scope<'_, 'd>,
    b: &Build<'_>,
    layer: &'d Node,
    time: f64,
    scale: (f64, f64),
    (width, height): (u32, u32),
    (bw, bh): (f64, f64),
    file: &str,
) -> JsResult<Option<Option<Quad>>> {
    let target = pm_vector::render::scene::PixelRect::new(0, 0, width, height);
    let playback = b.sampling == crate::sampling::Sampling::Playback;
    let world = vector_world(scope, b, layer, time, scale)?;
    // The box's height on screen picks how much the card says.
    let device_h = bh * world[2].hypot(world[3]);
    let tier = crate::offline_card::Tier::for_height(device_h);
    let Ok(card) = crate::offline_card::path(file, bw, bh, tier) else {
        return Ok(None);
    };
    let svg = |world: &Mat2d, target| {
        crate::vector::svg::plan_svg(&card, bw, bh, [0.0, 0.0, 1.0, 1.0], world, target, playback)
    };
    if scope.is_3d_layer(layer)? {
        let mut plan = |_: &mut Scope<'_, 'd>, world: &Mat2d, target| {
            Ok(svg(world, target).ok().flatten().map(|q| *q))
        };
        return local_level2(
            scope,
            layer,
            time,
            scale,
            b.origin,
            target,
            (b.read_ahead || playback) && !b.final_output,
            false,
            None,
            &mut plan,
        )
        .map(Some);
    }
    Ok(svg(&world, target)
        .ok()
        .map(|quad| quad.map(|q| device_quad(*q))))
}

/// The world matrix of a vector layer in target pixels, including the size
/// anchor offset `contentQuad` applies to its quad.
pub(crate) fn vector_world<'d>(
    scope: &mut Scope<'_, 'd>,
    b: &Build<'_>,
    layer: &'d Node,
    time: f64,
    scale: (f64, f64),
) -> JsResult<Mat2d> {
    let world = b.world(scope, layer, time, scale)?;
    let offset = scope.size_anchor_offset(layer, time)?;
    Ok(mul(&world, &[1.0, 0.0, 0.0, 1.0, offset.x, offset.y]))
}

/// A small shape can keep its layer-space raster while the transform
/// changes. Large shapes still paint directly into the visible target.
pub(crate) fn playback_shape_route(world: &Mat2d) -> bool {
    world[1] == 0.
        && world[2] == 0.
        && world[0] > 0.
        && world[3] > 0.
        && !crate::raster_roi::at_rest(world)
}

pub(crate) fn playback_shape_visible(
    world: &Mat2d,
    bounds: kurbo::Rect,
    target: (u32, u32),
) -> bool {
    let bounds = kurbo::Affine::new(*world).transform_rect_bbox(bounds);
    !(bounds.x1 < -1.
        || bounds.y1 < -1.
        || bounds.x0 > f64::from(target.0) + 1.
        || bounds.y0 > f64::from(target.1) + 1.)
}

fn playback_shape<'d>(
    scope: &mut Scope<'_, 'd>,
    layer: &'d Node,
    content: &pm_eval::Content,
    time: f64,
    world: &Mat2d,
    target: pm_vector::render::scene::PixelRect,
    projection: Option<&mut Option<crate::reuse::RasterProjection>>,
) -> JsResult<Option<Quad>> {
    use crate::vector::{VectorQuad, VectorSource};
    let identity = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
    let clip = crate::space25d::local::unbounded();
    let Some(mut scene) = crate::vector::shape_coverage(scope, layer, content, time, &identity)?
    else {
        return Ok(None);
    };
    let density = crate::text::playback_raster_scale(world);
    if let Some(rect) = scene.pixel_bounds(clip).filter(|rect| {
        let w = f64::from(rect.width) * density + 2.0;
        let h = f64::from(rect.height) * density + 2.0;
        rect.x > clip.x
            && rect.y > clip.y
            && i64::from(rect.x) + i64::from(rect.width) < i64::from(clip.x) + i64::from(clip.width)
            && i64::from(rect.y) + i64::from(rect.height)
                < i64::from(clip.y) + i64::from(clip.height)
            && w * h <= 256.0 * 1024.0
            && w <= 4096.0
            && h <= 4096.0
    }) {
        let bounds = kurbo::Rect::new(
            f64::from(rect.x),
            f64::from(rect.y),
            f64::from(rect.x) + f64::from(rect.width),
            f64::from(rect.y) + f64::from(rect.height),
        );
        if !playback_shape_visible(world, bounds, (target.width, target.height)) {
            return Ok(None);
        }
        if let Some(projection) = projection {
            *projection = Some(crate::reuse::RasterProjection::AffineShape { bounds, density });
        }
        let affine = kurbo::Affine::scale(density);
        for item in &mut scene.items {
            item.transform = affine * item.transform;
        }
        return Ok(scene.pixel_bounds(clip).map(|rect| Quad::Texture {
            source: Source::Vector(Arc::new(VectorSource::Scene { scene, rect })),
            w: f64::from(rect.width) / density,
            h: f64::from(rect.height) / density,
            ax: -f64::from(rect.x) / density,
            ay: -f64::from(rect.y) / density,
            uv: [0., 0., 1., 1.],
        }));
    }
    let affine = kurbo::Affine::new(*world);
    for item in &mut scene.items {
        item.transform = affine * item.transform;
    }
    Ok(scene.pixel_bounds(target).map(|rect| {
        device_quad(VectorQuad::Device {
            source: VectorSource::Scene { scene, rect },
            rect,
        })
    }))
}

/// Places vector content under a world matrix into a clip
/// ([`local_level2`]).
type PlanVector<'p, 'd> = dyn FnMut(
        &mut Scope<'_, 'd>,
        &Mat2d,
        pm_vector::render::scene::PixelRect,
    ) -> JsResult<Option<crate::vector::VectorQuad>>
    + 'p;

/// Level 2 device content of a 3D layer (`crate::space25d::local`):
/// `plan` places the content under a world matrix into a clip. It runs
/// once in content coordinates; a coverage scene is then projected through
/// the plane and covered at output resolution in `target`, and anything
/// else (a resvg raster) is planned again at the density its bounds need on
/// the plane and drawn as a layer-space texture by the level 2 resampler.
#[allow(clippy::too_many_arguments)]
fn local_level2<'d>(
    scope: &mut Scope<'_, 'd>,
    layer: &'d Node,
    time: f64,
    scale: (f64, f64),
    origin: (f64, f64),
    target: pm_vector::render::scene::PixelRect,
    playback: bool,
    camera_preview: bool,
    raster_projection: Option<&mut Option<crate::reuse::RasterProjection>>,
    plan: &mut PlanVector<'_, 'd>,
) -> JsResult<Option<Quad>> {
    let clip = crate::space25d::local::unbounded();
    let Some(first) = plan(scope, &[1.0, 0.0, 0.0, 1.0, 0.0, 0.0], clip)? else {
        return Ok(None);
    };
    let crate::vector::VectorQuad::Device { rect: r, .. } = first;
    let bounds = [
        f64::from(r.x),
        f64::from(r.y),
        f64::from(r.width),
        f64::from(r.height),
    ];
    // A moving viewer uses the output grid's density in layer space.
    // Its texture can be retained while only the projected quad changes.
    let (dx, dy) = if camera_preview {
        scale
    } else {
        crate::space25d::local::density(scope, layer, time, scale, bounds)?
    };
    if let crate::vector::VectorQuad::Device {
        source: crate::vector::VectorSource::Scene { scene, .. },
        ..
    } = first
    {
        // During live playback, rasterize 2.5D vector scenes once in layer
        // space at a stepped density and project the cached
        // GPU texture through the 2.5D plane, avoiding per-frame CPU curve
        // flattening (`project_scene`) and 100% vector cache misses while a
        // 3D group animates. Paused/settled/export frames keep exact
        // output-space `project_scene` coverage.
        let plane = crate::space25d::local::content_plane(scope, layer, time, scale)?
            .map(|p| plane_at_origin(p, origin));
        if playback {
            if plane.is_some_and(|p| {
                crate::space25d::local::outside_target(&p, bounds, target.width, target.height)
            }) {
                return Ok(None);
            }
            let sdx = crate::space25d::local::playback_density_capped(dx, bounds[2]);
            let sdy = crate::space25d::local::playback_density_capped(dy, bounds[3]);
            let scale_aff = pm_vector::kurbo::Affine::scale_non_uniform(sdx, sdy);
            let mut local_scene = scene.clone();
            for item in &mut local_scene.items {
                item.transform = scale_aff * item.transform;
            }
            if let Some(rect) = local_scene.pixel_bounds(clip)
                && rect.area() <= 2 * 1024 * 1024
                && rect.width <= 4096
                && rect.height <= 4096
            {
                if let Some(projection) = raster_projection {
                    *projection = Some(crate::reuse::RasterProjection::Shape {
                        bounds,
                        density: (sdx, sdy),
                    });
                }
                return Ok(Some(Quad::Texture {
                    source: Source::Vector(Arc::new(crate::vector::VectorSource::Scene {
                        scene: local_scene,
                        rect,
                    })),
                    w: f64::from(rect.width) / sdx,
                    h: f64::from(rect.height) / sdy,
                    ax: -f64::from(rect.x) / sdx,
                    ay: -f64::from(rect.y) / sdy,
                    uv: [0.0, 0.0, 1.0, 1.0],
                }));
            }
        }
        if let Some(plane) = plane {
            let projected = crate::space25d::local::project_scene(&scene, &plane, dx.max(dy));
            return Ok(projected.pixel_bounds(target).map(|rect| {
                device_quad(crate::vector::VectorQuad::Device {
                    source: crate::vector::VectorSource::Scene {
                        scene: projected,
                        rect,
                    },
                    rect,
                })
            }));
        }
    }
    let (dx, dy) = if playback {
        (
            crate::space25d::local::stepped(dx, bounds[2]),
            crate::space25d::local::stepped(dy, bounds[3]),
        )
    } else {
        (dx, dy)
    };
    let Some(second) = plan(scope, &[dx, 0.0, 0.0, dy, 0.0, 0.0], clip)? else {
        return Ok(None);
    };
    let crate::vector::VectorQuad::Device { source, rect } = second;
    Ok(Some(Quad::Texture {
        source: Source::Vector(Arc::new(source)),
        w: f64::from(rect.width) / dx,
        h: f64::from(rect.height) / dy,
        ax: -f64::from(rect.x) / dx,
        ay: -f64::from(rect.y) / dy,
        uv: [0.0, 0.0, 1.0, 1.0],
    }))
}

/// A planned vector quad as the render graph's quad.
fn device_quad(q: crate::vector::VectorQuad) -> Quad {
    match q {
        crate::vector::VectorQuad::Device { source, rect } => Quad::Device {
            source: Source::Vector(Arc::new(source)),
            rect: [
                f64::from(rect.x),
                f64::from(rect.y),
                f64::from(rect.width),
                f64::from(rect.height),
            ],
        },
    }
}

/// A text or captions layer's raster quad (`crate::text`), at the density
/// `continuousRasterScale(scaledWorld(L, T, W, H))` asks for. `measured`:
/// what the layer's preview crop measured of it this frame, if anything
/// (used only while it still holds, see `TextContext::level1_raster`).
#[allow(clippy::too_many_arguments)]
#[allow(clippy::too_many_arguments)]
fn text_quad<'d>(
    scope: &mut Scope<'_, 'd>,
    b: &mut Build<'_>,
    layer: &'d Node,
    ty: &str,
    time: f64,
    target: (u32, u32),
    scale: (f64, f64),
    mut measured: Option<crate::text::Level1Measured>,
    mut deferred: Option<DeferredText<'_>>,
) -> JsResult<Option<Quad>> {
    let comp_id = scope.comp.id().to_string_lossy();
    let world = b.world(scope, layer, time, scale)?;
    let interactive = b.interactive_rasters() && b.source_raster.is_none() && b.material.is_none();
    let Some(text) = b.text.as_deref_mut().filter(|t| t.has_fonts()) else {
        b.unsupported.push(Unsupported::layer(
            &comp_id,
            layer,
            Feature::Text(format!("{ty} layers without configured fonts")),
        ));
        return Ok(None);
    };
    if ty == "captions" && text.captions_hidden() {
        return Ok(None);
    }
    let level2 = node::to_number(node::member(Some(layer), "compat")) >= 2.0;
    if level2 && let Some(defer) = deferred.take() {
        defer.paint.flush(text);
    }
    if level2 && scope.is_3d_layer(layer)? {
        return local_text(scope, b, layer, ty, time, target, scale);
    }
    if level2 {
        let offset = scope.size_anchor_offset(layer, time)?;
        let m = mul(&world, &[1.0, 0.0, 0.0, 1.0, offset.x, offset.y]);
        let m = kurbo::Affine::new(m);
        let plan = if ty == "text" {
            text.text_layer_level2(scope, layer, time, m, target)?
        } else {
            text.captions_layer_level2(scope, layer, time, m, target)?
        };
        for what in text.take_unsupported() {
            b.unsupported
                .push(Unsupported::layer(&comp_id, layer, Feature::Text(what)));
        }
        return Ok(plan.map(|p| {
            let [x0, y0, x1, y1] = p.crop.map(f64::from);
            let rect = [x0, y0, x1 - x0, y1 - y0];
            Quad::Device {
                source: Source::Text(Box::new(p)),
                rect,
            }
        }));
    }
    // Read-ahead identifies transport playback independently of sampling.
    let reuse_local = interactive && ty == "text" && crate::text::plain_level1(layer);
    let plane = scope.is_3d_layer(layer)?;
    let projected = if plane {
        crate::space25d::local::content_plane(scope, layer, time, scale)?
            .map(|p| plane_at_origin(p, b.origin))
    } else {
        None
    };
    let device_world = if reuse_local {
        None
    } else if let Some(p) = projected {
        (p.iter().all(|v| v.is_finite()) && p[2] == 0.0 && p[5] == 0.0 && p[8] > 0.0)
            .then(|| {
                let w = p[8];
                [p[0] / w, p[1] / w, p[3] / w, p[4] / w, p[6] / w, p[7] / w]
            })
            .filter(|m| m.iter().all(|v| v.is_finite()))
    } else {
        Some(world)
    };
    if let Some(m) = device_world.filter(|m| !crate::raster_roi::at_rest(m)) {
        let m = kurbo::Affine::new(m);
        let plan = if ty == "text" {
            let paint = deferred.map(|defer| (defer.paint, defer.slot));
            text.level1_device(scope, layer, time, m, target, measured, paint)?
        } else {
            text.captions_layer_level1_device(scope, layer, time, m, target)?
        };
        for what in text.take_unsupported() {
            b.unsupported
                .push(Unsupported::layer(&comp_id, layer, Feature::Text(what)));
        }
        return Ok(plan.map(|p| {
            let [x0, y0, x1, y1] = p.crop.map(f64::from);
            Quad::Device {
                source: Source::Text(Box::new(p)),
                rect: [x0, y0, x1 - x0, y1 - y0],
            }
        }));
    }
    let density = if device_world.is_none()
        && let Some(projected) = projected
    {
        if ty == "captions" {
            return local_text(scope, b, layer, ty, time, target, scale);
        }
        if let Some(defer) = deferred.take() {
            defer.paint.flush(text);
        }
        text.sync_fonts();
        let (raster, local) = text.level1_raster(scope, layer, time)?;
        let bounds = [-raster.anchor_x, -raster.anchor_y, raster.w, raster.h];
        if b.material.is_none()
            && b.source_raster.is_none()
            && crate::space25d::local::outside_target(&projected, bounds, target.0, target.1)
        {
            return Ok(None);
        }
        measured = local.or(measured);
        let density = legacy_plane_text_density(&projected, bounds, &world, reuse_local);
        if reuse_local && b.record_projection {
            b.raster_projection = Some(crate::reuse::RasterProjection::Text {
                bounds,
                density,
            });
        }
        density
    } else if reuse_local {
        let density = crate::text::playback_raster_scale(&world);
        if b.record_projection && !plane {
            b.raster_projection = Some(crate::reuse::RasterProjection::AffineText { density });
        }
        density
    } else {
        crate::text::continuous_raster_scale(&device_world.unwrap_or(world))
    };
    let plain = !plane && crate::text::plain_level1(layer);
    if !plain && let Some(defer) = deferred.take() {
        defer.paint.flush(text);
    }
    let quad = if let Some(defer) = deferred {
        // Local playback rasters are keyed by the density and content, so
        // the exact transform can move without repainting the text.
        let offset = scope.size_anchor_offset(layer, time)?;
        let (plan, raster) = text.level1_local(
            scope,
            layer,
            time,
            density,
            measured,
            Some((defer.paint, defer.slot)),
        )?;
        if defer.paint.is_queued(defer.slot) {
            *defer.local = Some(LocalTextPlacement {
                raster,
                world,
                offset,
            });
        }
        plan.map(|plan| crate::text::TextContext::local_quad(plan, raster))
    } else if ty == "text" {
        text.text_layer_measured(scope, layer, time, density, measured)?
    } else {
        text.captions_layer(scope, layer, time, density)?
    };
    for what in text.take_unsupported() {
        b.unsupported
            .push(Unsupported::layer(&comp_id, layer, Feature::Text(what)));
    }
    Ok(quad.map(text_texture))
}

pub(crate) fn legacy_plane_text_density(
    plane: &crate::space25d::Plane,
    bounds: [f64; 4],
    world: &pm_eval::transform::Mat2d,
    reuse_local: bool,
) -> f64 {
    let density = crate::space25d::local::plane_density(plane, bounds)
        .map_or_else(
            || crate::text::continuous_raster_scale(world),
            |(x, y)| x.max(y),
        )
        .max(0.25);
    if reuse_local {
        crate::space25d::local::playback_density(density)
    } else {
        density
    }
}

fn text_texture(q: crate::text::TextQuad) -> Quad {
    Quad::Texture {
        source: Source::Text(Box::new(q.plan)),
        w: q.w,
        h: q.h,
        ax: q.ax,
        ay: q.ay,
        uv: [0.0, 0.0, 1.0, 1.0],
    }
}

/// Text or captions on a 2.5D plane: layout stays at its compatibility
/// level, then the ink is painted at the plane's local density and projected
/// through its full 3D transform.
fn local_text<'d>(
    scope: &mut Scope<'_, 'd>,
    b: &mut Build<'_>,
    layer: &'d Node,
    ty: &str,
    time: f64,
    target: (u32, u32),
    scale: (f64, f64),
) -> JsResult<Option<Quad>> {
    const MARGIN: f64 = 65536.0;
    let comp_id = scope.comp.id().to_string_lossy();
    let interactive = b.interactive_rasters() && b.material.is_none() && b.source_raster.is_none();
    let Some(text) = b.text.as_deref_mut().filter(|t| t.has_fonts()) else {
        return Ok(None);
    };
    let level2 = node::to_number(node::member(Some(layer), "compat")) >= 2.0;
    let mut lay =
        |scope: &mut Scope<'_, 'd>, m: kurbo::Affine, target: (u32, u32)| match (ty, level2) {
            ("text", true) => text.text_layer_level2(scope, layer, time, m, target),
            ("captions", true) => text.captions_layer_level2(scope, layer, time, m, target),
            ("text", false) => text.text_layer_level1_device(scope, layer, time, m, target),
            ("captions", false) => text.captions_layer_level1_device(scope, layer, time, m, target),
            _ => unreachable!("text and captions only"),
        };
    let side = (2.0 * MARGIN) as u32;
    let first = lay(
        scope,
        kurbo::Affine::translate((MARGIN, MARGIN)),
        (side, side),
    )?;
    let Some(first) = first else {
        for what in text.take_unsupported() {
            b.unsupported
                .push(Unsupported::layer(&comp_id, layer, Feature::Text(what)));
        }
        return Ok(None);
    };
    let [x0, y0, x1, y1] = first.crop.map(f64::from);
    let bounds = [x0 - MARGIN, y0 - MARGIN, x1 - x0, y1 - y0];
    if b.material.is_none()
        && b.source_raster.is_none()
        && let Some(plane) = crate::space25d::local::content_plane(scope, layer, time, scale)?
        && crate::space25d::local::outside_target(
            &plane_at_origin(plane, b.origin),
            bounds,
            target.0,
            target.1,
        )
    {
        return Ok(None);
    }
    let (dx, dy) = crate::space25d::local::density(scope, layer, time, scale, bounds)?;
    let (dx, dy) = if interactive {
        (
            crate::space25d::local::playback_density_capped(dx, bounds[2]),
            crate::space25d::local::playback_density_capped(dy, bounds[3]),
        )
    } else if level2 {
        (
            crate::space25d::local::stepped(dx, bounds[2]),
            crate::space25d::local::stepped(dy, bounds[3]),
        )
    } else {
        (dx, dy)
    };
    // Layer space at density, shifted so the content starts near the
    // canvas origin.
    let (ox, oy) = (
        (bounds[0] * dx).floor() - 1.0,
        (bounds[1] * dy).floor() - 1.0,
    );
    let size = (
        ((bounds[0] + bounds[2]) * dx - ox).ceil() as u32 + 2,
        ((bounds[1] + bounds[3]) * dy - oy).ceil() as u32 + 2,
    );
    let m = kurbo::Affine::new([dx, 0.0, 0.0, dy, -ox, -oy]);
    let second = lay(scope, m, size)?;
    for what in text.take_unsupported() {
        b.unsupported
            .push(Unsupported::layer(&comp_id, layer, Feature::Text(what)));
    }
    Ok(second.map(|p| {
        let [x0, y0, x1, y1] = p.crop.map(f64::from);
        Quad::Texture {
            source: Source::Text(Box::new(p)),
            w: (x1 - x0) / dx,
            h: (y1 - y0) / dy,
            ax: -(x0 + ox) / dx,
            ay: -(y0 + oy) / dy,
            uv: [0.0, 0.0, 1.0, 1.0],
        }
    }))
}

/// `Math.max(1, Number(d.w || comp.w || W))` before the `max`.
fn or_chain(v: &JsValue, comp: f64, fallback: f64) -> f64 {
    if v.truthy() {
        v.to_number()
    } else if comp != 0.0 && !comp.is_nan() {
        comp
    } else {
        fallback
    }
}

/// The UV window for `fit` (`cover`, `contain`, anything else stretches).
pub fn fit_uv(fit: &str, sw: f64, sh: f64, bw: f64, bh: f64) -> [f64; 4] {
    let ar = sw / sh;
    let br = bw / bh;
    match fit {
        "cover" => {
            if ar > br {
                let s = br / ar;
                [(1.0 - s) / 2.0, 0.0, s, 1.0]
            } else {
                let s = ar / br;
                [0.0, (1.0 - s) / 2.0, 1.0, s]
            }
        }
        "contain" => {
            if ar > br {
                let s = ar / br;
                [0.0, (1.0 - s) / 2.0, 1.0, s]
            } else {
                let s = br / ar;
                [(1.0 - s) / 2.0, 0.0, s, 1.0]
            }
        }
        _ => [0.0, 0.0, 1.0, 1.0],
    }
}

/// `PM.normalizeFill(comp.backgroundFill, comp.bg)` and the clear it gives.
pub fn background(comp: &Comp<'_>) -> Background {
    let fill = normalize_fill(comp.member("backgroundFill"), comp.member("bg"));
    match fill.kind.as_str() {
        "none" => Background::Transparent,
        "solid" => {
            let c = pm_color::standard::parse_hex(&fill.stops[0].0);
            let a = c.alpha;
            Background::Solid([c.rgb[0] * a, c.rgb[1] * a, c.rgb[2] * a, a])
        }
        kind => Background::Gradient(Gradient {
            radial: kind == "radial",
            angle_degrees: fill.angle,
            stops: fill
                .stops
                .iter()
                .map(|(color, pos)| (pm_color::standard::parse_hex(color).rgb, pos / 100.0))
                .collect(),
        }),
    }
}

/// A normalized fill: type, angle, stops (color string, position 0..100).
#[derive(Debug, Clone, PartialEq)]
pub struct Fill {
    pub kind: String,
    pub angle: f64,
    pub stops: Vec<(String, f64)>,
}

fn is_fill_color(s: &str) -> bool {
    let b = s.as_bytes();
    (b.len() == 7 || b.len() == 9) && b[0] == b'#' && b[1..].iter().all(u8::is_ascii_hexdigit)
}

/// `PM.normalizeFill(value, fallback = '#000000')`.
pub fn normalize_fill(value: Option<&Node>, bg: Option<&Node>) -> Fill {
    let fallback = match bg.map(|n| node::js_value_opt(Some(n))) {
        None | Some(JsValue::Undefined) => "#000000".to_owned(),
        Some(v) => v.to_js_string().to_string_lossy(),
    };
    let color = |v: Option<&Node>| -> String {
        match v.and_then(|n| node::string(Some(n))) {
            Some(s) if is_fill_color(&s.to_string_lossy()) => s.to_string_lossy().to_uppercase(),
            _ => fallback.clone(),
        }
    };
    let raw = value.filter(|v| matches!(v.kind(), pm_model::NodeKind::Object(_)));
    let kind = node::string(node::member(raw, "type"))
        .map(|s| s.to_string_lossy())
        .filter(|t| matches!(t.as_str(), "solid" | "linear" | "radial" | "none"))
        .unwrap_or_else(|| "solid".to_owned());
    let mut stops: Vec<(String, f64)> = node::array(node::member(raw, "stops"))
        .unwrap_or(&[])
        .iter()
        .take(8)
        .map(|stop| {
            let pos = node::to_number(node::member(Some(stop), "position"));
            let pos = if pos.is_nan() || pos == 0.0 { 0.0 } else { pos };
            (
                color(node::member(Some(stop), "color")),
                js::clamp(pos, 0.0, 100.0),
            )
        })
        .collect();
    // Array.prototype.sort is stable; NaN cannot occur after the clamp of `|| 0`.
    stops.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
    if stops.is_empty() {
        let c = node::member(raw, "color").filter(|c| node::truthy(Some(c)));
        let first = match c {
            Some(c) => color(Some(c)),
            None => {
                // `color(raw.color || fallback)`: the fallback string is checked too.
                if is_fill_color(&fallback) {
                    fallback.to_uppercase()
                } else {
                    fallback.clone()
                }
            }
        };
        stops.push((first, 0.0));
    }
    let flat = matches!(kind.as_str(), "solid" | "none");
    if !flat && stops.len() < 2 {
        let c = stops[0].0.clone();
        stops.push((c, 100.0));
    }
    if flat {
        stops = vec![(stops[0].0.clone(), 0.0)];
    }
    let angle = node::to_number(node::member(raw, "angle"));
    let angle = if angle.is_nan() || angle == 0.0 {
        0.0
    } else {
        angle
    };
    Fill {
        kind,
        angle: js::clamp(angle, -180.0, 180.0),
        stops,
    }
}

/// Build an unclipped local owner at the exact requested time. Only final
/// placement sees the parent transform and opacity; input leases retain this plan.
#[allow(clippy::too_many_arguments)]
fn source_plan<'d>(
    scope: &mut Scope<'_, 'd>,
    b: &mut Build<'_>,
    layer: &'d Node,
    time: f64,
    width: u32,
    height: u32,
    scale: (f64, f64),
    stage: pm_fx_defs::inputs::Stage,
    prefix: Option<usize>,
    grow: bool,
) -> JsResult<Result<(CompPlan, composite::effects::SourceRaster), Feature>> {
    use pm_fx_defs::spatial::Extent;
    let refuse = |s: &str| Feature::Definition(s.into());
    if matches!(
        js::layer_type(layer).as_str(),
        "group" | "adjustment" | "null" | "audio"
    ) || scope.is_3d_layer(layer)?
        || pm_eval::parenting::Role3d::of(layer).is_some()
    {
        return Ok(Err(refuse("Source raster requires a 2D content owner")));
    }
    // renderInputSource takes the complete content raster box, including
    // shape/path raster margins, rather than the selection's size bounds.
    let bounds = if js::layer_type(layer) == "shape" {
        if node::array(node::member(node::member(Some(layer), "d"), "paths"))
            .is_some_and(|a| !a.is_empty())
        {
            let (_, _, paths) = scope.path_geometry(layer, time)?;
            let r = paths.bounds;
            Some(Extent {
                x: r.x0,
                y: r.y0,
                width: r.w,
                height: r.h,
            })
        } else {
            let content = scope.ev.resolve_content(scope.comp, layer, time)?;
            let (shape, _) = crate::vector::shape_content(&content);
            let r = pm_vector::ShapeRaster::new(&shape, 1.);
            Some(Extent {
                x: -r.w / 2.,
                y: -r.h / 2.,
                width: r.w,
                height: r.h,
            })
        }
    } else {
        scope.size_bounds(layer, time)?.map(|r| Extent {
            x: r.x0,
            y: r.y0,
            width: r.x1 - r.x0,
            height: r.y1 - r.y0,
        })
    };
    let Some(mut bounds) = bounds else {
        return Ok(Err(refuse("Source raster bounds unavailable")));
    };
    let offset = scope.size_anchor_offset(layer, time)?;
    bounds.x += offset.x;
    bounds.y += offset.y;
    let mut raster = composite::effects::SourceRaster {
        bounds,
        extent: bounds,
    };
    if let Err(f) = raster.size() {
        return Ok(Err(f));
    }
    let active = scope.active_forced_on(layer, time)?;
    let effects = if active && stage == pm_fx_defs::inputs::Stage::Effects {
        let Some(host) = b.effects else {
            return Ok(Err(Feature::Effects));
        };
        let prepared = host.prepare_source(
            scope,
            layer,
            composite::effects::EffectFrame {
                owner: None,
                width,
                height,
                scale,
                time,
                final_output: b.final_output,
                bounds3d: None,
            },
            prefix,
            raster,
            grow,
        );
        b.failures.extend(host.take_bypassed());
        let (effects, grown) = match prepared? {
            Ok(e) => e,
            Err(f) if host.bypasses_refusals() => {
                layer_failure(b, scope.comp, layer, format!("effects bypassed: {f}"));
                (None, raster)
            }
            Err(f) => return Ok(Err(f)),
        };
        raster = grown;
        match effects {
            Some(e) => match effect_inputs(scope, b, layer, e, width, height, scale, time)? {
                Ok(e) => Some(e),
                Err(f) => return Ok(Err(f)),
            },
            None => None,
        }
    } else {
        None
    };
    let (w, h) = match raster.size() {
        Ok(s) => {
            if active {
                s
            } else {
                (1, 1)
            }
        }
        Err(f) => return Ok(Err(f)),
    };
    // Main's default framebuffer allowance, with its six-surface reserve.
    // Charge at float32 (the largest working format) before allocating any GPU target.
    let charge = match &effects {
        Some(e) => e.passes.source_allocation_bytes((w, h)),
        None => Some(u64::from(w) * u64::from(h) * 16 * 6),
    };
    let Some(charge) = charge else {
        return Ok(Err(refuse("Effect host has no source allocation estimate")));
    };
    if let Err(f) = b.charge_source(charge) {
        return Ok(Err(f));
    }
    let old_raster = b.source_raster.replace((
        scope.comp.id().to_string_lossy(),
        js::layer_id(layer),
        raster,
    ));
    let old_origin = std::mem::replace(&mut b.origin, (0., 0.));
    let old_windowed = std::mem::take(&mut b.windowed);
    let old_preview = b.preview.take();
    // Typed source requests and source-owner shutter samples select their exact
    // time, rather than the ordinary motion path's held center video frame.
    let old_video_center = b.video_center.take();
    let result = (|| -> JsResult<Result<CompPlan, Feature>> {
        let content = if active {
            layer_draw(
                scope,
                b,
                layer,
                time,
                w,
                h,
                (raster.world()[0], raster.world()[3]),
                1.,
            )?
            .into_iter()
            .collect()
        } else {
            vec![]
        };
        let masks = if active && stage != pm_fx_defs::inputs::Stage::Source {
            match composite::build::masks(scope, layer, time, raster.world(), None, w, h)? {
                composite::build::MaskRoute::Unmasked => None,
                composite::build::MaskRoute::Parametric(m)
                | composite::build::MaskRoute::Path(m) => Some(m),
            }
        } else {
            None
        };
        Ok(Ok(CompPlan {
            composition: scope.comp.id().to_string_lossy(),
            group: false,
            width: w,
            height: h,
            background: Background::Transparent,
            view: None,
            draws: vec![Draw {
                layer: js::layer_id(layer),
                matrix: [w as f64, 0., 0., h as f64, 0., 0.],
                content: Content::Composite(Box::new(composite::Node::Layer(
                    composite::LayerNode {
                        layer: js::layer_id(layer),
                        content,
                        masks,
                        effects,
                        matte: None,
                        blend: BlendMode::Normal,
                        alpha: 1.,
                        transition: None,
                        dof: None,
                    },
                ))),
            }],
        }))
    })();
    b.source_raster = old_raster;
    b.origin = old_origin;
    b.windowed = old_windowed;
    b.preview = old_preview;
    b.video_center = old_video_center;
    Ok(result?.map(|p| (p, raster)))
}

fn prepare_effects<'d>(
    scope: &mut Scope<'_, 'd>,
    b: &mut Build<'_>,
    layer: &'d Node,
    mut frame: composite::effects::EffectFrame,
    prefix: Option<usize>,
) -> JsResult<Result<Option<composite::PreparedEffects>, Feature>> {
    let host = b.effects.expect("effect host checked by caller");
    frame.bounds3d = crate::scene3d::bounds::object_bounds(
        scope,
        layer,
        frame.time,
        b.assets,
        b.options3d.studio.is_some(),
    )?;
    let result = host.prepare_measured(
        scope,
        layer,
        frame,
        prefix,
        b.text.as_deref_mut().and_then(|t| t.measure()),
    );
    b.failures.extend(host.take_bypassed());
    result
}

#[allow(clippy::too_many_arguments)]
fn effect_inputs<'d>(
    scope: &mut Scope<'_, 'd>,
    b: &mut Build<'_>,
    owner: &'d Node,
    mut effects: composite::PreparedEffects,
    width: u32,
    height: u32,
    scale: (f64, f64),
    time: f64,
) -> JsResult<Result<composite::PreparedEffects, Feature>> {
    loop {
        let bytes = b.source_bytes;
        let mut failed = None;
        match effect_inputs_once(
            scope,
            b,
            owner,
            effects.clone(),
            width,
            height,
            scale,
            time,
            &mut failed,
        )? {
            Ok(effects) => return Ok(Ok(effects)),
            Err(feature) => {
                if !b.effects.is_some_and(|h| h.bypasses_refusals()) {
                    return Ok(Err(feature));
                }
                let Some(instance) = failed else {
                    return Ok(Err(feature));
                };
                let Some(passes) = effects.passes.without_effect(&instance) else {
                    return Ok(Err(feature));
                };
                b.source_bytes = bytes;
                b.failures.push(crate::LayerFailure {
                    composition: scope.comp.id().to_string_lossy(),
                    layer: js::layer_id(owner),
                    message: format!("effect {instance} bypassed: {feature}"),
                });
                effects.passes = passes;
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn effect_inputs_once<'d>(
    scope: &mut Scope<'_, 'd>,
    b: &mut Build<'_>,
    owner: &'d Node,
    mut effects: composite::PreparedEffects,
    width: u32,
    height: u32,
    scale: (f64, f64),
    time: f64,
    failed: &mut Option<String>,
) -> JsResult<Result<composite::PreparedEffects, Feature>> {
    use pm_fx_defs::inputs::{Space, Stage};
    let requests = effects.passes.input_requests();
    if requests.is_empty() {
        return Ok(Ok(effects));
    }
    let mut producers = vec![];
    for reference in requests {
        *failed = Some(reference.effect.clone());
        let request = reference.request;
        let active_key = (scope.comp.id().to_string_lossy(), request.clone());
        let cache_key = InputPlanKey {
            composition: active_key.0.clone(),
            request: request.clone(),
            size: [width, height],
            scale: [scale.0.to_bits(), scale.1.to_bits()],
            origin: [b.origin.0.to_bits(), b.origin.1.to_bits()],
        };
        if let Some(producer) = b.input_cache.get(&cache_key).cloned() {
            // The executor currently retains separate consumer targets. A
            // shared plan is not a shared GPU allocation across chains.
            if let Err(f) = b.charge_source(producer.source_bytes) {
                return Ok(Err(f));
            }
            producers.push(producer);
            continue;
        }
        if b.input_active.contains(&active_key) {
            return Ok(Err(Feature::Definition(format!(
                "Effect input cycle at {}",
                request.layer_id
            ))));
        }
        if b.input_cache.len() + b.input_active.len() >= pm_fx_defs::graph::MAX_FRAME_INPUTS {
            return Ok(Err(Feature::Definition(
                "Effect input lease limit exceeded".into(),
            )));
        }
        let source = scope
            .layers()
            .iter()
            .find(|l| js::layer_id(l) == request.layer_id);
        let Some(source) = source else {
            return Ok(Err(Feature::Definition(format!(
                "Effect input layer is missing: {}",
                request.layer_id
            ))));
        };
        if matches!(js::layer_type(source).as_str(), "group" | "adjustment")
            || js::flag(source, "threeD")
        {
            return Ok(Err(Feature::Definition(
                "Effect input group/3D adapter unavailable".into(),
            )));
        }
        let at = request.time().unwrap_or(time);
        let source_before = b.source_bytes;
        if request.space == Space::Source {
            b.input_active.insert(active_key.clone());
            let result = source_plan(
                scope,
                b,
                source,
                at,
                width,
                height,
                scale,
                request.stage,
                request.prefix,
                node::is_str(node::member(Some(source), "effectSpace"), "source"),
            );
            b.input_active.remove(&active_key);
            let (plan, raster) = match result? {
                Ok(p) => p,
                Err(f) => return Ok(Err(f)),
            };
            let producer = crate::effects::resources::Producer {
                source_bytes: b.source_bytes - source_before,
                source_extent: Some(raster.extent),
                request: request.clone(),
                plan: std::sync::Arc::new(plan),
                owner: raster.owner(),
            };
            b.input_cache.insert(cache_key, producer.clone());
            producers.push(producer);
            continue;
        }
        let bounds3d = crate::scene3d::bounds::object_bounds(
            scope,
            source,
            at,
            b.assets,
            b.options3d.studio.is_some(),
        )?;
        let owner_binding = match crate::effects::plan::owner(
            scope,
            source,
            at,
            scale,
            &mut b.text.as_deref_mut().and_then(|t| t.measure()),
            bounds3d,
        )? {
            Ok(o) => o,
            Err(f) => return Ok(Err(f)),
        };
        b.input_active.insert(active_key.clone());
        let result = (|| -> JsResult<Result<crate::effects::resources::Producer, Feature>> {
            let mut content = vec![];
            let active = scope.active_forced_on(source, at)?;
            let source_owner = request.stage == Stage::Effects
                && node::is_str(node::member(Some(source), "effectSpace"), "source");
            if active && source_owner {
                let (plan, raster) = match source_plan(
                    scope,
                    b,
                    source,
                    at,
                    width,
                    height,
                    scale,
                    Stage::Effects,
                    request.prefix,
                    true,
                )? {
                    Ok(p) => p,
                    Err(f) => return Ok(Err(f)),
                };
                let e = raster.extent;
                content.push(Draw {
                    layer: js::layer_id(source),
                    matrix: mul(
                        &scaled_world(scope, source, at, scale, b.origin)?,
                        &[e.width, 0., 0., e.height, e.x, e.y],
                    ),
                    content: Content::Texture {
                        source: Source::Comp(Arc::new(plan)),
                        uv: [0., 0., 1., 1.],
                        alpha: 1.,
                    },
                });
            }
            if active
                && !source_owner
                && let Some(draw) = layer_draw(scope, b, source, at, width, height, scale, 1.)?
            {
                content.push(draw);
            }
            let masks = if request.stage != Stage::Source && !source_owner {
                let has = composite::build::has_masks(scope, source, at)?;
                layer_masks(scope, b, source, at, scale, width, height, has)?
            } else {
                None
            };
            let nested = if request.stage == Stage::Effects && active && !source_owner {
                if b.effects.is_none() {
                    return Ok(Err(Feature::Effects));
                }
                match prepare_effects(
                    scope,
                    b,
                    source,
                    composite::effects::EffectFrame {
                        owner: None,
                        width,
                        height,
                        scale,
                        time: at,
                        final_output: b.final_output,
                        bounds3d: None,
                    },
                    request.prefix,
                )? {
                    Ok(Some(e)) => {
                        if e.backdrop {
                            return Ok(Err(Feature::Definition(
                                "Effect input backdrop producer unavailable".into(),
                            )));
                        }
                        match effect_inputs(scope, b, source, e, width, height, scale, at)? {
                            Ok(e) => Some(e),
                            Err(f) => return Ok(Err(f)),
                        }
                    }
                    Ok(None) => None,
                    Err(f) => return Ok(Err(f)),
                }
            } else {
                None
            };
            // Source and mask stages precede the track matte. A complete
            // composition-space effects producer includes it; an exclusive
            // effect prefix (including Echo history) deliberately omits it.
            let matte = if active && request.stage == Stage::Effects && request.prefix.is_none() {
                layer_matte(scope, b, source, at, width, height, scale)?
            } else {
                None
            };
            let draws = vec![Draw {
                layer: js::layer_id(owner),
                matrix: [width as f64, 0., 0., height as f64, 0., 0.],
                content: Content::Composite(Box::new(composite::Node::Layer(
                    composite::LayerNode {
                        layer: js::layer_id(source),
                        content,
                        masks,
                        effects: nested,
                        matte,
                        blend: pm_protocol::color::BlendMode::Normal,
                        alpha: 1.,
                        transition: None,
                        dof: None,
                    },
                ))),
            }];
            Ok(Ok(crate::effects::resources::Producer {
                source_bytes: b.source_bytes - source_before,
                source_extent: None,
                request: request.clone(),
                owner: owner_binding,
                plan: std::sync::Arc::new(CompPlan {
                    composition: scope.comp.id().to_string_lossy(),
                    group: true,
                    width,
                    height,
                    background: Background::Transparent,
                    draws,
                    view: b.level_view(scope, width, height, scale),
                }),
            }))
        })();
        b.input_active.remove(&active_key);
        let producer = match result? {
            Ok(p) => p,
            Err(f) => return Ok(Err(f)),
        };
        b.input_cache.insert(cache_key, producer.clone());
        producers.push(producer);
    }
    *failed = None;
    if let Some(passes) = effects.passes.with_input_plans(producers) {
        effects.passes = passes;
        Ok(Ok(effects))
    } else {
        Ok(Err(Feature::Definition(
            "Effect host cannot bind producer plans".into(),
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_windows_match_the_compositor() {
        // A 2:1 source in a 1:1 box.
        assert_eq!(fit_uv("cover", 2.0, 1.0, 1.0, 1.0), [0.25, 0.0, 0.5, 1.0]);
        assert_eq!(fit_uv("contain", 2.0, 1.0, 1.0, 1.0), [0.0, -0.5, 1.0, 2.0]);
        assert_eq!(fit_uv("fill", 2.0, 1.0, 1.0, 1.0), [0.0, 0.0, 1.0, 1.0]);
        // A 1:2 source in a 1:1 box.
        assert_eq!(fit_uv("contain", 1.0, 2.0, 1.0, 1.0), [-0.5, 0.0, 2.0, 1.0]);
    }

    fn parse(s: &str) -> Node {
        Node::from_value(pm_model::json::parse(s).unwrap(), 0)
    }

    /// Empty boundary groups (`draw_layer`): a group with effects whose
    /// one member is outside its span at the frame's time.
    mod empty_groups {
        use super::*;
        use crate::effects::bounds::tests::{DOT_MATRIX, dot_matrix_definition};
        use pm_protocol::definitions::DefinitionKind;
        use serde_json::{Value, json};

        pub(super) fn ch(v: Value) -> Value {
            json!({"v": v, "kf": [], "expr": null})
        }

        fn transform() -> Value {
            let mut p = serde_json::Map::new();
            for (key, value) in [
                ("position.x", 160.),
                ("position.y", 90.),
                ("position.z", 0.),
                ("anchor.x", 0.),
                ("anchor.y", 0.),
                ("anchor.z", 0.),
                ("scale.x", 100.),
                ("scale.y", 100.),
                ("scale.z", 100.),
                ("rotation", 0.),
                ("rotation.x", 0.),
                ("rotation.y", 0.),
                ("orientation.x", 0.),
                ("orientation.y", 0.),
                ("orientation.z", 0.),
                ("opacity", 100.),
                ("skew", 0.),
                ("perspective", 50.),
            ] {
                p.insert(key.into(), ch(json!(value)));
            }
            Value::Object(p)
        }

        pub(super) fn layer(
            id: &str,
            ty: &str,
            d: Value,
            from: f64,
            group: Option<&str>,
            fx: Value,
        ) -> Value {
            json!({
                "id": id, "type": ty, "name": id, "from": from, "dur": 1, "on": true,
                "lock": false, "shy": false, "threeD": false, "solo": false, "blend": "normal",
                "mblur": false, "parent": null, "group": group, "matteSource": null,
                "p": transform(), "fx": fx, "transitionIn": null, "transitionOut": null,
                "masks": [], "d": d
            })
        }

        /// A group `g` with `fx` (and `edit` applied to it) holding one solid
        /// that starts at `member_from` (seconds; the frame is at 0.5 s).
        fn document(fx: Value, member_from: f64, edit: impl Fn(&mut Value)) -> pm_model::Document {
            let mut group = layer("g", "group", json!({}), 0., None, fx);
            group["dur"] = json!(10);
            edit(&mut group);
            let member = layer(
                "s",
                "solid",
                json!({"w": 100, "h": 50, "color": "#F0C040"}),
                member_from,
                Some("g"),
                json!([]),
            );
            let root = pm_model::json::parse(
                &json!({
                    "id": "p", "compId": "c", "w": 320, "h": 180, "fps": 30, "dur": 10,
                    "comps": {}, "layers": [group, member]
                })
                .to_string(),
            )
            .unwrap();
            pm_model::Document::new(Some(pm_model::canonical::canonical_project(root)), 1)
        }

        /// The built-ins and `dot-matrix-resolve` with `source`, translated.
        fn host(source: &str) -> crate::effects::Effects {
            let mut effects = crate::effects::Effects::new("test");
            let mut set = crate::effects::builtin_definitions();
            set.definitions.push(dot_matrix_definition(source));
            effects.set_snapshot(&set).unwrap();
            for id in ["blur", "gradient", "dot-matrix-resolve"] {
                assert!(
                    matches!(
                        effects.status(DefinitionKind::Effect, id),
                        Some(crate::effects::Status::Ready)
                    ),
                    "{id} translates"
                );
            }
            effects
        }

        /// The top level's draws at 0.5 s (every build reports nothing).
        fn draws(
            effects: &crate::effects::Effects,
            doc: &pm_model::Document,
            options: BuildOptions,
        ) -> usize {
            let comp = Comp::resolve(doc, "c").unwrap();
            let mut ev = Evaluator::new();
            let assets = crate::MapResolver::default();
            let (plan, b) = build_reusing(
                &mut ev,
                &comp,
                &comp,
                0.5,
                320,
                180,
                (1., 1.),
                &assets,
                Some(effects),
                crate::scene3d::Options3d::default(),
                None,
                options,
                None,
                None,
            );
            assert!(b.failures.is_empty(), "{:?}", b.failures);
            assert!(b.unsupported.is_empty(), "{:?}", b.unsupported);
            plan.draws.len()
        }

        fn dots() -> Value {
            json!({"id": "dm", "type": "dot-matrix-resolve", "on": true,
                "p": {"resolve": ch(json!(40)), "detail": ch(json!(2.5)), "pitch": ch(json!(10))}})
        }
        fn blur() -> Value {
            json!({"id": "b", "type": "blur", "on": true, "p": {"amount": ch(json!(6))}})
        }
        fn gradient() -> Value {
            json!({"id": "gr", "type": "gradient", "on": true, "p": {}})
        }

        #[test]
        fn point_edit_opacity_dims_each_unselected_branch_once() {
            let alpha = {
                let solid = |id, group| layer(
                    id, "solid", json!({"w": 40, "h": 30, "color": "#fff"}), 0., group, json!([]),
                );
                let layers = [
                    solid("selected", Some("owner")),
                    solid("sibling", Some("owner")),
                    layer("owner", "group", json!({}), 0., None, json!([])),
                    layer("other", "group", json!({}), 0., None, json!([])),
                    solid("child", Some("other")),
                ];
                let root = pm_model::json::parse(&json!({
                    "id":"p", "compId":"c", "w":320, "h":180, "fps":30, "dur":1,
                    "comps":{}, "layers": layers
                }).to_string()).unwrap();
                let document = pm_model::Document::new(Some(pm_model::canonical::canonical_project(root)), 1);
                let comp = Comp::resolve(&document, "c").unwrap();
                let mut evaluator = Evaluator::new();
                let mut scope = Scope::new(&mut evaluator, &comp, &comp);
                let selected = &scope.layers()[0];
                let alpha: Vec<_> = scope.layers().iter().map(|layer| {
                    point_edit_branch_opacity(&mut scope, selected, layer).unwrap()
                }).collect();
                alpha
            };
            assert_eq!(alpha, [1., 0.3, 1., 0.3, 1.]);
        }

        #[test]
        fn a_group_that_draws_nothing_through_zero_preserving_effects_is_left_out() {
            let effects = host(DOT_MATRIX);
            let none = |_: &mut Value| {};
            let half = |g: &mut Value| g["p"]["opacity"] = ch(json!(50));
            let o = BuildOptions::default();
            for fx in [
                json!([]),
                json!([dots()]),
                json!([blur()]),
                json!([blur(), dots()]),
            ] {
                // A member that draws: the group draws.
                assert_eq!(
                    draws(&effects, &document(fx.clone(), 0., none), o.clone()),
                    1,
                    "{fx}"
                );
                // None does: left out.
                assert_eq!(
                    draws(&effects, &document(fx.clone(), 5., none), o.clone()),
                    0,
                    "{fx}"
                );
                // Kept for the depth and id surface.
                let keep = BuildOptions {
                    keep_empty_groups: true,
                    ..o.clone()
                };
                assert_eq!(
                    draws(&effects, &document(fx.clone(), 5., half), keep),
                    1,
                    "{fx}"
                );
                // At half opacity (a boundary for that alone without
                // effects): left out the same way.
                assert_eq!(draws(&effects, &document(fx, 5., half), o.clone()), 0);
            }
            // An effect switched off is not a stage.
            let mut off = gradient();
            off["on"] = json!(false);
            assert_eq!(
                draws(&effects, &document(json!([off]), 5., half), o.clone()),
                0
            );
        }

        #[test]
        fn a_group_whose_stages_can_draw_from_nothing_is_kept() {
            let effects = host(DOT_MATRIX);
            let none = |_: &mut Value| {};
            let o = BuildOptions::default();
            // A generator draws from a transparent input.
            assert_eq!(
                draws(&effects, &document(json!([gradient()]), 5., none), o.clone()),
                1
            );
            assert_eq!(
                draws(
                    &effects,
                    &document(json!([dots(), gradient()]), 5., none),
                    o.clone()
                ),
                1
            );
            // A non-normal blend.
            let multiply = |g: &mut Value| g["blend"] = json!("multiply");
            assert_eq!(
                draws(
                    &effects,
                    &document(json!([dots()]), 5., multiply),
                    o.clone()
                ),
                1
            );
            // `dot-matrix-resolve` from another source (one byte changed):
            // not the reviewed program.
            let at = DOT_MATRIX.find("* 0.5").unwrap() + "* 0.".len();
            let mut changed = DOT_MATRIX.to_owned();
            changed.replace_range(at..at + 1, "6");
            let unreviewed = host(&changed);
            assert_eq!(
                draws(
                    &unreviewed,
                    &document(json!([dots()]), 5., none),
                    o.clone()
                ),
                1
            );
            assert_eq!(
                draws(&unreviewed, &document(json!([dots()]), 0., none), o),
                1
            );
        }
    }

    /// A composition that holds layers of itself.
    pub(super) mod nested_compositions {
        use super::empty_groups::layer;
        use super::*;
        use serde_json::{Value, json};
        use std::collections::HashSet;

        thread_local! {
            /// Limits (held, planned) in place of the frame's own.
            pub(in crate::plan) static LIMITS: std::cell::Cell<Option<(u32, u32)>> =
                const { std::cell::Cell::new(None) };
        }

        /// A document whose open composition holds one precomp layer of
        /// `inner`, a composition of 64 x 36 holding `layers`.
        fn document(blurred: bool, layers: Vec<Value>, comps: Value) -> pm_model::Document {
            let mut comps = comps;
            comps["n"] = comp(layers);
            let root = pm_model::json::parse(
                &json!({
                    "id": "p", "compId": "c", "w": 320, "h": 180, "fps": 30, "dur": 10,
                    "layers": [precomp("top", "n", blurred)], "comps": comps
                })
                .to_string(),
            )
            .unwrap();
            pm_model::Document::new(Some(pm_model::canonical::canonical_project(root)), 1)
        }

        fn comp(layers: Vec<Value>) -> Value {
            json!({"id": "n", "name": "n", "w": 64, "h": 36, "fps": 30, "dur": 10,
                "layers": layers})
        }

        fn precomp(id: &str, comp: &str, blurred: bool) -> Value {
            let d = json!({"comp": comp, "w": 64, "h": 36});
            let mut l = layer(id, "precomp", d, 0., None, json!([]));
            l["dur"] = json!(10);
            l["mblur"] = json!(blurred);
            l
        }

        /// `per_level` precomp layers of composition `n` inside `n` itself.
        fn inside_itself(per_level: usize, blurred: bool) -> pm_model::Document {
            let layers = (0..per_level)
                .map(|i| precomp(&format!("n{i}"), "n", blurred))
                .collect();
            document(blurred, layers, json!({}))
        }

        /// The compositing passes a build of the open composition planned
        /// with `samples` shutter samples, and what it reported.
        fn build(doc: &pm_model::Document, samples: u32) -> (u64, Vec<LayerFailure>) {
            let comp = Comp::resolve(doc, "c").unwrap();
            let mut ev = Evaluator::new();
            let assets = crate::MapResolver::default();
            let before = pm_perf::read(pm_perf::Counter::CompPasses);
            let (_, b) = build_reusing(
                &mut ev,
                &comp,
                &comp,
                0.5,
                320,
                180,
                (1., 1.),
                &assets,
                None,
                crate::scene3d::Options3d::default(),
                None,
                BuildOptions {
                    blur: (samples > 1).then_some(crate::motion::Blur {
                        samples,
                        shutter_frames: 0.5,
                    }),
                    ..Default::default()
                },
                None,
                None,
            );
            (
                pm_perf::read(pm_perf::Counter::CompPasses) - before,
                b.failures,
            )
        }

        /// Runs `f` with these limits in place of the frame's.
        fn limited<T>(held: u32, planned: u32, f: impl FnOnce() -> T) -> T {
            LIMITS.set(Some((held, planned)));
            let result = f();
            LIMITS.set(None);
            result
        }

        /// Two layers of itself: 1 + 2 + 4 + 8 + 16 + 32 nested passes down
        /// to the depth limit, all of them planned.
        #[test]
        fn a_composition_inside_itself_is_planned_to_the_depth_limit() {
            if !pm_perf::ENABLED {
                return;
            }
            let (passes, failures) = build(&inside_itself(2, false), 1);
            assert!(failures.is_empty(), "{failures:?}");
            assert_eq!(passes, 1 + 63);
        }

        /// Eight layers of itself are 37,449 nested passes: a frame allowed
        /// fewer stops there and names each layer it left out once.
        #[test]
        fn a_frame_holds_a_bounded_number_of_nested_compositions() {
            if !pm_perf::ENABLED {
                return;
            }
            let doc = inside_itself(8, false);
            let (passes, failures) = limited(4096, u32::MAX, || build(&doc, 1));
            assert_eq!(passes, 1 + 4096);
            let left_out: HashSet<_> = failures.iter().map(|f| &f.layer).collect();
            assert_eq!(left_out.len(), failures.len(), "{failures:?}");
            assert!(!failures.is_empty());
            for failure in &failures {
                assert_eq!(failure.composition, "n");
                assert!(
                    failure.message.contains("nests more than 4096"),
                    "{failure:?}"
                );
            }
        }

        /// Shutter samples that come out the same are dropped again and do
        /// not count as held: at most a level's samples at a time do.
        #[test]
        fn equal_shutter_samples_are_not_held() {
            if !pm_perf::ENABLED {
                return;
            }
            let doc = document(
                true,
                vec![precomp("a", "a", true)],
                json!({"a": comp(vec![])}),
            );
            // 16 of the outer level, one of each one's inner level, and the
            // 15 more of the inner level being compared.
            let (passes, failures) = limited(48, u32::MAX, || build(&doc, 16));
            assert!(failures.is_empty(), "{failures:?}");
            assert_eq!(passes, 1 + 16 + 256);
        }

        /// What motion blur plans and drops again is bounded too.
        #[test]
        fn a_frame_plans_a_bounded_number_of_nested_compositions() {
            if !pm_perf::ENABLED {
                return;
            }
            let doc = inside_itself(1, true);
            let (passes, failures) = limited(u32::MAX, 5000, || build(&doc, 16));
            assert_eq!(passes, 1 + 5000);
            let left_out: Vec<_> = failures.iter().map(|f| f.layer.as_str()).collect();
            assert_eq!(left_out, ["n0", "top"], "each once");
            assert!(failures[0].message.contains("nests more than 5000"));
        }
    }

    /// Lookups that read an index of the layers answer as the search of the
    /// whole stack they replace.
    mod layer_lookups {
        use super::empty_groups::layer;
        use super::*;
        use serde_json::{Value, json};

        /// A stored document whose open composition holds `layers` as they are.
        fn document(layers: Value) -> pm_model::Document {
            let root = json!({"id": "p", "compId": "c", "w": 320, "h": 180, "fps": 30,
                "dur": 10, "comps": {}, "layers": layers});
            pm_model::Document::new(
                Some(pm_model::json::parse(&root.to_string()).unwrap()),
                1,
            )
        }

        fn place(layers: &[Node], found: Option<&Node>) -> Option<usize> {
            found.map(|f| layers.iter().position(|l| std::ptr::eq(l, f)).unwrap())
        }

        /// Repeated ids, ids that are not strings, layers without one, a
        /// missing source and a hole in the list.
        #[test]
        fn a_matte_source_is_the_first_layer_with_its_id() {
            let doc = document(json!([
                {"id": "a", "matteSource": "b"},
                {"id": "b", "matteSource": "b"},
                {"id": "b", "matteSource": "a"},
                {"id": "c", "matteSource": "missing"},
                {"id": 7, "matteSource": 7},
                {"id": 7, "matteSource": "7"},
                {"id": "7", "matteSource": null},
                {"id": null, "matteSource": true},
                {"id": true, "matteSource": false},
                {"matteSource": ""},
                {"id": "", "matteSource": 0},
                {"id": 0},
                null,
                {"id": "d", "matteSource": {"id": "a"}},
                {"id": {"id": "a"}, "matteSource": ["b"]},
            ]));
            let comp = Comp::resolve(&doc, "c").unwrap();
            let mut ev = Evaluator::new();
            let mut scope = Scope::new(&mut ev, &comp, &comp);
            let layers = scope.layers();
            let found: Vec<_> = layers
                .iter()
                .map(|l| place(layers, composite::build::matte_source(&mut scope, l)))
                .collect();
            // `proj.layers.find(l => l.id === L.matteSource)`.
            let searched: Vec<_> = layers
                .iter()
                .map(|layer| {
                    let id = node::get(layer, b"matteSource").to_js();
                    layers.iter().position(|l| {
                        pm_eval::js_sem::strict_eq(&node::get(l, b"id").to_js(), &id)
                    })
                })
                .collect();
            assert_eq!(found, searched);
            assert_eq!(
                found[..9],
                [Some(1), Some(1), Some(0), None, Some(4), Some(6), Some(7), Some(8), None]
            );
        }

        /// `groupContainsSolo(group, layers)` as the compositor reads it.
        fn searched<'d>(
            scope: &mut Scope<'_, 'd>,
            all: &[&'d Node],
            id: &JsValue,
        ) -> JsResult<bool> {
            for &l in all {
                if !js::flag(l, "solo") {
                    continue;
                }
                for a in scope.group_ancestors(l)? {
                    if pm_eval::js_sem::strict_eq(&node::get(a, b"id").to_js(), id) {
                        return Ok(true);
                    }
                }
            }
            Ok(false)
        }

        /// For each layer's id: the answer of the facts and of the search.
        fn solo_answers(layers: Value) -> Vec<(Result<bool, String>, Result<bool, String>)> {
            let doc = document(layers);
            let comp = Comp::resolve(&doc, "c").unwrap();
            let mut ev = Evaluator::new();
            let mut scope = Scope::new(&mut ev, &comp, &comp);
            let all: Vec<&Node> = scope.layers().iter().collect();
            let facts = PassFacts::of(&all);
            all.iter()
                .map(|l| {
                    let id = node::get(l, b"id");
                    (
                        facts
                            .group_holds_solo(&mut scope, &all, &id)
                            .map_err(|e| e.to_string()),
                        searched(&mut scope, &all, &id.to_js()).map_err(|e| e.to_string()),
                    )
                })
                .collect()
        }

        /// Nested groups, a repeated id, a number for an id, a cycle and a
        /// `group` that names a layer of another type.
        #[test]
        fn a_group_holds_solo_when_a_solo_layer_is_inside_it() {
            let answers = solo_answers(json!([
                {"id": "g1", "type": "group"},
                {"id": "s1", "type": "solid", "group": "g1", "solo": true},
                {"id": "g2", "type": "group"},
                {"id": "s2", "type": "solid", "group": "g2"},
                {"id": "outer", "type": "group"},
                {"id": "inner", "type": "group", "group": "outer"},
                {"id": "s3", "type": "solid", "group": "inner", "solo": true},
                {"id": "g2", "type": "group", "solo": true},
                {"id": 5, "type": "group"},
                {"id": "s4", "type": "solid", "group": 5, "solo": true},
                {"id": "loop-a", "type": "group", "group": "loop-b"},
                {"id": "loop-b", "type": "group", "group": "loop-a", "solo": true},
                {"id": "s5", "type": "solid", "group": "s2", "solo": true},
                {"type": "solid", "solo": true},
                {"id": "r", "type": "solid"},
            ]));
            let held = [
                true, false, false, false, true, true, false, false, true, false, true, false,
                false, false, false,
            ];
            for (i, (found, searched)) in answers.iter().enumerate() {
                assert_eq!(found, searched, "layer {i}");
                assert_eq!(found, &Ok(held[i]), "layer {i}");
            }
        }

        /// A hole in the list throws for a solo layer in a group, as reading
        /// the group ancestors does, and for no other.
        #[test]
        fn a_hole_in_the_layers_throws_for_a_grouped_solo_layer() {
            let grouped = solo_answers(json!([
                null,
                {"id": "g", "type": "group"},
                {"id": "s", "type": "solid", "solo": true},
                {"id": "t", "type": "solid", "group": "g", "solo": true},
            ]));
            for (i, (found, searched)) in grouped.iter().enumerate() {
                assert_eq!(found, searched, "layer {i}");
                assert!(found.is_err(), "layer {i}");
            }
            let loose = solo_answers(json!([
                null,
                {"id": "g", "type": "group"},
                {"id": "s", "type": "solid", "solo": true},
            ]));
            for (i, (found, searched)) in loose.iter().enumerate() {
                assert_eq!(found, searched, "layer {i}");
                assert_eq!(found, &Ok(false), "layer {i}");
            }
        }

        /// With a solo layer on, a boundary group is drawn when it holds one
        /// at any depth, and its own pass draws the group on the way to it.
        #[test]
        fn solo_draws_the_groups_around_a_solo_layer() {
            let solid = |id: &str, group: Option<&str>, solo: bool| {
                let d = json!({"w": 40, "h": 30, "color": "#fff"});
                let mut l = layer(id, "solid", d, 0., group, json!([]));
                l["solo"] = json!(solo);
                l
            };
            let group = |id: &str, parent: Option<&str>| {
                let mut l = layer(id, "group", json!({}), 0., parent, json!([]));
                l["blend"] = json!("screen");
                l["dur"] = json!(10);
                l
            };
            let layers = json!([
                group("holds", None),
                solid("held", Some("holds"), true),
                group("empty", None),
                solid("unheld", Some("empty"), false),
                group("outer", None),
                group("inner", Some("outer")),
                solid("deep", Some("inner"), true),
                solid("alone", None, false),
            ]);
            let root = pm_model::json::parse(
                &json!({"id": "p", "compId": "c", "w": 320, "h": 180, "fps": 30, "dur": 10,
                    "comps": {}, "layers": layers})
                .to_string(),
            )
            .unwrap();
            let doc =
                pm_model::Document::new(Some(pm_model::canonical::canonical_project(root)), 1);
            let comp = Comp::resolve(&doc, "c").unwrap();
            let mut ev = Evaluator::new();
            let assets = crate::MapResolver::default();
            let before = pm_perf::read(pm_perf::Counter::CompPasses);
            let (plan, b) = build_reusing(
                &mut ev,
                &comp,
                &comp,
                0.5,
                320,
                180,
                (1., 1.),
                &assets,
                None,
                crate::scene3d::Options3d::default(),
                None,
                BuildOptions::default(),
                None,
                None,
            );
            assert!(b.failures.is_empty(), "{:?}", b.failures);
            let mut drawn: Vec<&str> = plan.draws.iter().map(|d| d.layer.as_str()).collect();
            drawn.dedup();
            assert_eq!(drawn, ["outer", "holds"]);
            // The frame, `holds`, `outer` and `inner`: not `empty`.
            if pm_perf::ENABLED {
                assert_eq!(pm_perf::read(pm_perf::Counter::CompPasses) - before, 4);
            }
        }
    }

    #[test]
    fn fills_normalize_like_the_model() {
        let f = normalize_fill(None, Some(&parse("\"#102030\"")));
        assert_eq!(f.kind, "solid");
        assert_eq!(f.stops, vec![("#102030".into(), 0.0)]);
        let v = parse(
            r##"{"type":"linear","angle":400,"stops":[{"color":"#ff0000","position":80},{"color":"bad","position":20}]}"##,
        );
        let f = normalize_fill(Some(&v), Some(&parse("\"#000000\"")));
        assert_eq!(f.angle, 180.0);
        assert_eq!(
            f.stops,
            vec![("#000000".into(), 20.0), ("#FF0000".into(), 80.0)]
        );
        let v = parse(r##"{"type":"radial","stops":[{"color":"#00ff00"}]}"##);
        let f = normalize_fill(Some(&v), None);
        assert_eq!(f.stops.len(), 2);
        assert_eq!(f.stops[1], ("#00FF00".into(), 100.0));
        let v = parse(r##"{"type":"weird"}"##);
        assert_eq!(normalize_fill(Some(&v), None).kind, "solid");
    }
}
