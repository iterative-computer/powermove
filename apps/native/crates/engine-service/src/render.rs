//! Adapted from engine-host: bounded cached/leased surfaces, nonblocking GPU
//! completion and exact Metal-device injection. The final consumer is the viewer.
use crate::policy::{Moment, Output};
use crate::trace::{Trace, now};
use anyhow::{Result, anyhow, bail};
use foreign_types::ForeignTypeRef;
use pm_gpu::{Gpu, Target, bridge_out::surface::ExportedSurface};
use pm_protocol::snapshot::CompatNeed;
use pm_protocol::{
    color::Precision,
    common::{Size, Ticks},
    interop::{SurfaceFormat, SurfaceRequest},
};
use pm_render::{LayerFailure, RenderError, Renderer};
use std::{
    collections::VecDeque,
    sync::{Arc, atomic::AtomicBool},
    time::{Duration, Instant},
};

/// One immutable render input. Content identity rotates on document, comp,
/// assets, definitions or fonts; it is independent of display output identity.
#[derive(Clone)]
pub struct Scene {
    pub doc: Arc<pm_model::Document>,
    pub comp: String,
    pub media: Arc<pm_export::render::MediaPaths>,
    pub content: u64,
}
/// The viewer's rendered-frame cache (RGBA16F surfaces).
const FRAME_CACHE_BYTES: u64 = 128 * 1024 * 1024;
pub(crate) const CACHED_OUTPUT_FRAMES: u64 = 8;
/// Playing frames wait finished for this long, beside the one on screen: what
/// a frame dearer than its time (a scene cut in, a still decoded) may take
/// before one is dropped.
const PLAYING_AHEAD_SECONDS: f64 = 0.15;
/// How long before a cut its 3D scene is begun: a garden of a million
/// triangles takes over a second while the shot before it plays on, and three
/// where Metal has not compiled its pipelines on this Mac before.
#[cfg(feature = "kernel")]
const SHOT_AHEAD_SECONDS: f64 = 5.;
/// Frames without 3D this near to some keep its scene on the GPU: hundreds of
/// megabytes, but making it anew stops playback for a third of a second, and
/// for several while its pipelines were never compiled.
#[cfg(feature = "kernel")]
const STUDIO_NEAR_SECONDS: f64 = 10.;
/// Closer than this, the cut gets there first.
#[cfg(feature = "kernel")]
const SHOT_LEAST_SECONDS: f64 = 0.1;
/// The frames that may wait drawn ahead when each shows for `frame` seconds:
/// none while they are drawn at their turn only, or while memory is short.
fn playing_ahead(frame: Option<f64>, pressure: crate::memory::Pressure) -> usize {
    frame
        .filter(|_| pressure == crate::memory::Pressure::Normal)
        .map_or(0, |frame| (PLAYING_AHEAD_SECONDS / frame).ceil() as usize)
}
fn focus_group_key(group: Option<&str>) -> u64 {
    let Some(group) = group else {
        return 0;
    };
    use std::hash::{Hash, Hasher};
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    group.hash(&mut hash);
    hash.finish().max(1)
}
/// The most output surfaces the engine keeps, of every size together. A
/// frame finding all of them held by frames on screen or in flight takes one
/// past it (the pool comes back as they land); twice it held is a leak.
const POOL_BOUND: usize = 11;
/// The most a paused composition-size surface may take: keeps a full 4K
/// RGBA16F paused surface (63.3 MiB) eligible at 100% scale.
pub const PAUSED_FULL_BYTES: u64 = 64 * 1024 * 1024;
/// Projects large enough that a speculative plan or one GPU submission
/// can keep the viewer waiting well past its next refresh.
const LARGE_SCENE_LAYERS: usize = 256;

pub(crate) fn large_scene(scene: &Scene) -> bool {
    pm_eval::Comp::resolve(&scene.doc, &scene.comp)
        .is_ok_and(|comp| comp.layers().len() >= LARGE_SCENE_LAYERS)
}
/// Keep enough of the grant for a still at a cut, with a startup reserve
/// for the next video when recent frames have only drawn stills or graphics.
fn playback_cache_parts(reads_video: bool) -> (u64, u64, u64, u64, u64, u64) {
    if reads_video {
        (20, 14, 15, 7, 37, 7)
    } else {
        (4, 18, 5, 17, 46, 10)
    }
}

/// What a playing viewer's working targets and pyramids may keep: their part
/// of the grant, or two thirds of `spare` ([`crate::memory::playback_allowance`]).
/// The last third is left for the stills of the next cut, which may take half
/// of the grant. Finished frames `waiting` for their turn come out of theirs.
fn playback_target_budget(part: u64, spare: u64, waiting: u64) -> u64 {
    part.max((spare / 3 * 2).saturating_sub(waiting))
}

/// What of the output `surfaces` is not charged to the grant: past the frame
/// cache's own bytes and a frame in flight, those waiting take up to a third
/// of `spare`.
fn waiting_bytes(surfaces: u64, frame: u64, spare: u64) -> u64 {
    surfaces
        .saturating_sub(FRAME_CACHE_BYTES + frame)
        .min(spare / 3)
}

/// The pool can borrow unused pyramid space within the target allowance.
fn playback_pool_budget(targets: u64, spare: u64) -> u64 {
    targets.min((96 << 20).max(spare / 3 * 2))
}

/// One viewer frame's request. The renderer's playback path, never an export.
#[derive(Clone, Copy, Debug)]
pub struct FrameSpec {
    pub time: Ticks,
    pub output: Output,
    pub moment: Moment,
    /// Render resolution as a share of `output`; the final pass scales once.
    pub scale: f64,
    /// Playing frames: video waits for exact frames until here, then stands in.
    pub decode_deadline: Option<Instant>,
    /// The exact picture is read (a capture): the final resampler, whatever
    /// the moment and scale.
    pub exact: bool,
    /// The settled picture of a paused frame whose drawable is the
    /// composition's own size: the final picture, drawn once the viewer
    /// has rested, after the preview of the same time and size
    /// ([`Self::final_picture`]).
    pub settled: bool,
}
impl FrameSpec {
    pub fn exact(time: Ticks, output: Output) -> Self {
        Self {
            time,
            output,
            moment: Moment::Paused,
            scale: 1.,
            decode_deadline: None,
            exact: true,
            settled: false,
        }
    }
    /// A paused frame at Full shows the composition as an export draws it:
    /// rendered at the composition's size (After Effects' Full) and scaled
    /// down to the drawable once, by the final pass's area filter, so
    /// pixel-sized effects (an ASCII grid, grain, dither) and text weight
    /// look as they do in a delivered file at any zoom. Zoomed-in views (a
    /// crop) and frames of other moments keep their scale. Bounded at 4×
    /// the drawable.
    pub fn paused_full_scale(scene: &Scene, output: &Output) -> f64 {
        if output.is_zoomed() || output.width == 0 || output.height == 0 {
            return 1.;
        }
        let Ok(comp) = pm_eval::Comp::resolve(&scene.doc, &scene.comp) else {
            return 1.;
        };
        let side = |key: &str| {
            let v = pm_eval::node::to_number(comp.member(key));
            if v.is_finite() && v > 0. { v } else { 0. }
        };
        let ratio = (side("w") / f64::from(output.width)).max(side("h") / f64::from(output.height));
        let scale = ratio.clamp(1., 4.);
        // Admitted whole within [`PAUSED_FULL_BYTES`] (RGBA16F), or not at
        // all: a share of the way gives neither the delivered pixel grid nor
        // the drawable's (an 8K composition in a 4K drawable draws at the
        // drawable's size). A side one pixel longer bounds the rounding.
        let side = |v: u32| (f64::from(v) * scale).round() + 1.;
        if side(output.width) * side(output.height) * 8. <= PAUSED_FULL_BYTES as f64 {
            scale
        } else {
            1.
        }
    }
    /// Simple, static title cards can keep the composition's text pixel
    /// grid during playback too. A Full pause then changes neither glyph
    /// hinting nor weight. Effects, footage and animated titles retain
    /// the normal playback resolution policy. One surface must fit in a
    /// quarter of this renderer's existing grant; the output pool keeps its
    /// half-grant bound, leaving room for text and intermediate targets.
    pub fn text_grid_scale(scene: &Scene, output: &Output, grant: u64) -> Option<f64> {
        use pm_eval::node;
        let comp = pm_eval::Comp::resolve(&scene.doc, &scene.comp).ok()?;
        let layers = node::array(comp.member("layers"))?;
        let mut titles = 0;
        let mut remaining = 4096;
        for layer in layers {
            if node::member(Some(layer), "on").is_some_and(|n| !node::truthy(Some(n)))
                || node::is_str(node::member(Some(layer), "type"), "audio")
            {
                continue;
            }
            if !node::is_str(node::member(Some(layer), "type"), "text")
                || node::truthy(node::member(Some(layer), "mblur"))
                || ["parent", "group", "matteSource"]
                    .iter()
                    .any(|key| node::truthy(node::member(Some(layer), key)))
                || !static_title(layer, 0, &mut remaining)
            {
                return None;
            }
            titles += 1;
            if titles > 8 {
                return None;
            }
        }
        if titles == 0 {
            return None;
        }
        let scale = Self::paused_full_scale(scene, output);
        let size = composition_size(scene)?;
        let bytes = u64::from(size.width)
            .saturating_mul(u64::from(size.height))
            .saturating_mul(8);
        (bytes <= grant / 4).then_some(scale)
    }
    /// Whether this frame is the final picture of its time: a capture, or
    /// the picture a paused viewer settles on, the whole composition at its
    /// own size (the refinement above the drawable's size, or the settled
    /// frame of a drawable of exactly that size). It is drawn from the
    /// sources and with the effect passes an export draws with, so it is
    /// the picture a rendered frame on disk holds: a paused picture is the
    /// same before and after its range is rendered. Every other viewer
    /// frame is a preview (the picture a paused viewer shows at once, kept
    /// until the settled one is ready), and a paused one is never replaced
    /// by the frame on disk.
    pub(crate) fn final_picture(&self, scene: &Scene) -> bool {
        self.exact
            || (self.moment == Moment::Paused
                && (self.whole_composition(scene).is_some()
                    || (self.settled && self.scale == 1. && self.fills_composition(scene))))
    }
    /// Whether a paused frame of this output is followed by a settled one
    /// ([`Self::final_picture`]): its refinement at the composition's size,
    /// or the final picture on a drawable of that size.
    pub(crate) fn settles(&self, scene: &Scene) -> bool {
        Self::paused_full_scale(scene, &self.output) > 1. || self.fills_composition(scene)
    }
    /// Whether the drawable is the whole composition at its own size.
    pub(crate) fn fills_composition(&self, scene: &Scene) -> bool {
        self.output.crop.is_none()
            && composition_size(scene) == Some(Size::new(self.output.width, self.output.height))
    }
    /// Whether a paused frame of this output settles on the final picture
    /// ([`Self::final_picture`]), at once or by its refinement: where the
    /// frame on disk may be shown for it. A reduced quality never does.
    pub(crate) fn settles_final(&self, scene: &Scene) -> bool {
        let refined = FrameSpec {
            scale: Self::paused_full_scale(scene, &self.output),
            ..*self
        };
        self.scale >= 1.
            && (refined.whole_composition(scene).is_some() || self.fills_composition(scene))
    }
    /// Whether stills are read at the view's resolution (ImageIO's
    /// filtered thumbnail of the original): every preview frame. A final
    /// picture reads the originals, which the engine lets go of once it is
    /// drawn (held, they cost gigabytes on large images).
    pub(crate) fn preview_stills(&self, scene: &Scene) -> bool {
        !self.final_picture(scene)
    }
    /// Whether video frames are converted at the view's resolution: only
    /// for frames a final picture replaces, playing and dragged ones. A
    /// paused frame converts video as the export does, so paused Full shows
    /// the export's pixels.
    pub(crate) fn preview_video(&self) -> bool {
        !self.exact && self.moment != Moment::Paused
    }
    /// A large paused viewport can have an effect that needs the original
    /// canvas. Record that picture behind the viewer on the sliced renderer.
    pub(crate) fn wide_viewport(&self, scene: &Scene) -> bool {
        use pm_eval::node::{array, member, truthy};

        let Some(crop) = self.output.crop.filter(|_| {
            self.moment == Moment::Paused && !self.exact && self.output.is_zoomed()
        }) else {
            return false;
        };
        if f64::from(crop.canvas_width) * f64::from(crop.canvas_height)
            * self.scale * self.scale < (12 << 20) as f64
        {
            return false;
        }
        pm_eval::Comp::resolve(&scene.doc, &scene.comp).is_ok_and(|comp| {
            comp.layers().iter().any(|layer| {
                array(member(Some(layer), "fx")).is_some_and(|fx| {
                    fx.iter().any(|effect| member(Some(effect), "on").is_none_or(|on| truthy(Some(on))))
                })
            })
        })
    }

    pub(crate) fn render_size(&self) -> Size {
        let px = |v: u32| ((f64::from(v) * self.scale).round() as u32).max(1);
        Size::new(px(self.output.width), px(self.output.height))
    }
    /// The 3D camera always fills its target. Draw the layers together at
    /// the composition aspect, then crop once in the viewer. Magnifying
    /// the view never allocates a magnified render target.
    fn studio_canvas(&self, comp: Size) -> Size {
        let Some(crop) = self.output.crop else { return comp };
        let w = f64::from(comp.width);
        let h = f64::from(comp.height);
        let canvas_scale = (f64::from(crop.canvas_width) / w)
            .min(f64::from(crop.canvas_height) / h);
        let budget_scale = (PAUSED_FULL_BYTES as f64 / (8. * w * h)).sqrt();
        let scale = (canvas_scale * self.scale).min(1.).min(budget_scale);
        let side = |v: f64| ((v * scale).floor() as u32).max(1);
        Size::new(side(w), side(h))
    }
    /// The composition's own size, when this frame is the whole composition
    /// at its own size: a frame at the paused Full scale above 1
    /// ([`Self::paused_full_scale`]: paused or captured, not zoomed, within
    /// its bounds). It is drawn on the composition's pixel grid exactly, as
    /// an export and a rendered frame on disk are, and presented as they
    /// are (the drawable's window of the canvas, one footprint filter):
    /// `output × scale` rounds to another size whenever the drawable's
    /// aspect is a pixel off the composition's (1081 rows for 1080).
    pub(crate) fn whole_composition(&self, scene: &Scene) -> Option<Size> {
        if self.scale <= 1. || self.scale != Self::paused_full_scale(scene, &self.output) {
            return None;
        }
        composition_size(scene)
    }
    /// The size the frame is rendered at.
    pub(crate) fn size_in(&self, scene: &Scene) -> Size {
        self.whole_composition(scene)
            .unwrap_or_else(|| self.render_size())
    }
    pub(crate) fn request(&self, scene: &Scene) -> Result<pm_render::RenderRequest> {
        use pm_protocol::frame::MotionBlurKind;
        let playing = self.moment == Moment::Playing;
        let whole = self.whole_composition(scene);
        let mut request = pm_render::RenderRequest::sized(
            whole.unwrap_or_else(|| self.render_size()),
            Precision::Float16,
        );
        if let Some(crop) = self.output.crop.filter(|_| whole.is_none()) {
            let comp = pm_eval::Comp::resolve(&scene.doc, &scene.comp)
                .map_err(|_| RenderError::Composition(scene.comp.clone()))?;
            let side = |key: &str| {
                let v = pm_eval::node::to_number(comp.member(key));
                if v.is_finite() && v > 0. { v } else { 1. }
            };
            request.scale = Some((
                f64::from(crop.canvas_width) * self.scale / side("w"),
                f64::from(crop.canvas_height) * self.scale / side("h"),
            ));
            request.origin = Some((
                f64::from(crop.x) * self.scale,
                f64::from(crop.y) * self.scale,
            ));
        }
        // Playing and dragged frames are previews: 6 motion samples playing,
        // 12 dragged. A paused frame and a capture are the picture a
        // delivery draws, and the one a rendered frame on disk holds: the
        // export's count (16, or the composition's own), so a paused
        // picture is the same drawn or read from disk.
        request.motion_blur = pm_render::motion::MotionBlur::Kind(if playing && !self.exact {
            MotionBlurKind::PreviewPlaying
        } else if self.moment == Moment::Scrub && !self.exact {
            MotionBlurKind::PreviewPaused
        } else {
            MotionBlurKind::Export
        });
        request.sampling = self.sampling();
        request.read_ahead = self.read_ahead();
        // A capture and a settled paused frame are the final picture:
        // final output, as an export (effects at the composition's density
        // and over the whole frame, `pm_render::plan`).
        if self.final_picture(scene) {
            request.output_kind = pm_render::OutputKind::Final;
        }
        // 3D stays at the viewer's own tier (Fast or Quality Preview; a
        // capture asks for Final itself): a paused frame is not a delivery.
        request.viewer = true;
        #[cfg(test)]
        SAMPLED
            .lock()
            .unwrap()
            .push((scene.doc.edition(), self.exact, self.moment, self.scale, request.sampling));
        #[cfg(test)]
        MEDIA_SAMPLED
            .lock()
            .unwrap()
            .push((self.exact, self.moment, scene.media.clone()));
        Ok(request)
    }

    /// A drag's reduced frames (a preview the final resampler redraws once
    /// the playhead settles) take the playback resampler; every frame a
    /// person watches, playing or paused, and exact reads such as captures
    /// take the final one (Lanczos-3), so footage and precomps don't sharpen
    /// when playback stops. Its cost on a real project's playing frames was
    /// within run-to-run noise.
    /// Frames of a playing viewer read media ahead (an image sequence's
    /// next files); paused, dragged and exact frames read only their own.
    pub(crate) fn read_ahead(&self) -> bool {
        self.moment == Moment::Playing && !self.exact
    }

    pub(crate) fn sampling(&self) -> pm_render::sampling::Sampling {
        if !self.exact && self.moment == Moment::Scrub && self.scale < 1. {
            pm_render::sampling::Sampling::Playback
        } else {
            pm_render::sampling::Sampling::Final
        }
    }
}
/// The composition's size in whole pixels.
fn composition_size(scene: &Scene) -> Option<Size> {
    let comp = pm_eval::Comp::resolve(&scene.doc, &scene.comp).ok()?;
    let side = |key: &str| {
        let v = pm_eval::node::to_number(comp.member(key)).round();
        (v.is_finite() && v >= 1. && v <= f64::from(u32::MAX)).then_some(v as u32)
    };
    Some(Size::new(side("w")?, side("h")?))
}
/// Bounded conservative check: a title with time-dependent channels,
/// animators, effects or masks keeps the regular playback policy.
fn static_title(node: &pm_model::Node, depth: usize, remaining: &mut usize) -> bool {
    use pm_model::NodeKind;
    if depth > 8 || *remaining == 0 {
        return false;
    }
    *remaining -= 1;
    match node.kind() {
        NodeKind::Object(map) => map.iter().all(|(key, value)| {
            if ["kf", "animators", "fx", "masks"]
                .iter()
                .any(|k| key.as_bytes() == k.as_bytes())
            {
                pm_eval::node::is_nullish(Some(value))
                    || pm_eval::node::array(Some(value)).is_some_and(|a| a.is_empty())
            } else if key.as_bytes() == b"expr" {
                !pm_eval::node::truthy(Some(value))
            } else {
                static_title(value, depth + 1, remaining)
            }
        }),
        NodeKind::Array(values) => {
            values.len() <= 64
                && values.iter().all(|v| static_title(v, depth + 1, remaining))
        }
        NodeKind::String(s) => s.as_bytes().len() <= 4096,
        _ => true,
    }
}
/// A frame that could not be drawn yet: the picture stays and it is drawn again.
#[derive(Debug)]
pub(crate) struct FontsPending(pub(crate) String);
impl std::fmt::Display for FontsPending {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "a frame waited for fonts ({})", self.0)
    }
}
impl std::error::Error for FontsPending {}
/// The frame uses effects no definition provides yet while extensions are
/// still loading: it waits for them instead of drawing them bypassed.
#[derive(Debug)]
pub(crate) struct DefinitionsPending(String);
impl DefinitionsPending {
    /// Names who is loading: the extensions whose id is the waiting effects'
    /// id or prefixes it (`<extension>` or `<extension>.<name>`), or
    /// every extension still loading when one isn't so named.
    pub(crate) fn new(effects: &[&str], loading: &[(String, String)]) -> Self {
        let owner = |effect: &str| {
            loading
                .iter()
                .find(|(id, _)| crate::resources::provides(id, effect))
        };
        let mut names: Vec<&str> = vec![];
        let all_owned = effects.iter().all(|effect| owner(effect).is_some());
        let named: Vec<&(String, String)> = if all_owned {
            effects.iter().filter_map(|effect| owner(effect)).collect()
        } else {
            loading.iter().collect()
        };
        for (_, name) in named {
            if !names.contains(&name.as_str()) {
                names.push(name);
            }
        }
        let effects = effects.join(", ");
        Self(match names.as_slice() {
            [] => format!("the extensions this project uses are loading ({effects})"),
            [one] => format!("{one} is loading ({effects})"),
            [a, b] => format!("{a} and {b} are loading ({effects})"),
            [a, b, rest @ ..] => {
                format!("{a}, {b} and {} more are loading ({effects})", rest.len())
            }
        })
    }
}
impl std::fmt::Display for DefinitionsPending {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for DefinitionsPending {}
/// A playing frame is on disk and was still being read when its turn came.
/// It gives way for a tick (the clock goes on and the reader catches up)
/// instead of being drawn again: it is on disk because drawing it takes
/// longer than its interval, and drawing it would leave the reader reading
/// frames the playhead has passed.
#[derive(Debug)]
pub(crate) struct DiskFramePending;
impl std::fmt::Display for DiskFramePending {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the rendered frame is still being read")
    }
}
impl std::error::Error for DiskFramePending {}
/// A settled picture was asked of the worker's own renderer: it is drawn
/// off the worker ([`Engine::settle`]) and shown once handed over. Nothing
/// was drawn; the viewer shows its preview and asks for it again.
#[derive(Debug)]
pub(crate) struct SettledPending;
impl std::fmt::Display for SettledPending {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the settled picture is not drawn yet")
    }
}
impl std::error::Error for SettledPending {}
pub(crate) fn transient(error: &anyhow::Error) -> bool {
    error.is::<FontsPending>()
        || error.is::<DefinitionsPending>()
        || error.is::<DiskFramePending>()
        || error.is::<SettledPending>()
        || matches!(
            error.downcast_ref::<RenderError>(),
            Some(
                RenderError::WatchdogPending
                    | RenderError::CompatPending(_)
                    | RenderError::ShaderFallbackPending(_)
                    | RenderError::MediaPending
            )
        )
}
/// A rendered frame uploaded ahead of its turn: the pixels of one frame key
/// under one cache generation ([`crate::render_cache::Held`]).
struct DiskUpload {
    held: crate::render_cache::Held,
    time: Ticks,
    size: Size,
    surface: Arc<ExportedSurface>,
}
impl DiskUpload {
    /// Whether it is still `scene`'s rendered frame at `time`: the cache
    /// has that frame under the key and generation it was read under. A
    /// document, media, font, tone or override change, a storage change or
    /// a deletion since the upload each fail this.
    fn is(&self, disk: &crate::render_cache::DiskFrames, scene: &Scene, time: Ticks) -> bool {
        self.time == time && disk.held(scene, time) == Some(self.held)
    }
}
/// A set of media files as the engine last looked at them.
struct MediaSeen {
    media: Arc<pm_export::render::MediaPaths>,
    /// Their versions as keys take them ([`crate::render_cache::Stamp`]):
    /// a frame is kept under them only when it read these very versions.
    stamps: Vec<crate::render_cache::Stamp>,
    looked: Instant,
    /// The sequence watch's version when they were looked at.
    sequences: u64,
}
impl MediaSeen {
    fn identity(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hash = std::collections::hash_map::DefaultHasher::new();
        self.stamps.hash(&mut hash);
        hash.finish()
    }
}
/// What became of asking for a settled picture ([`Engine::settle`]).
pub(crate) enum Asked {
    /// Its picture is kept already: the frame presents it.
    Ready,
    Started,
    /// Another settled picture is being drawn.
    Busy,
}
/// How a settled picture ended ([`Engine::take_settled`]).
pub(crate) enum Settled {
    /// Kept for the frame of its key.
    Kept,
    /// Its viewer asked for something newer first.
    GaveWay,
    /// Drawn with a stand-in, or from files that changed meanwhile.
    Unkept,
    Pending(Vec<CompatNeed>),
    Failed(anyhow::Error),
}
#[derive(Clone, Copy, Eq, PartialEq)]
enum Presenter {
    Layer(usize),
    // Unlayered viewers have no Metal pointer to distinguish their pictures.
    Headless(u64),
}

/// How one viewer looks at its scene: what of a picture, beside its frame,
/// is its viewer's. The viewers share one engine, so every picture it is
/// asked for comes with its own viewer's, the settled ones too.
#[derive(Clone)]
pub(crate) struct Look {
    pub doc_id: u64,
    pub studio_preview: crate::studio::Preview,
    /// Whether 3D is drawn at the composition's own quality rather than its
    /// fast preview. Resting pictures of the two differ in `studio_preview`
    /// too, which is how the frame cache tells them apart.
    pub studio_full_quality: bool,
    pub studio_view: crate::studio::ViewCamera,
    pub camera_motion: bool,
    pub focus_group: Option<String>,
    pub point_edit_layer: Option<String>,
    pub mastering: crate::color::Mastering,
    pub resources: Arc<crate::resources::ResourceSnapshot>,
}

struct CachedFrame {
    key: crate::policy::CacheKey,
    composition: String,
    surface: Arc<ExportedSurface>,
    failures: Arc<[LayerFailure]>,
    /// True when `surface` holds the entire uncropped composition, so any
    /// zoomed/panned viewer `Output` can sample its crop directly in the
    /// display pass (`params.whole = 1`) without re-rendering.
    whole: bool,
    /// Drawn ahead of its turn and not shown yet ([`Readback::Ahead`]).
    ahead: bool,
    /// Its count in `Engine::draws`, when this engine drew it.
    drawn: Option<u64>,
}
/// What a settled picture's renderer may keep of the cache remainder of the
/// engine's grant (`cache`): an eighth, the worker's caches the rest.
/// (Its working set while it draws one picture is that picture's: the
/// originals and targets of one final frame, let go when it ends.)
fn split_for_settling(cache: u64) -> (u64, u64) {
    let settling = cache / 8;
    (cache - settling, settling)
}
/// The grant assumed until the arbiter's first answer.
const DEFAULT_GRANT: u64 = 512 << 20;
/// A frame key's digest of an output tone ([`crate::policy::CacheKey::tone`]).
fn tone_id(tone: Option<pm_render::OutputTone>) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    format!("{tone:?}").hash(&mut hash);
    hash.finish()
}
/// Calls `note` once the GPU is done with everything before `marker` on its
/// queue, with when it was done with what came before that and when it was
/// done with this (host seconds).
fn on_gpu_done(
    marker: &metal::CommandBufferRef,
    gpu_free: Arc<std::sync::atomic::AtomicU64>,
    note: impl Fn(f64, f64) + 'static,
) {
    marker.add_completed_handler(
        &block::ConcreteBlock::new(move |_: &metal::CommandBufferRef| {
            let done = now();
            let free = gpu_free.swap(done.to_bits(), std::sync::atomic::Ordering::AcqRel);
            note(f64::from_bits(free), done);
        })
        .copy(),
    );
}
pub fn metal_device(gpu: &Gpu) -> metal::Device {
    // HAL owns +1; to_owned retains a separate +1 for metal 0.33 and GPUI.
    unsafe {
        let hal = gpu.device.as_hal::<wgpu_hal::api::Metal>().unwrap();
        metal::DeviceRef::from_ptr(
            (&**hal.raw_device() as *const _ as *mut metal::MTLDevice).cast(),
        )
        .to_owned()
    }
}
pub struct Engine {
    pub mastering: crate::color::Mastering,
    gpu: Gpu,
    renderer: Renderer,
    metal: metal::Device,
    queue: metal::CommandQueue,
    /// Presents run on a queue of their own, in order, each once its picture
    /// is drawn (`drawn`): a frame drawn ahead of its turn never waits for
    /// the heavier ones queued after it.
    present_queue: metal::CommandQueue,
    /// Signalled with each count of `draws` when the GPU has drawn it.
    drawn: metal::Event,
    draws: u64,
    /// When the queue's last drawn frame left the GPU (seconds, bits).
    gpu_free: Arc<std::sync::atomic::AtomicU64>,
    /// How long a playing frame shows (seconds), while frames are drawn ahead
    /// of their turn.
    pub(crate) playing_frame: Option<f64>,
    pipeline: metal::RenderPipelineState,
    pool: Vec<Arc<ExportedSurface>>,
    pub(crate) fonts: Option<pm_render::text::host::RenderFonts>,
    font_generation: Option<u64>,
    cache: VecDeque<CachedFrame>,
    /// Draws paused viewers' settled pictures off this thread
    /// ([`Engine::settle`]); made with the first one.
    settler: Option<crate::settle::Settler>,
    settle_fonts: Option<pm_render::text::host::RenderFonts>,
    /// A settled picture handed over and not shown yet: the frame of its
    /// key presents it.
    settled: Option<CachedFrame>,
    /// The settled picture each viewer shows, by its layer: kept whatever
    /// other viewers' frames take the cache's room, so a paused viewer
    /// asked to draw again presents it again instead of being drawn and
    /// settled a second time. Let go with the kept frames (a font or tone
    /// change, the idle release).
    showing: Vec<(Presenter, CachedFrame)>,
    /// The media of the scenes drawn lately ([`Engine::observed_inputs`]).
    media_seen: Vec<MediaSeen>,
    /// How long a look at the media stands (a test holds it open).
    #[cfg(test)]
    pub(crate) media_look: Duration,
    offscreen: Option<metal::Texture>,
    /// A capture of an SDR view: the frame presented without the delivery clip.
    capture_target: Option<metal::Texture>,
    pub cache_enabled: bool,
    /// Document edition and the equivalent edition for setup-only reads.
    setup_edition: Option<(u64, u64)>,
    camera_motion: bool,
    #[cfg(feature = "kernel")]
    studio_source: Option<Arc<crate::studio::ViewerSource>>,
    /// The frames now have no 3D, but some do nearby: its models, structures
    /// and pipelines stay on the GPU.
    #[cfg(feature = "kernel")]
    studio_parked: bool,
    #[cfg(feature = "kernel")]
    studio_source_view: crate::studio::ViewCamera,
    #[cfg(feature = "kernel")]
    studio_source_preview: Option<crate::studio::Preview>,
    studio_presence: Option<((u64, u64, String), crate::frame_inputs::StudioActivity)>,
    frame_interrupt: Option<pm_render::media::Interrupt>,
    studio_content: Option<(
        bool,
        u64,
        u64,
        String,
        u64,
        Option<u64>,
        u64,
    )>,
    /// Whether the scene last looked ahead in draws stills or videos
    /// ([`Self::has_visual_media`]).
    visual_media: crate::frame_inputs::VisualMediaCache,
    /// Asks the font registry ahead, off this thread, for the faces of every
    /// text layer of the scene's composition tree ([`crate::font_warm`]).
    font_warm: crate::font_warm::FontWarmer,
    /// The document, composition and contributed definitions the effects
    /// were last registered for (`set_document_effects`): a drag frame of
    /// the same keeps them (`drag_frame`).
    effects_for: Option<(String, String, u64)>,
    effects_edition: Option<u64>,
    prewarm_key: Option<(u64, u64, String, u64)>,
    /// The frame being encoded is a drag's (scrubbed, not exact): a step of
    /// an edit changes values, not which effects exist, so it does not
    /// register the document's effects again (100 ms a step on a project
    /// with many contributed effects); the exact frame after release does.
    drag_frame: bool,
    #[cfg(test)]
    effects_registered: u64,
    pub(crate) studio_progress: Option<crate::studio::RefineObserver>,
    pub(crate) studio_viewer_frame: Option<crate::studio::ViewerFrameProbe>,
    studio_preview: crate::studio::Preview,
    studio_view: crate::studio::ViewCamera,
    focus_group: Option<String>,
    point_edit_layer: Option<String>,
    #[cfg(feature = "kernel")]
    studio_resources: crate::studio::StudioResourceCache,
    #[cfg(feature = "kernel")]
    studio_lookahead: Option<std::thread::JoinHandle<()>>,
    /// Set by the device's lost callback or an internal GPU error: the
    /// worker rebuilds the engine on a new device.
    lost: Arc<AtomicBool>,
    /// A validation or out-of-memory error raised since the last frame. The
    /// device is fine; the frame that raised it fails and is never shown.
    failed: Arc<std::sync::Mutex<Option<String>>>,
    /// Wakes an idle worker when the device is lost ([`Engine::set_waker`]).
    waker: Waker,
    resources: Arc<crate::resources::ResourceSnapshot>,
    /// Why a contributed definition cannot draw, for the viewer's status.
    pub definition_failure: Option<String>,
    /// The translated-shader folder, kept for a rebuilt engine.
    pub(crate) shader_cache: Option<std::path::PathBuf>,
    /// Effects the document uses that no installed provider defines; the
    /// viewer draws their layers without them.
    pub missing_effects: Vec<pm_render::effects::versions::MissingEffect>,
    pub(crate) compat: Option<Arc<crate::compat::CompatStores>>,
    /// The store of the document whose frame is rendering.
    compat_document: Option<Arc<crate::compat::CompatStore>>,
    /// The peaks of the content on screen as its media were observed, and
    /// the output tone of its frames.
    hdr: Option<(HdrOf, Option<crate::color::HdrView>)>,
    output_tone: Option<pm_render::OutputTone>,
    /// Where the viewer's analysis goes, while a Scopes panel is showing.
    pub scope_frames: Option<std::sync::Weak<crate::ScopeTap>>,
    scopes: Option<crate::scopes::Tap>,
    /// The disk render cache playback reads (`crate::render_cache`).
    pub(crate) disk: Option<crate::render_cache::DiskFrames>,
    last_frame: Instant,
    idle_released: bool,
    /// Playing frames in a row that gave way to the disk reader.
    disk_late: u32,
    /// The next playing frame's rendered frame, uploaded already
    /// ([`Engine::upload_ahead`]).
    disk_next: Option<DiskUpload>,
    memory_client: crate::memory::Registration,
    memory_request: Arc<std::sync::atomic::AtomicU64>,
    budgeted_surfaces: u64,
    surface_budget_peak_at: Instant,
    budgeted_grant: u64,
    budgeted_pressure: crate::memory::Pressure,
    visible_playback: bool,
    pub(crate) keep_playback_loop: bool,
    budgeted_playback: bool,
    budgeted_video: bool,
    /// The memory past the grant playback may keep ([`playback_target_budget`]).
    budgeted_spare: u64,
    /// The settling renderer's part of the grant ([`split_for_settling`]).
    settle_budget: u64,
    /// PM_SCRUB_EXTRA_MIB: the borrowed scrub allowance in force (bytes).
    budgeted_extra: u64,
}
/// What an HDR view is of: content, revision, composition, and the observed
/// inputs its media were looked at under.
type HdrOf = (u64, u64, String, u64);
type Waker = Arc<std::sync::Mutex<Option<std::sync::mpsc::SyncSender<()>>>>;
fn lose(lost: &AtomicBool, waker: &Waker) {
    lost.store(true, std::sync::atomic::Ordering::Release);
    if let Some(wake) = &*waker.lock().unwrap() {
        wake.try_send(()).ok();
    }
}
/// What a frame reads back besides presenting it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Readback {
    None,
    /// The engine's frame (`capture_next`): in an SDR view, drawn again
    /// without the presentation's SDR clip.
    Capture,
    /// The picture presented, as presented (the trace's picture hash).
    Presented,
    /// Nothing is presented: a playing frame drawn ahead of its turn, kept in
    /// the output cache for it ([`Engine::frames_ahead`]).
    Ahead,
}
impl From<bool> for Readback {
    fn from(capture: bool) -> Self {
        if capture { Self::Capture } else { Self::None }
    }
}

/// The idle upkeep deadlines that used to be found by polling every 250 ms:
/// - the idle release, two seconds after the last frame;
/// - a borrowed scrub allowance, returned by governing two seconds after the
///   drag (polled at the old 250 ms while one is borrowed: its expiry is the
///   media service's, and a drag is short);
/// - kept paused decoders, which go when the app is no longer frontmost
///   (checked each second while any are kept; pressure wakes at once).
pub(crate) fn next_maintenance(
    idle_released: bool,
    since_last_frame: Duration,
    budgeted_extra: u64,
    kept_decoders: usize,
) -> Option<Duration> {
    const IDLE_RELEASE: Duration = Duration::from_secs(2);
    let release = (!idle_released).then(|| {
        IDLE_RELEASE
            .saturating_sub(since_last_frame)
            .max(Duration::from_millis(1))
    });
    let extra = (budgeted_extra > 0).then_some(Duration::from_millis(250));
    let kept = (idle_released && kept_decoders > 0).then_some(Duration::from_secs(1));
    [release, extra, kept].into_iter().flatten().min()
}

/// What [`Engine::maintain_memory`] let go.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Maintained {
    /// Something was released: the usage last sampled is out of date.
    pub released: bool,
    /// The idle release ran (two seconds after the last frame).
    pub idle: bool,
}

/// A drawn picture, as it is presented.
struct Drawn {
    surface: Arc<ExportedSurface>,
    failures: Arc<[LayerFailure]>,
    size: Size,
    /// The whole composition, presented as the output's window of it.
    whole: bool,
    /// Its count in `Engine::draws`, when that engine drew it.
    at: Option<u64>,
    stand_ins: bool,
    compat_late: Vec<CompatNeed>,
}
/// All it takes to put a drawn picture on a layer, on any thread.
pub(crate) struct Present {
    picture: Drawn,
    drawn: metal::Event,
    drawn_at: u64,
    metal: metal::Device,
    queue: metal::CommandQueue,
    pipeline: metal::RenderPipelineState,
    layer: Option<metal::MetalLayer>,
    offscreen: Option<metal::Texture>,
    params: crate::OverlayParams,
    output: Output,
    read: Readback,
    pub(crate) trace: Arc<std::sync::Mutex<Trace>>,
}
/// A private texture an output's picture is presented in.
fn picture_texture(device: &metal::Device, output: Output) -> metal::Texture {
    let desc = metal::TextureDescriptor::new();
    desc.set_texture_type(metal::MTLTextureType::D2);
    desc.set_pixel_format(metal::MTLPixelFormat::RGBA16Float);
    desc.set_width(output.width as u64);
    desc.set_height(output.height as u64);
    desc.set_storage_mode(metal::MTLStorageMode::Private);
    desc.set_usage(metal::MTLTextureUsage::RenderTarget | metal::MTLTextureUsage::ShaderRead);
    device.new_texture(&desc)
}
impl Present {
    /// Takes a drawable and encodes the present pass. `None`: no drawable.
    pub(crate) fn encode(self, capture_target: &mut Option<metal::Texture>) -> Option<Submission> {
        let Self {
            picture,
            mut params,
            output,
            read,
            trace,
            ..
        } = self;
        let source = unsafe {
            let hal = picture
                .surface
                .texture
                .as_hal::<wgpu_hal::api::Metal>()
                .unwrap();
            metal::TextureRef::from_ptr(
                (hal.raw_handle() as *const _ as *mut metal::MTLTexture).cast(),
            )
            .to_owned()
        };
        trace.lock().unwrap().drawable_asked = now();
        let drawable = if let Some(layer) = &self.layer {
            // A rebuilt engine has a new device; the layer follows it.
            if layer.device().as_ptr() != self.metal.as_ptr() {
                layer.set_device(&self.metal);
            }
            Some(layer.next_drawable()?.to_owned())
        } else {
            None
        };
        trace.lock().unwrap().drawable_acquired = now();
        // The drawable is what is shown. A layer resized after the last
        // configure (its size publication can lag or be refused) is drawn at
        // its real size: dropping the drawable would retry this frame forever
        // and never show another.
        let output = match &drawable {
            Some(d) => output.resized(d.texture().width() as u32, d.texture().height() as u32),
            None => output,
        };
        let destination = drawable.as_ref().map_or_else(
            || self.offscreen.as_ref().unwrap().as_ref(),
            |d| d.texture(),
        );
        let command = self.queue.new_command_buffer().to_owned();
        command.encode_wait_for_event(&self.drawn, self.drawn_at);
        params.reduced = u32::from(picture.size != Size::new(output.width, output.height));
        params.drawable = [output.width as f32, output.height as f32];
        params.canvas = match output.crop {
            Some(c) => [
                c.x as f32,
                c.y as f32,
                c.canvas_width as f32,
                c.canvas_height as f32,
            ],
            None => [0., 0., output.width as f32, output.height as f32],
        };
        // A capture reads the engine's frame, not the display's picture: the
        // SDR delivery clip (mode 3) and the channel view are presentation
        // only, so a capture of such a view is drawn again without them.
        let unclipped_capture =
            read == Readback::Capture && (params.output[0] == 3. || params.channels != 0);
        if unclipped_capture
            && capture_target.as_ref().is_none_or(|t| {
                t.width() != output.width as u64 || t.height() != output.height as u64
            })
        {
            *capture_target = Some(picture_texture(&self.metal, output));
        }
        let present = |target: &metal::TextureRef, params: &crate::OverlayParams| {
            let desc = metal::RenderPassDescriptor::new();
            let color = desc.color_attachments().object_at(0).unwrap();
            color.set_texture(Some(target));
            color.set_load_action(metal::MTLLoadAction::Clear);
            color.set_store_action(metal::MTLStoreAction::Store);
            let pass = command.new_render_command_encoder(desc);
            pass.set_render_pipeline_state(&self.pipeline);
            pass.set_fragment_texture(0, Some(&source));
            pass.set_fragment_bytes(
                0,
                size_of_val(params) as u64,
                (params as *const crate::OverlayParams).cast(),
            );
            pass.draw_primitives(metal::MTLPrimitiveType::Triangle, 0, 3);
            pass.end_encoding();
        };
        present(destination, &params);
        let read_texture = |texture: &metal::TextureRef| {
            let b = self.metal.new_buffer(
                output.width as u64 * output.height as u64 * 8,
                metal::MTLResourceOptions::StorageModeShared,
            );
            let blit = command.new_blit_command_encoder();
            blit.copy_from_texture_to_buffer(
                texture,
                0,
                0,
                metal::MTLOrigin { x: 0, y: 0, z: 0 },
                metal::MTLSize {
                    width: output.width as u64,
                    height: output.height as u64,
                    depth: 1,
                },
                &b,
                0,
                output.width as u64 * 8,
                output.width as u64 * output.height as u64 * 8,
                metal::MTLBlitOption::None,
            );
            blit.end_encoding();
            b
        };
        #[cfg(test)]
        let mut presented = None;
        let readback = if unclipped_capture {
            let target = capture_target.as_ref().unwrap();
            present(
                target,
                &crate::OverlayParams {
                    output: if params.output[0] == 3. {
                        [0.; 4]
                    } else {
                        params.output
                    },
                    channels: 0,
                    ..params
                },
            );
            #[cfg(test)]
            {
                presented = Some(read_texture(destination));
            }
            Some(read_texture(target))
        } else if read != Readback::None {
            // What was presented, exactly: the drawable itself.
            Some(read_texture(destination))
        } else {
            None
        };
        trace.lock().unwrap().encode_end = now();
        Some(Submission {
            drawable,
            trace,
            command,
            surface: picture.surface,
            readback,
            #[cfg(test)]
            presented,
            #[cfg(test)]
            before_completed: None,
            width: output.width,
            height: output.height,
            failures: picture.failures,
            stand_ins: picture.stand_ins,
            compat_late: picture.compat_late,
        })
    }
}
pub struct Submission {
    pub drawable: Option<metal::MetalDrawable>,
    pub trace: Arc<std::sync::Mutex<Trace>>,
    pub command: metal::CommandBuffer,
    pub surface: Arc<ExportedSurface>,
    pub readback: Option<metal::Buffer>,
    /// Tests: the presented picture of a capture whose readback skipped the
    /// presentation's SDR clip.
    #[cfg(test)]
    pub presented: Option<metal::Buffer>,
    #[cfg(test)]
    pub before_completed: Option<crate::CompletionHook>,
    pub width: u32,
    pub height: u32,
    /// Layers left out of this frame, with why.
    pub failures: Arc<[LayerFailure]>,
    /// Video drew a nearest decoded frame, or a raster override layer its
    /// nearest answer; the exact one is on its way.
    pub stand_ins: bool,
    /// The override layers drawn from a nearest answer (or not at all).
    pub compat_late: Vec<CompatNeed>,
}
impl Engine {
    pub fn memory_usage(&self) -> crate::memory::CacheUsage {
        let media = self.renderer.media_usage();
        // With what the settling renderer holds between its pictures.
        let settling = self
            .settler
            .as_ref()
            .map(|settler| settler.held())
            .unwrap_or_default();
        crate::memory::CacheUsage {
            // Report both reusable GPU target stores through the existing
            // cache-usage ABI, including storage awaiting GPU completion.
            target_pool_bytes: self.renderer.target_pool_bytes()
                + self.renderer.shader_output_cache_bytes()
                + self.renderer.retired_playback_target_bytes()
                + settling.target_pool,
            target_pool_idle: self.renderer.target_pool_idle(),
            targets_created: self.renderer.target_pool_created(),
            image_bytes: self.renderer.image_cache_bytes() + settling.images,
            converted_frame_bytes: self.renderer.converted_frame_bytes() + settling.converted,
            decoded_frame_bytes: media.frame_cache as u64 + settling.frames,
            decoder_bytes: media.decoders as u64 + settling.decoders,
            decoder_sessions: media.sessions,
            decoder_pool_free_bytes: media.pool.free_bytes as u64,
            disk_read_ahead_bytes: self.disk.as_ref().map_or(0, |disk| disk.ready_bytes()),
            surface_bytes: self.surface_bytes(),
            text_bytes: self.renderer.text_cache_bytes() + settling.text,
            // (The settler's decode service and 3D residency are counted
            // with the engine's below.)
            vector_bytes: self.renderer.vector_cache_bytes() + settling.vector,
            pyramid_bytes: self.renderer.pyramid_bytes() + settling.pyramids,
            geometry_bytes: self.renderer.scene3d_resident().mesh_bytes
                + self.renderer.scene3d_resident().map_bytes
                + settling.geometry,
            binding_bytes: self.renderer.binding_cache_bytes(),
            gpu_allocated_bytes: self.metal.current_allocated_size(),
            scrub_extra_bytes: self.budgeted_extra,
            // Counted by the service across engine rebuilds.
            project_releases: 0,
        }
    }

    /// Bytes of the presentation surfaces held ([`Self::memory_usage`]'s
    /// `surface_bytes`), without sampling every other cache.
    fn surface_bytes(&self) -> u64 {
        self.pool
            .iter()
            .map(|s| u64::from(s.size.width) * u64::from(s.size.height) * 8)
            .sum()
    }

    /// What the settling renderer holds, and its peak and budget.
    pub(crate) fn settler_held(&self) -> Option<crate::settle::Held> {
        self.settler.as_ref().map(|settler| settler.held())
    }

    pub fn release_idle_memory(&mut self) {
        objc2::rc::autoreleasepool(|_| self.release_idle_memory_inner());
        crate::memory::pressure_relief();
    }

    fn release_idle_memory_inner(&mut self) {
        self.renderer.clear_draw_reuse();
        self.renderer.release_idle_targets();
        // Paused in the frontmost app: the decoders of the clips under the
        // playhead stay open (references only, no decoded frames), so Play
        // continues their run. On a clip with one sync sample, Play after a
        // closed decoder decoded the clip from its first frame again
        // (~150 ms, wrong frames at Play; Fable 5.5 at 46 s). Approved
        // exception to idle release (2026-11-14); see `maintain_memory`.
        if keep_paused_decoders() {
            self.renderer.release_idle_media_keeping_decoders();
        } else {
            self.renderer.release_idle_media();
        }
        self.renderer.trim(0);
        if let Some(settler) = &self.settler
            && !settler.busy()
        {
            settler.release();
        }
        self.budgeted_playback = false;
        // The displayed surfaces are presentation state, not an idle cache.
        // Keep their pixels pinned until a replacement (or project close).
        self.invalidate_cache();
        self.cache.shrink_to_fit();
        self.disk_next = None;
        self.pool.retain(|surface| Arc::strong_count(surface) > 1);
        self.pool.shrink_to_fit();
        self.offscreen = None;
        if let Some(compat) = &self.compat_document {
            compat.release_idle();
        }
        self.idle_released = true;
        // Flush deferred wgpu/Metal command-buffer and resource destruction
        // once the viewer is idle instead of holding them until the next frame.
        self.gpu.queue.submit([]);
        self.gpu.wait_idle();
    }

    /// Idle upkeep. The worker governed memory at the top of this loop pass
    /// ([`Self::govern_memory`]) and drew nothing since, so this does not
    /// govern again; a lease request that lands later wakes the next pass.
    pub fn maintain_memory(&mut self) -> Maintained {
        let mut maintained = Maintained::default();
        // Kept paused decoders go when the app is hidden or in the
        // background, under memory pressure, or after 5 s of total idle
        // (keeping immediate Play-after-Pause instant while stopping the 1 Hz
        // wake timer and freeing VideoToolbox pixel-buffer pools once truly idle).
        if self.idle_released
            && self.renderer.kept_decoders() > 0
            && (!keep_paused_decoders() || self.last_frame.elapsed() >= Duration::from_secs(5))
        {
            self.renderer.release_kept_decoders();
            crate::memory::pressure_relief();
            maintained.released = true;
        }
        #[cfg(feature = "kernel")]
        if self.renderer.holds_studio_shots() && !self.keeps_studio_shots() {
            self.renderer.release_studio_shots();
            maintained.released = true;
        }
        #[cfg(feature = "kernel")]
        if self.studio_parked && !self.keeps_studio_shots() {
            self.drop_studio_source();
            maintained.released = true;
        }
        if !self.idle_released && self.last_frame.elapsed() >= Duration::from_secs(2) {
            self.release_idle_memory();
            maintained.released = true;
            maintained.idle = true;
        }
        maintained
    }

    /// How long an idle worker may sleep before [`Self::maintain_memory`]
    /// has something to do; `None` when nothing is due (every request,
    /// pressure change, edit and device loss wakes it).
    pub fn next_maintenance(&self) -> Option<Duration> {
        next_maintenance(
            self.idle_released,
            self.last_frame.elapsed(),
            self.budgeted_extra,
            self.renderer.kept_decoders(),
        )
    }

    #[cfg(test)]
    pub(crate) fn holds_studio_shots(&self) -> bool {
        self.renderer.holds_studio_shots()
    }

    #[cfg(test)]
    pub(crate) fn is_idle_released(&self) -> bool {
        self.idle_released
    }

    pub fn release_project_memory(&mut self) {
        self.renderer.release_kept_decoders();
        objc2::rc::autoreleasepool(|_| self.release_project_memory_inner());
        crate::memory::pressure_relief();
    }

    fn release_project_memory_inner(&mut self) {
        // Closing a document ends its presentation lifetime as well.
        self.showing.clear();
        self.release_idle_memory_inner();
        self.renderer.release_project_memory();
        if let Some(settler) = &self.settler {
            settler.forget();
        }
        self.media_seen.clear();
        self.compat_document = None;
        self.resources = Arc::default();
        // The renderer gave up the effects and programs made for the document:
        // the same one opened again needs them again.
        self.effects_for = None;
        self.effects_edition = None;
        self.prewarm_key = None;
        self.studio_content = None;
        #[cfg(feature = "kernel")]
        {
            self.studio_source = None;
            self.studio_parked = false;
            self.studio_source_preview = None;
            // A previous project's worker may still finish an import. Its
            // results must never repopulate the next project's cache.
            self.studio_resources = Default::default();
            self.studio_presence = None;
        }
        self.font_generation = None;
        self.hdr = None;
        self.missing_effects.clear();
        self.definition_failure = None;
        self.scopes = None;
        self.scope_frames = None;
        self.memory_request.store(
            self.memory_client.grant(),
            std::sync::atomic::Ordering::Release,
        );
        self.govern_memory();
        // Process deferred wgpu/Metal destruction after the last cache
        // handles go, rather than waiting for the next project's submission.
        self.gpu.queue.submit([]);
        self.gpu.wait_idle();
    }

    /// PM_SCRUB_EXTRA_MIB: bytes borrowed while a drag or skim asked for
    /// video in the last two seconds, scaled with installed memory as the
    /// base budget is (×1 at 16 GB), none under memory pressure. Only decoded
    /// (60 %) and converted (40 %) frames receive it; it is returned at once
    /// on playback or export and two seconds after the drag otherwise.
    fn scrub_extra(&self) -> u64 {
        // Default to 64 MiB of temporary decoded/decoder/converted headroom
        // while actively scrubbing (returned automatically 2 s after the drag
        // stops and immediately under memory pressure) so 4K video scrubs hit
        // cached GOP frames instead of re-seeking cold every tick.
        let mib = pm_media::decode::diag::knob("PM_SCRUB_EXTRA_MIB").unwrap_or(64);
        if mib == 0
            || self.visible_playback
            || crate::memory::pressure() != crate::memory::Pressure::Normal
            || !self.renderer.scrubbed_within(Duration::from_secs(2))
        {
            return 0;
        }
        (mib << 20) * crate::memory::budget() / (224 << 20)
    }

    /// Called after transport updates, including turns with no new frame.
    pub fn set_visible_playback(&mut self, active: bool) {
        if std::mem::replace(&mut self.visible_playback, active) != active {
            self.govern_memory();
        }
    }

    /// Applies the grant (and any lease request or pressure) to every
    /// cache, reports the usage to the broker, and returns that usage: the
    /// one sample of [`Self::memory_usage`] a loop pass takes.
    pub fn govern_memory(&mut self) -> crate::memory::CacheUsage {
        objc2::rc::autoreleasepool(|_| self.govern_memory_inner())
    }

    fn govern_memory_inner(&mut self) -> crate::memory::CacheUsage {
        use std::sync::atomic::Ordering;
        let pressure = crate::memory::pressure();
        if let Some(disk) = &self.disk {
            disk.memory_pressure(pressure);
        }
        self.renderer
            .set_memory_pressure(pressure == crate::memory::Pressure::Critical);
        #[cfg(feature = "kernel")]
        if pressure == crate::memory::Pressure::Critical {
            self.renderer.release_studio_shots();
        }
        let request = self.memory_request.swap(u64::MAX, Ordering::AcqRel);
        let mut surfaces = self.surface_bytes();
        let share = self.memory_client.grant();
        let extra = self.scrub_extra();
        let playback = self.visible_playback
            && pressure != crate::memory::Pressure::Critical
            && extra == 0
            && std::env::var_os("PM_PLAYBACK_RETENTION").is_none_or(|v| v != "0");
        let reads_video = playback && self.renderer.reads_video();
        // An export draws in a process of its own and needs the memory more.
        let spare = if playback && !crate::jobs::exports_running() {
            crate::memory::playback_allowance()
        } else {
            0
        };
        let frame = self
            .pool
            .iter()
            .map(|s| u64::from(s.size.width) * u64::from(s.size.height) * 8)
            .max()
            .unwrap_or(0);
        // A completed submission can return a surface for a turn before the
        // next needs it. Give that capacity back to the caches only after
        // playback has lived without it for two seconds so surface counts
        // oscillating 3<->4 never thrash cache trims mid-playback. Reserve
        // one surface of headroom after a burst or a render-grid change.
        if ((playback && self.budgeted_playback) || (extra > 0 && self.budgeted_extra > 0))
            && share == self.budgeted_grant
            && request == u64::MAX
        {
            if surfaces >= self.budgeted_surfaces {
                self.surface_budget_peak_at = Instant::now();
            } else if self.surface_budget_peak_at.elapsed() < Duration::from_millis(2000) {
                surfaces = self.budgeted_surfaces.min(surfaces.saturating_add(frame));
            }
        } else {
            self.surface_budget_peak_at = Instant::now();
        }
        if request != u64::MAX
            || surfaces != self.budgeted_surfaces
            || extra != self.budgeted_extra
            || share != self.budgeted_grant
            || pressure != self.budgeted_pressure
            || playback != self.budgeted_playback
            || reads_video != self.budgeted_video
            || spare != self.budgeted_spare
        {
            self.budgeted_extra = extra;
            self.budgeted_grant = share;
            self.budgeted_pressure = pressure;
            self.budgeted_playback = playback;
            self.budgeted_video = reads_video;
            self.budgeted_spare = spare;
            // A traced viewer logs why its caches are trimmed (diagnostics).
            if crate::trace::enabled() {
                eprintln!(
                    "PM_MEMORY_TRIM at={:.6} request={} surfaces={} previous_surfaces={} share={} pool_bytes={} vector_bytes={}",
                    crate::trace::now(),
                    request != u64::MAX,
                    surfaces,
                    self.budgeted_surfaces,
                    share,
                    self.renderer.target_pool_bytes(),
                    self.renderer.vector_cache_bytes(),
                );
            }
            if surfaces != self.budgeted_surfaces {
                self.surface_budget_peak_at = Instant::now();
                self.budgeted_surfaces = surfaces;
            }
            // In-flight surfaces are pinned. Divide only the remainder,
            // so every independently reusable cache shares the same allowance.
            let knob = pm_media::decode::diag::knob;
            let waiting = waiting_bytes(surfaces, frame, spare);
            let cache = if knob("PM_ABL_SURFACES") == Some(0) {
                share
            } else {
                share.saturating_sub(surfaces - waiting)
            };
            // The settling renderer's kept caches have their part of the
            // same grant ([`crate::settle`]); while playing, the live worker
            // needs the full cache allowance and settling is paused.
            let (cache, settling) = if playback {
                (cache, 0)
            } else {
                split_for_settling(cache)
            };
            self.settle_budget = settling;
            if let Some(settler) = &self.settler {
                settler.budget(settling);
            }
            // Favour decoded frames (35 %) over stills (10 %) while paused or
            // scrubbing so 4K/HD video clips stay cached instead of re-seeking
            // cold on every scrub move. Set `PM_FIX_SHARES=0` to revert.
            let shares = knob("PM_FIX_SHARES") != Some(0);
            let (frame_part, image_part, decoder_part, vector_part, pool_part, text_part) =
                if playback {
                    playback_cache_parts(reads_video)
                } else if shares {
                    (30, 8, 22, 8, 22, 10)
                } else {
                    (15, 20, 25, 5, 10, 10)
                };
            let images = cache * image_part / 100;
            let frames =
                knob("PM_ABL_FRAME_CACHE_MIB").map_or(cache * frame_part / 100, |m| m << 20);
            let shader_limit = if playback {
                (cache * 3 / 100).min(32 << 20)
            } else {
                0
            };
            let targets = {
                let raw = cache * pool_part / 100;
                if share > 0 && request != 0 && pressure != crate::memory::Pressure::Critical {
                    raw.max(16 << 20)
                } else {
                    raw
                }
            };
            self.renderer.set_image_cache_budget(images);
            // The stills of the next cut are decoded before it, however large,
            // while memory allows.
            let ahead = playback && pressure == crate::memory::Pressure::Normal;
            self.renderer
                .set_still_room(if ahead { share / 2 } else { 0 });
            self.renderer
                .apply_media_lease(pm_media::decode::service::MediaLease {
                    frame_cache: (frames + extra * 55 / 100) as usize,
                    decoders: knob("PM_ABL_DECODERS_MIB").map_or(
                        (cache * decoder_part / 100 + extra * 25 / 100) as usize,
                        |m| (m << 20) as usize,
                    ),
                });
            self.renderer.set_converted_frame_budget(
                knob("PM_ABL_CONVERTED_MIB")
                    .map_or(cache * if playback { 2 } else { 10 } / 100, |m| m << 20)
                    + extra * 20 / 100,
            );
            if playback {
                let targets = playback_target_budget(targets, spare, waiting);
                self.renderer.set_playback_target_budget(
                    targets,
                    playback_pool_budget(targets, spare),
                    shader_limit,
                );
            } else {
                self.renderer.set_target_pool_budget(targets);
                self.renderer.set_playback_retention(0, 0);
            }
            let text_budget = if playback {
                (cache * text_part / 100).max(pm_render::text::gpu::CACHE_BYTES)
            } else {
                pm_render::text::gpu::CACHE_BYTES
            };
            self.renderer.set_text_cache_budget(text_budget);
            // Keep at least 16 MiB (playback) / 12 MiB (interactive scrub) for
            // vector rasters when not under critical pressure so 4K shapes
            // never thrash CPU re-rasterization on every frame.
            let vector_floor = if share == 0
                || request == 0
                || pressure == crate::memory::Pressure::Critical
            {
                0
            } else if playback {
                16 << 20
            } else {
                12 << 20
            };
            let vectors = (cache * vector_part / 100).max(vector_floor);
            self.renderer.set_vector_cache_budget(vectors, 512);
            if playback {
                self.renderer.trim_playback_aux(cache / 25);
            } else if request == u64::MAX && pressure != crate::memory::Pressure::Critical {
                self.renderer.trim_interactive(targets, vectors, cache / 25);
            } else {
                // Explicit rebalance / pressure trim: bound pool + vector to
                // `targets + vectors`.
                self.renderer.trim(targets + vectors);
            }
            if request != u64::MAX {
                if request == 0 || pressure == crate::memory::Pressure::Critical {
                    // Explicit zero-trim or critical pressure: release every
                    // kept output frame (visible `showing` surfaces stay pinned).
                    self.cache.clear();
                    self.pool.retain(|s| Arc::strong_count(s) > 1);
                } else {
                    // Routine lease rebalance: trim oldest cached frames only
                    // down to half the new grant so warm scrub frames survive.
                    let target_surfaces = request / 2;
                    while self.surface_bytes() > target_surfaces && self.cache.pop_front().is_some()
                    {
                        self.pool.retain(|s| Arc::strong_count(s) > 1);
                    }
                }
            }
            // Another engine that starts or ends only moves the grant, and the
            // settler's budget above follows it.
            let short = match pressure {
                crate::memory::Pressure::Normal => request == 0,
                crate::memory::Pressure::Warning => request != u64::MAX,
                crate::memory::Pressure::Critical => true,
            };
            if short {
                // Memory is short: the settled picture being drawn gives way
                // (it is asked again once its viewer rests), and the settler
                // lets go of what it keeps.
                if let Some(settler) = &self.settler {
                    settler.release();
                }
            }
            if crate::memory::pressure() == crate::memory::Pressure::Critical {
                self.release_idle_memory();
                self.renderer.trim(0);
                self.renderer.set_image_cache_budget(share / 5);
                crate::memory::pressure_relief();
            }
        }
        let u = self.memory_usage();
        self.memory_client
            .report(pm_protocol::lease::LeaseCategories {
                frame_cache: crate::memory::bytes(u.decoded_frame_bytes + u.disk_read_ahead_bytes),
                render_cache: crate::memory::bytes(
                    u.pyramid_bytes
                        + u.target_pool_bytes
                        + u.image_bytes
                        + u.converted_frame_bytes
                        + u.text_bytes
                        + u.vector_bytes,
                ),
                surface_pool: crate::memory::bytes(u.surface_bytes),
                decoders: crate::memory::bytes(u.decoder_bytes),
                geometry_3d: crate::memory::bytes(u.geometry_bytes),
                ..Default::default()
            });
        u
    }
    /// A fresh engine on a new device after `lost` reported a loss. Fonts
    /// carry over; every surface, cache and program is made again.
    pub fn rebuild(&self) -> Result<Self> {
        let gpu = Gpu::new("pm-engine-service").map_err(|e| anyhow!("{e}"))?;
        let mut next = Self::without_definitions(gpu, self.shader_cache.clone())?;
        next.set_waker(self.waker.lock().unwrap().clone());
        next.resources = self.resources.clone();
        next.mastering = self.mastering;
        next.cache_enabled = self.cache_enabled;
        next.studio_preview = self.studio_preview;
        next.studio_progress = self.studio_progress.clone();
        next.studio_viewer_frame = self.studio_viewer_frame.clone();
        next.studio_view = self.studio_view.clone();
        next.focus_group = self.focus_group.clone();
        next.point_edit_layer = self.point_edit_layer.clone();
        if let Some(fonts) = &self.fonts {
            next.set_fonts(fonts.clone());
        }
        next.set_compat(self.compat.clone());
        next.disk = self.disk.clone();
        Ok(next)
    }
    pub fn set_waker(&self, wake: Option<std::sync::mpsc::SyncSender<()>>) {
        *self.waker.lock().unwrap() = wake;
    }
    /// Non-blocking: runs wgpu's completed callbacks, a device loss among them.
    pub fn poll(&self) {
        objc2::rc::autoreleasepool(|_| {
            let _ = self.gpu.device.poll(wgpu::PollType::Poll);
        });
    }
    pub fn lost(&self) -> bool {
        self.lost.load(std::sync::atomic::Ordering::Acquire)
    }
    pub fn metal(&self) -> &metal::DeviceRef {
        &self.metal
    }
    /// Test hook: lose the device as a removed or reset GPU does.
    #[cfg(test)]
    pub fn destroy_device(&self) {
        self.gpu.device.destroy();
    }
    /// Test hook: a real validation error, as a bad pipeline or texture raises.
    #[cfg(test)]
    pub fn raise_validation_error(&self) {
        let _invalid = self.gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("invalid"),
            size: 4,
            usage: wgpu::BufferUsages::empty(),
            mapped_at_creation: false,
        });
    }
    pub fn new(gpu: Gpu) -> Result<Self> {
        Self::with_shader_cache(gpu, None)
    }
    /// `shader_cache` keeps translated shaders across launches, so a launch
    /// after the first doesn't translate every built-in effect again.
    pub fn with_shader_cache(gpu: Gpu, shader_cache: Option<std::path::PathBuf>) -> Result<Self> {
        let mut engine = Self::without_definitions(gpu, shader_cache)?;
        engine.load_builtin_definitions()?;
        Ok(engine)
    }
    /// Installs the full built-in catalog for eager engine construction.
    pub fn load_builtin_definitions(&mut self) -> Result<()> {
        self.renderer
            .set_definitions(&pm_render::all_builtin_definitions())?;
        Ok(())
    }
    /// An engine whose first scene supplies its pinned definitions.
    pub(crate) fn without_definitions(
        gpu: Gpu,
        shader_cache: Option<std::path::PathBuf>,
    ) -> Result<Self> {
        let lost = Arc::new(AtomicBool::new(false));
        let waker = Waker::default();
        let (flag, wake) = (lost.clone(), waker.clone());
        gpu.device.set_device_lost_callback(move |reason, message| {
            eprintln!("Viewer GPU device lost ({reason:?}): {message}");
            lose(&flag, &wake);
        });
        // wgpu's default handler panics, which would stop every viewer. A
        // validation or out-of-memory error fails the frame; an internal
        // error rebuilds.
        let failed = Arc::<std::sync::Mutex<Option<String>>>::default();
        let (flag, wake, frame) = (lost.clone(), waker.clone(), failed.clone());
        gpu.device
            .on_uncaptured_error(Arc::new(move |error: wgpu::Error| {
                eprintln!("Viewer GPU error: {error}");
                match error {
                    wgpu::Error::Validation { .. } | wgpu::Error::OutOfMemory { .. } => {
                        *frame.lock().unwrap() = Some(error.to_string());
                    }
                    wgpu::Error::Internal { .. } => lose(&flag, &wake),
                }
            }));
        let metal = metal_device(&gpu);
        let library = metal
            .new_library_with_source(
                &format!(
                    "#define SDR_MIN {:?}\n#define SDR_MAX {:?}\n{}",
                    pm_color::delivery::SDR_MIN,
                    pm_color::delivery::SDR_MAX,
                    include_str!("viewer.metal")
                ),
                &metal::CompileOptions::new(),
            )
            .map_err(|s| anyhow!(s))?;
        let desc = metal::RenderPipelineDescriptor::new();
        let vertex = library
            .get_function("vs", None)
            .map_err(anyhow::Error::msg)?;
        let fragment = library
            .get_function("fs", None)
            .map_err(anyhow::Error::msg)?;
        desc.set_vertex_function(Some(&vertex));
        desc.set_fragment_function(Some(&fragment));
        desc.color_attachments()
            .object_at(0)
            .unwrap()
            .set_pixel_format(metal::MTLPixelFormat::RGBA16Float);
        let pipeline = metal
            .new_render_pipeline_state(&desc)
            .map_err(|s| anyhow!(s))?;
        let memory_request = Arc::new(std::sync::atomic::AtomicU64::new(u64::MAX));
        let pending = memory_request.clone();
        // A lease request or a pressure change wakes an idle worker: it
        // sleeps until its next deadline ([`Engine::next_maintenance`]),
        // not polling for requests. The callback runs on the pressure
        // source's queue or another engine's thread; `try_send` never
        // blocks, and no lock of ours is held where it is called.
        let woken = waker.clone();
        let memory_client = crate::memory::Registration::new(12, move |share, _| {
            pending.store(share, std::sync::atomic::Ordering::Release);
            if let Ok(waker) = woken.lock()
                && let Some(wake) = &*waker
            {
                wake.try_send(()).ok();
            }
        });
        // Tests share one translated-shader folder per process, as the app
        // keeps one per profile: without one, every engine a test makes
        // translates every built-in shader again (tens of seconds each in
        // a debug build on a loaded machine).
        #[cfg(test)]
        let shader_cache = shader_cache.or_else(|| {
            static SHARED: std::sync::OnceLock<tempfile::TempDir> = std::sync::OnceLock::new();
            Some(
                SHARED
                    .get_or_init(|| tempfile::tempdir().expect("a folder for translated shaders"))
                    .path()
                    .to_owned(),
            )
        });
        let mut renderer = Renderer::new(gpu.device.clone(), gpu.queue.clone());
        renderer.apply_media_lease(pm_media::decode::service::MediaLease {
            frame_cache: 24 << 20,
            decoders: 32 << 20,
        });
        renderer.set_draw_reuse(true);
        renderer.set_collect_quads(false);
        // A/B diagnostics: `PM_VECTOR_BATCHING=0` resolves every vector scene
        // on its own (`Renderer::set_vector_batching`).
        if std::env::var_os("PM_VECTOR_BATCHING").is_some_and(|v| v == "0") {
            renderer.set_vector_batching(false);
        }
        renderer.set_program_cache_dir(shader_cache.clone());
        Ok(Self {
            mastering: Default::default(),
            gpu_free: Default::default(),
            present_queue: metal.new_command_queue(),
            drawn: metal.new_event(),
            draws: 0,
            playing_frame: None,
            // The producer's actual queue: `drawn` is signalled on it after
            // each frame, so presents need no CPU completion wait (N8).
            queue: unsafe {
                let hal = gpu.queue.as_hal::<wgpu_hal::api::Metal>().unwrap();
                metal::CommandQueueRef::from_ptr(
                    (hal.as_raw() as *const _ as *mut metal::MTLCommandQueue).cast(),
                )
                .to_owned()
            },
            fonts: None,
            font_generation: None,
            gpu,
            renderer,
            metal,
            pipeline,
            pool: Vec::with_capacity(4),
            cache: VecDeque::with_capacity(4),
            settler: None,
            settle_fonts: None,
            settled: None,
            showing: Vec::new(),
            media_seen: Vec::new(),
            #[cfg(test)]
            media_look: crate::render_cache::MEDIA_RECHECK,
            offscreen: None,
            capture_target: None,
            cache_enabled: true,
            setup_edition: None,
            camera_motion: false,
            #[cfg(feature = "kernel")]
            studio_source: None,
            #[cfg(feature = "kernel")]
            studio_parked: false,
            #[cfg(feature = "kernel")]
            studio_source_view: Default::default(),
            #[cfg(feature = "kernel")]
            studio_source_preview: None,
            studio_presence: None,
            frame_interrupt: None,
            studio_content: None,
            visual_media: Default::default(),
            font_warm: Default::default(),
            effects_for: None,
            effects_edition: None,
            prewarm_key: None,
            drag_frame: false,
            #[cfg(test)]
            effects_registered: 0,
            studio_progress: None,
            studio_viewer_frame: None,
            studio_preview: crate::studio::Preview::debug_default().map_err(anyhow::Error::msg)?,
            studio_view: crate::studio::ViewCamera::Active,
            focus_group: None,
            point_edit_layer: None,
            #[cfg(feature = "kernel")]
            studio_resources: crate::studio::StudioResourceCache::default(),
            #[cfg(feature = "kernel")]
            studio_lookahead: None,
            lost,
            failed,
            waker,
            resources: Arc::default(),
            definition_failure: None,
            shader_cache: shader_cache.clone(),
            missing_effects: Vec::new(),
            compat: None,
            compat_document: None,
            hdr: None,
            output_tone: None,
            scope_frames: None,
            scopes: None,
            disk: None,
            last_frame: Instant::now(),
            idle_released: false,
            disk_late: 0,
            disk_next: None,
            memory_client,
            memory_request,
            budgeted_surfaces: u64::MAX,
            surface_budget_peak_at: Instant::now(),
            budgeted_grant: 0,
            budgeted_pressure: crate::memory::Pressure::Normal,
            visible_playback: false,
            keep_playback_loop: true,
            budgeted_playback: false,
            budgeted_video: false,
            budgeted_spare: 0,
            settle_budget: split_for_settling(DEFAULT_GRANT).1,
            budgeted_extra: 0,
        })
    }
    /// Raster overrides the viewer's frames ask for (`crate::compat`).
    pub fn set_compat(&mut self, stores: Option<Arc<crate::compat::CompatStores>>) {
        self.compat = stores;
        self.compat_document = None;
        self.renderer.set_compat_rasters(None);
    }
    /// The next frames are `doc_id`'s: they ask that document's store.
    pub(crate) fn use_compat_document(&mut self, doc_id: u64) {
        let store = self.compat.as_ref().map(|stores| stores.document(doc_id));
        if store.as_ref().map(Arc::as_ptr) != self.compat_document.as_ref().map(Arc::as_ptr) {
            self.renderer.set_compat_rasters(
                store
                    .clone()
                    .map(|s| s as Arc<dyn pm_render::compat::CompatRasters>),
            );
            self.compat_document = store;
        }
    }
    pub(crate) fn compat(&self) -> Option<&Arc<crate::compat::CompatStore>> {
        self.compat_document.as_ref()
    }
    pub fn set_fonts(&mut self, fonts: pm_render::text::host::RenderFonts) {
        // The settling renderer's fonts: the same broker with a health of
        // its own, and a renderer made again to install them.
        self.settle_fonts = Some(fonts.sibling());
        self.settler = None;
        self.fonts = Some(fonts);
        self.font_generation = None;
        self.font_warm.reset();
        // A replacement broker can reuse generation numbers. It is an
        // explicit engine reset, unlike a generation update on that broker.
        self.clear_cache();
    }
    /// The font registry generation the next frame draws with: fonts sync
    /// from the broker first, so the disk render cache observes a font
    /// change before the frame it would affect looks for a disk frame.
    pub(crate) fn font_generation(&mut self) -> Option<u64> {
        self.sync_fonts();
        self.font_generation
    }
    fn sync_fonts(&mut self) {
        if let Some(fonts) = &self.fonts
            && fonts.sync(&mut self.renderer, &mut self.font_generation)
        {
            self.invalidate_cache();
        }
    }
    /// A transient zoom surface must not leave a retained presentation cache.
    /// Preserve reusable whole-composition surfaces in `self.cache` so
    /// retargeting a viewer layer after zoom/pan still hits VRAM without
    /// re-rendering the composition from scratch.
    pub fn forget_presenter(&mut self, presenter: usize) {
        let presenter = Presenter::Layer(presenter);
        let mut i = 0;
        while i < self.showing.len() {
            if self.showing[i].0 == presenter {
                let (_, frame) = self.showing.remove(i);
                if self.cache_enabled
                    && frame.whole
                    && !self
                        .cache
                        .iter()
                        .any(|c| c.key == frame.key && c.composition == frame.composition)
                {
                    self.cache.push_back(frame);
                }
            } else {
                i += 1;
            }
        }
        debug_assert!(self.showing.iter().all(|(owner, _)| *owner != presenter));
    }
    /// Input changes invalidate reusable pictures without ending the
    /// displayed surface's lifetime. Its key prevents stale cache hits.
    fn invalidate_cache(&mut self) {
        self.cache.clear();
        self.settled = None;
    }
    /// Explicit full reset, including displayed storage (e.g. GPU failure).
    pub fn clear_cache(&mut self) {
        self.invalidate_cache();
        self.showing.clear();
    }
    /// The key a frame of `spec` is kept in memory under.
    fn cache_key(
        &mut self,
        scene: &Scene,
        spec: &FrameSpec,
        size: Size,
    ) -> crate::policy::CacheKey {
        crate::policy::CacheKey {
            content: scene.content,
            revision: scene.doc.revision(),
            time: spec.time.get(),
            width: size.width,
            height: size.height,
            crop: spec.output.crop,
            moment: spec.moment,
            scale: spec.scale.to_bits(),
            sampling: self.frame_sampling(scene, spec),
            finished: !self.camera_motion && spec.final_picture(scene),
            inputs: self.observed_inputs(scene),
            tone: tone_id(self.output_tone),
            fonts: self.font_generation,
            resources: self.resources.generation,
            studio_preview: self.studio_preview,
            studio_view: self.studio_view.key(),
            focus_group: focus_group_key(self.focus_group.as_deref()),
            point_edit_layer: focus_group_key(self.point_edit_layer.as_deref()),
        }
    }
    pub(crate) fn reuse_scene_setup(&mut self, scene: &Scene, edition: Option<u64>) {
        self.setup_edition = edition.map(|edition| (scene.doc.edition(), edition));
    }
    fn setup_edition(&self, scene: &Scene) -> u64 {
        let current = scene.doc.edition();
        self.setup_edition
            .filter(|(edition, _)| *edition == current)
            .map_or(current, |(_, reused)| reused)
    }
    fn studio_activity(&mut self, scene: &Scene) -> &mut crate::frame_inputs::StudioActivity {
        let edition = self.setup_edition(scene);
        if self.studio_presence.as_ref().is_none_or(|((known, content, comp), _)| {
            *known != edition || *content != scene.content || *comp != scene.comp
        }) {
            let activity = crate::frame_inputs::StudioActivity::new(&scene.doc, &scene.comp);
            self.studio_presence = Some(((edition, scene.content, scene.comp.clone()), activity));
        }
        &mut self.studio_presence.as_mut().unwrap().1
    }

    #[cfg(feature = "kernel")]
    pub(crate) fn prepare_studio_ahead(&mut self, scene: &Scene, now: Ticks, ahead: Ticks) {
        if self.studio_lookahead.as_ref().is_some_and(|job| !job.is_finished()) {
            return;
        }
        let activity = self.studio_activity(scene);
        let Some(ids) = activity.upcoming_models(now.get(), ahead.get()) else {
            return;
        };
        let lifetime = activity.lifetime();
        let doc = scene.doc.clone();
        let media = scene.media.clone();
        let cache = self.studio_resources.clone();
        self.studio_lookahead = std::thread::Builder::new()
            .name("pm-studio-ahead".into())
            .spawn(move || {
                let _ = crate::qos::set_job_qos(crate::qos::JobQos::Utility);
                let mut paths = pm_export::render::MediaPaths::default();
                for id in &ids {
                    if let Some(path) = media.paths.get(id) {
                        paths.insert(id, path.clone());
                    }
                }
                drop(media);
                let pending = ids.into_iter().take_while(|_| lifetime.strong_count() != 0);
                crate::studio::DocumentSource::new(doc, paths)
                    .with_resource_cache(cache)
                    .warm_models(pending, 64 * 1024 * 1024);
            })
            .ok();
    }

    /// Whether 3D shots that are not on screen stay ready: until memory runs
    /// short, or the app is out of sight for a minute.
    #[cfg(feature = "kernel")]
    fn keeps_studio_shots(&self) -> bool {
        match crate::memory::pressure() {
            crate::memory::Pressure::Critical => false,
            // The next shot is needed in a moment either way.
            _ if self.visible_playback => true,
            crate::memory::Pressure::Normal => {
                self.last_frame.elapsed() < Duration::from_secs(60) || app_in_front()
            }
            _ => false,
        }
    }

    /// Playing on from `spec`, at `speed`, and around in `turns` if it loops,
    /// cuts to other 3D models may come soon: they are loaded on another thread,
    /// and a heavy one is made as a whole, for the frame that needs it to find it
    /// done.
    #[cfg(feature = "kernel")]
    pub(crate) fn expect_studio_shots(&mut self, scene: &Scene, spec: &FrameSpec, speed: f64, turns: Option<pm_protocol::common::TickRange>) {
        if speed <= 0.
            || pm_eval::node::is_str(pm_eval::node::member(scene.doc.root(), "render3d"), "electron")
            || spec.output.is_zoomed()
            || !self.keeps_studio_shots()
        {
            return;
        }
        let ticks = |seconds: f64| (seconds * speed * pm_protocol::common::TICKS_PER_SECOND as f64) as i64;
        let now = spec.time.get();
        let (least, ahead) = (ticks(SHOT_LEAST_SECONDS), ticks(SHOT_AHEAD_SECONDS));
        let activity = self.studio_activity(scene);
        // The shot of a cut this near may be waiting to be taken: one made
        // for a later cut would take its place.
        if !activity.shots_in_play(now, now + least, turns).is_empty() {
            return;
        }
        let shots = activity.shots_in_play(now + least, now + ahead, turns);
        if shots.is_empty() {
            return;
        }
        let size = spec.render_size();
        let extent = |comp: &str| {
            let comp = pm_eval::Comp::resolve(&scene.doc, comp).ok()?;
            let side = |key| pm_eval::node::number(comp.node().get(key)).filter(|v| *v >= 1.);
            Some((side("w")?, side("h")?))
        };
        let own = if shots.iter().any(|shot| shot.nested.is_some()) { extent(&scene.comp) } else { None };
        let requests: Vec<_> = shots.into_iter().map(|shot| {
            // A nested one is drawn at its own size, as much smaller as this one.
            let (width, height) = shot.nested.as_deref().and_then(|comp| {
                let ((w, h), (outer_w, outer_h)) = (extent(comp)?, own?);
                let scaled = |side: f64, outer: f64, drawn: u32| ((side / outer * f64::from(drawn)).round() as u32).max(1);
                Some((scaled(w, outer_w, size.width), scaled(h, outer_h, size.height)))
            }).unwrap_or((size.width, size.height));
            crate::studio::SceneRequest {
                composition: shot.nested.unwrap_or_else(|| scene.comp.clone()),
                revision: scene.doc.revision(),
                ticks: shot.ticks,
                width,
                height,
                still: None,
            }
        }).collect();
        if self.studio_source.is_some() && !self.renderer.needs_studio_shots(&requests) {
            return;
        }
        // A source of its own: what one last read says which frame it was for.
        let source = crate::studio::ViewerSource::new(
            &self.renderer,
            scene.doc.clone(),
            scene.media.as_ref(),
            &requests[0],
            crate::studio::Preview::Playback,
            self.studio_view.clone(),
            self.fonts.as_ref(),
            None,
            self.studio_viewer_frame.clone(),
            self.studio_resources.clone(),
            self.studio_source.as_deref(),
        );
        if let Ok(Some(source)) = source {
            if self.studio_source.is_none() {
                // Nothing in 3D was drawn yet: the frame that is first to
                // draw some attaches its own.
                source.attach(&mut self.renderer);
                self.renderer.park_studio();
                self.studio_source = Some(source.clone());
                self.studio_source_view = self.studio_view.clone();
                self.studio_source_preview = Some(crate::studio::Preview::Playback);
                self.studio_content = None;
                self.studio_parked = true;
            }
            let _ = source.expect_shots(&mut self.renderer, &requests);
        }
    }

    pub(crate) fn draws_studio(&mut self, scene: &Scene, time: Ticks) -> bool {
        self.studio_activity(scene).may_draw(time.get())
    }

    /// The next moving 3D frame is likely one of `spec`: has its scaler made on
    /// another thread. Whether it is there. (A zoomed view's 3D has another
    /// size: its first frame makes it.)
    pub(crate) fn expect_studio_motion(&mut self, spec: &FrameSpec, moving: bool) -> bool {
        if self.studio_source.is_none() || spec.output.is_zoomed() {
            return true;
        }
        let size = spec.render_size();
        self.renderer.expect_studio_motion(size.width, size.height, moving)
    }

    /// What a frame of `scene` reads besides its document, as observed: its
    /// media files (looked at every 2 s, as the disk render cache looks)
    /// and the override wrappers answering. A frame kept in memory is the
    /// picture of one such state, as a frame on disk is: a file saved again
    /// by another app is another state, whose frames are drawn. (Fonts and
    /// the output tone retire every kept frame when they change, and are in
    /// the key too: a picture finished off this thread after they moved
    /// is never found under the new state.)
    fn observed_inputs(&mut self, scene: &Scene) -> u64 {
        use std::hash::{Hash, Hasher};
        let media = self.observed_media(scene);
        let overrides = self
            .compat_document
            .as_ref()
            .filter(|store| store.producing_now())
            .map(|store| store.cache_identity());
        let mut hash = std::collections::hash_map::DefaultHasher::new();
        (media, overrides).hash(&mut hash);
        hash.finish()
    }
    /// The versions of `scene`'s media files, as observed (looked at every
    /// 2 s), as a digest. The 3D source is attached for one such state too:
    /// it keeps each model and environment file it has read.
    fn observed_media(&mut self, scene: &Scene) -> u64 {
        let at = self.media_seen_at(scene);
        #[cfg(test)]
        let stands = self.media_look;
        #[cfg(not(test))]
        let stands = crate::render_cache::MEDIA_RECHECK;
        // A sequence's files rendered again (the sequence watch published
        // other members): looked at again now, not in two seconds.
        let sequences = crate::sequence_watch::global().version();
        let fresh = at.is_some_and(|at| {
            self.media_seen[at].looked.elapsed() < stands && self.media_seen[at].sequences == sequences
        });
        if let (Some(at), true) = (at, fresh) {
            self.media_seen[at].identity()
        } else {
            // With the media, the font files read: one rewritten in place
            // counts as a change of the installed fonts.
            pm_text::system_fonts::refresh();
            let seen = MediaSeen {
                media: scene.media.clone(),
                stamps: match &self.disk {
                    Some(disk) => disk.media_stamps(&scene.media),
                    None => crate::render_cache::stamps(&scene.media, None),
                },
                looked: Instant::now(),
                sequences,
            };
            let identity = seen.identity();
            let before = at.map(|at| self.media_seen.remove(at).identity());
            if before.is_some_and(|before| before != identity) {
                // Kept draws name their files, not what was in them.
                self.renderer.clear_draw_reuse();
            }
            // A main viewer and a popout, each playing and paused.
            if self.media_seen.len() >= 4 {
                self.media_seen.remove(0);
            }
            self.media_seen.push(seen);
            identity
        }
    }
    fn media_seen_at(&self, scene: &Scene) -> Option<usize> {
        self.media_seen
            .iter()
            .position(|seen| Arc::ptr_eq(&seen.media, &scene.media) || seen.media == scene.media)
    }
    /// Whether a frame of `scene` just rendered read its media as they
    /// were last looked at (`reads`: `pm_render::media::take_reads`): only
    /// then is it kept under the key taken from that look. A file saved
    /// again within the two seconds between looks is drawn (the frame is
    /// shown) but not kept as a frame of the file as it was, and the media
    /// are looked at again for the next frame.
    fn reads_observed(
        &mut self,
        scene: &Scene,
        reads: &[(
            std::path::PathBuf,
            Option<pm_text::file_version::FileVersion>,
        )],
    ) -> bool {
        let Some(at) = self.media_seen_at(scene) else {
            return false;
        };
        let content_named = self.disk.as_ref().and_then(|disk| disk.content_named());
        let observed = crate::render_cache::reads_are(
            reads,
            &self.media_seen[at].stamps,
            content_named.as_deref(),
        )
        .is_ok();
        if !observed {
            self.media_seen.remove(at);
            self.renderer.clear_draw_reuse();
        }
        observed
    }
    /// Playing frames stay interruptible at media waits and frame checkpoints
    /// without slicing GPU encoding into synchronous `device.poll(Wait)`
    /// round-trips on every draw/effect transition.
    pub(crate) fn set_playback_interrupt(
        &mut self,
        interrupt: Option<pm_render::media::Interrupt>,
    ) {
        self.renderer.set_interrupt(interrupt.clone());
        self.frame_interrupt = interrupt;
        self.renderer.set_slices(None);
    }

    /// Viewer work yields to newer input at media waits and draw/effect
    /// boundaries. Keep small scenes in one submission for draw reuse.
    pub(crate) fn set_frame_interrupt(
        &mut self,
        scene: &Scene,
        interrupt: Option<pm_render::media::Interrupt>,
    ) {
        self.renderer.set_interrupt(interrupt.clone());
        self.frame_interrupt = interrupt.clone();
        if let Some((generation, armed)) = interrupt
            && large_scene(scene)
        {
            let gate: pm_render::slices::Gate = Arc::new(move |_| {
                generation.load(std::sync::atomic::Ordering::Acquire) != armed
            });
            if let Some(slices) = self.renderer.slices_mut() {
                slices.set_gate(gate);
            } else {
                let budget = Duration::from_secs_f64(crate::policy::SETTLE_SLICE_SECONDS);
                self.renderer.set_slices(Some(pm_render::slices::Slices::new(budget, gate)));
            }
        } else if self.frame_interrupt.is_some() {
            self.renderer.set_slices(None);
        } else if let Some(slices) = self.renderer.slices_mut() {
            // Keep calibration across frames without retaining the service token.
            slices.set_gate(Arc::new(|_| false));
        }
    }

    fn check_frame_interrupt(&self) -> Result<()> {
        if self.frame_interrupt.as_ref().is_some_and(|(generation, armed)| {
            generation.load(std::sync::atomic::Ordering::Acquire) != *armed
        }) {
            return Err(RenderError::Abandoned.into());
        }
        Ok(())
    }

    pub fn media_landed(&self) -> u64 {
        self.renderer.media_landed()
    }
    /// A frame read from disk into `surface`.
    fn upload(&self, surface: &ExportedSurface, size: Size, pixels: &[u8]) {
        self.gpu.queue.write_texture(
            surface.texture.as_image_copy(),
            pixels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(size.width * 8),
                rows_per_image: Some(size.height),
            },
            surface.texture.size(),
        );
        self.gpu.queue.submit([]);
    }

    /// After a playing frame is submitted: the frame after it, if it is
    /// rendered on disk and read already, is uploaded now, in the slack
    /// before its turn. Uploading a composition-size frame when its turn
    /// came took 5 ms on a quiet machine and 12 to 100 ms on a busy one,
    /// of the 15 ms a frame has before its refresh.
    pub fn upload_ahead(&mut self, scene: &Scene, time: Ticks) {
        let Some(disk) = self.disk.clone() else {
            self.disk_next = None;
            return;
        };
        if self
            .disk_next
            .as_ref()
            .is_some_and(|n| n.is(&disk, scene, time))
        {
            return;
        }
        self.disk_next = None;
        let crate::render_cache::Read::Frame(size, pixels, held) =
            disk.read_within(scene, time, std::time::Duration::ZERO)
        else {
            return;
        };
        let Ok(surface) = self.cache_surface(size) else {
            return;
        };
        self.upload(&surface, size, &pixels);
        self.disk_next = Some(DiskUpload {
            held,
            time,
            size,
            surface,
        });
    }
    /// The rendered frames' state changed (a new observation): a frame
    /// uploaded ahead is of the state before.
    pub(crate) fn drop_upload_ahead(&mut self) {
        self.disk_next = None;
    }

    /// Whether `scene` draws a still, a video or an image sequence anywhere
    /// (nested compositions too, whatever their time): without one,
    /// [`Self::prepare`] would plan a whole frame ahead to warm nothing.
    /// Pixel-neutral to skip: it only warms media caches. Kept per document,
    /// revision, content and composition.
    pub fn has_visual_media(&mut self, scene: &Scene) -> bool {
        self.visual_media.get(&scene.doc, scene.content, &scene.comp)
    }

    /// Opens and warms the videos of a coming frame on background workers, so
    /// a clip entering the playhead does not stall the frame that meets it.
    /// The video draws planned at `time`: (layer, instance).
    pub fn prepare(&mut self, scene: &Scene, time: Ticks, spec: FrameSpec) -> Vec<(String, u64)> {
        let Ok(request) = spec.request(scene) else {
            return Vec::new();
        };
        // Media is prepared as the frame will read it (a viewer frame's
        // stills at the size it draws them, paused or playing; video at the
        // view's size only while playing or dragging).
        self.renderer
            .set_preview_media(spec.preview_stills(scene), spec.preview_video());
        let prepare = if spec.moment == Moment::Playing && large_scene(scene) {
            pm_render::Renderer::prepare_media_ahead
        } else {
            pm_render::Renderer::prepare_media
        };
        prepare(
            &mut self.renderer,
            &scene.doc,
            &scene.comp,
            time,
            &request,
            scene.media.as_ref(),
        )
        .map(|prepared| prepared.videos)
        .unwrap_or_default()
    }
    /// Drops the stills [`Self::prepare`] last asked for before `at`.
    pub(crate) fn keep_stills_since(&mut self, at: Instant) {
        self.renderer.keep_stills_since(at);
    }
    /// The definitions this engine draws with (the render cache's fingerprint).
    pub(crate) fn definitions(&self) -> &[pm_protocol::definitions::DefinitionSnapshot] {
        &self.resources.definitions
    }
    /// Extensions are still loading (`ResourceSnapshot::pending`).
    pub(crate) fn definitions_pending(&self) -> bool {
        self.resources.pending
    }
    /// The definitions the next frames draw with. The kept frames stay: a
    /// frame's key carries its viewer's content identity, which is another
    /// one whenever that viewer's resources change, and no other viewer's.
    /// (Dropping them here dropped every kept frame each time the worker
    /// turned from one project's viewer to another's: a paused window
    /// beside a playing one was drawn again at every turn.)
    pub fn set_resources(&mut self, resources: Arc<crate::resources::ResourceSnapshot>) {
        if !crate::resources::ResourceSnapshot::same_pins(&self.resources, &resources) {
            self.studio_content = None;
            // Generations are local to a resource feed. Two viewers can have
            // the same generation and different definitions.
            self.effects_for = None;
        }
        self.resources = resources;
    }
    /// The next pictures are this viewer's.
    pub(crate) fn look(&mut self, look: &Look) {
        self.studio_preview = look.studio_preview;
        self.studio_view = look.studio_view.clone();
        self.camera_motion = look.camera_motion;
        self.focus_group = look.focus_group.clone();
        self.point_edit_layer = look.point_edit_layer.clone();
        self.mastering = look.mastering;
        self.set_resources(look.resources.clone());
        self.use_compat_document(look.doc_id);
    }
    /// Each viewer supplies its tier before rendering on this shared worker.
    /// Frame cache identities include the tier, independently for each view.
    pub fn studio_preview(&mut self, preview: crate::studio::Preview) {
        self.studio_preview = preview;
    }
    fn frame_sampling(&self, _scene: &Scene, spec: &FrameSpec) -> pm_render::sampling::Sampling {
        if !spec.exact && (self.camera_motion || spec.moment == Moment::Scrub) {
            pm_render::sampling::Sampling::Playback
        } else {
            spec.sampling()
        }
    }
    pub fn studio_camera(&mut self, camera: crate::studio::ViewCamera) {
        self.studio_view = camera;
    }
    #[cfg(feature = "kernel")]
    pub(crate) fn start_export_calibration(
        &mut self, scene: &Scene, time: Ticks, size: Size, frames: u64, render_scale:f32,high:bool,wake:std::sync::mpsc::SyncSender<()>,
    ) -> Result<crate::export_estimate::Calibration> {
        self.sync_studio(scene, time)?;
        crate::export_estimate::Calibration::new(
            self.gpu.device.clone(), self.gpu.queue.clone(), scene, time, size, frames,render_scale,high,
            self.renderer.definitions(), self.fonts.as_ref(),wake,
        ).map_err(anyhow::Error::msg)
    }
    pub(crate) fn focus_grid(&mut self, request: &crate::studio::SceneRequest, view: &crate::studio::ViewCamera)
        -> Option<pm_render::scene3d::provider::FocusGrid>
    {
        if &self.studio_view != view { return None; }
        self.renderer.studio_focus_grid(request)
    }
    pub(crate) fn pick_surface(
        &mut self,
        scene: &Scene,
        request: &crate::studio::SceneRequest,
        point: [f32; 2],
    ) -> Result<Option<pm_render::scene3d::provider::SurfaceHit>> {
        self.sync_studio(
            scene,
            Ticks::new(request.ticks).map_err(|e| anyhow::anyhow!("{e:?}"))?,
        )?;
        self.renderer
            .pick_studio_surface(request, point[0], point[1])
            .map_err(anyhow::Error::msg)
    }
    fn sync_studio(&mut self, scene: &Scene, time: Ticks) -> Result<()> {
        self.renderer.set_plane_camera(crate::studio::plane_camera(
            &self.studio_view,
            &scene.doc,
            &scene.comp,
            time.get(),
        ));
        // A new scene's fonts are asked for now, off this thread, so no
        // frame met later (while playing) waits for the registry's first
        // answer; the same scene costs a comparison. Before the effects:
        // definitions still loading must not hold it back.
        let edition = self.setup_edition(scene);
        if !self.drag_frame && let Some(fonts) = &self.fonts {
            self.font_warm
                .request(&scene.doc, &scene.comp, fonts, edition);
        }
        let studio = self.draws_studio(scene, time)
            && !pm_eval::node::is_str(pm_eval::node::member(scene.doc.root(), "render3d"), "electron");
        let key = (
            studio,
            // A flat scene does not keep a Studio source holding its document.
            // A new snapshot must still be distinct if it reuses the allocation.
            if studio { scene.doc.edition() } else { edition },
            scene.content,
            scene.comp.clone(),
            // Selecting a named camera changes document evaluation. Free View
            // and orthographic poses only change projection. Preview tier
            // transitions keep the same DocumentSource and its asset caches.
            if studio && matches!(self.studio_view, crate::studio::ViewCamera::Layer { .. }) {
                self.studio_view.key()
            } else {
                crate::studio::ViewCamera::Active.key()
            },
            self.fonts.as_ref().filter(|_| studio).map(|f| f.generation()),
            // A model or environment file saved again is read again.
            if studio { self.observed_media(scene) } else { 0 },
        );
        let effects_for = (
            scene
                .doc
                .root()
                .and_then(|root| root.get("id"))
                .and_then(|id| id.to_value().as_str().map(str::to_owned))
                .unwrap_or_default(),
            scene.comp.clone(),
            self.resources.generation,
        );
        let keep_effects = self.effects_for.as_ref() == Some(&effects_for)
            && (self.drag_frame || self.effects_edition == Some(edition));
        if !keep_effects {
            self.effects_for = None;
            self.effects_edition = None;
            #[cfg(test)]
            {
                self.effects_registered += 1;
            }
            // A bad contribution draws nothing and is reported; frames carry on.
            let failures = self
                .renderer
                .set_document_effects(&scene.doc, &self.resources.definitions)
                .map_err(anyhow::Error::msg)?;
            self.missing_effects = self.renderer.missing_effects().to_vec();
            // Not installed only once extensions have settled; until then the
            // frame waits (and is drawn again when the next snapshot lands).
            if self.resources.pending {
                let loading: Vec<&str> = self
                    .missing_effects
                    .iter()
                    .filter(|missing| missing.revision.is_none())
                    .map(|missing| missing.effect.as_str())
                    .collect();
                if !loading.is_empty() {
                    let waiting = DefinitionsPending::new(&loading, &self.resources.loading);
                    self.missing_effects.clear();
                    return Err(waiting.into());
                }
            }
            self.definition_failure = failures.first().map(|failure| failure.message.clone());
            self.effects_for = Some(effects_for);
            self.effects_edition = Some(edition);
        }
        self.check_frame_interrupt()?;
        // Going by what is flat, playback comes to the next 3D scene with all
        // that it can use of the last one, and not to a cold start.
        #[cfg(feature = "kernel")]
        {
            if !studio && self.studio_source.is_some() && self.studio_is_near(scene, time) {
                self.studio_parked = true;
                self.renderer.park_studio();
                self.prewarm_scene(scene, edition);
                return Ok(());
            }
            if std::mem::take(&mut self.studio_parked)
                && self.studio_content.as_ref() == Some(&key)
                && let Some(source) = &self.studio_source
            {
                source.attach(&mut self.renderer);
            }
        }
        if self.studio_content.as_ref() != Some(&key) {
            #[cfg(feature = "kernel")]
            {
                if studio {
                    // Select a stable preview policy for this composition. The
                    // compositor provides the actual drawable size per frame.
                    let size = composition_size(scene).unwrap_or(Size::new(1, 1));
                    self.studio_source = crate::studio::ViewerSource::new(
                        &self.renderer,
                        scene.doc.clone(),
                        scene.media.as_ref(),
                        &crate::studio::SceneRequest {
                            composition: scene.comp.clone(),
                            revision: scene.doc.revision(),
                            ticks: time.get(),
                            width: size.width,
                            height: size.height,
                            still: None,
                        },
                        self.studio_preview,
                        self.studio_view.clone(),
                        self.fonts.as_ref(),
                        self.studio_progress.clone(),
                        self.studio_viewer_frame.clone(),
                        self.studio_resources.clone(),
                        self.studio_source.as_deref(),
                    )
                    .map_err(anyhow::Error::msg)?;
                    if let Some(source) = &self.studio_source {
                        source.attach(&mut self.renderer);
                    }
                } else if self.studio_source.take().is_some() {
                    self.renderer.set_studio_source(None, Default::default());
                }
                self.studio_source_view = self.studio_view.clone();
                self.studio_source_preview = self.studio_source.as_ref().map(|_| self.studio_preview);
            }
            self.prewarm_scene(scene, edition);
            self.studio_content = Some(key);
        }
        #[cfg(feature = "kernel")]
        if let Some(source) = &self.studio_source {
            let mut reattach = false;
            if self.studio_source_view != self.studio_view {
                source
                    .set_camera(&scene.comp, self.studio_view.clone())
                    .map_err(anyhow::Error::msg)?;
                self.studio_source_view = self.studio_view.clone();
                reattach = true;
            }
            if self.studio_source_preview != Some(self.studio_preview) {
                let size = composition_size(scene).unwrap_or(Size::new(1, 1));
                let tier_changed = source
                    .set_preview(
                        &crate::studio::SceneRequest {
                            composition: scene.comp.clone(),
                            revision: scene.doc.revision(),
                            ticks: time.get(),
                            width: size.width,
                            height: size.height,
                            still: None,
                        },
                        self.studio_preview,
                    )
                    .map_err(anyhow::Error::msg)?;
                self.studio_source_preview = Some(self.studio_preview);
                reattach |= tier_changed;
            }
            if reattach {
                source.attach(&mut self.renderer);
            }
        }
        Ok(())
    }
    /// Has the programs of a scene not seen before made, off this thread.
    fn prewarm_scene(&mut self, scene: &Scene, edition: u64) {
        let key = (
            edition,
            scene.content,
            scene.comp.clone(),
            self.resources.generation,
        );
        if self.drag_frame || self.prewarm_key.as_ref() == Some(&key) {
            return;
        }
        // Background program compilation (effects + custom GLSL shader
        // layers) runs off the frame thread, so large scenes benefit
        // from priming them ahead of playback without blocking the
        // current frame. Synchronous core/text pipeline priming stays
        // restricted to smaller scenes and standalone renders.
        if self.frame_interrupt.is_none() || !large_scene(scene) {
            self.renderer.prewarm(&scene.doc);
        }
        self.renderer.prewarm_programs_for(&scene.doc, &scene.comp);
        self.prewarm_key = Some(key);
    }
    #[cfg(feature = "kernel")]
    fn drop_studio_source(&mut self) {
        self.studio_parked = false;
        self.studio_content = None;
        self.studio_source_preview = None;
        if self.studio_source.take().is_some() {
            self.renderer.set_studio_source(None, Default::default());
        }
    }
    /// Whether a flat frame at `time` keeps what the 3D near it needs.
    #[cfg(feature = "kernel")]
    fn studio_is_near(&mut self, scene: &Scene, time: Ticks) -> bool {
        self.keeps_studio_shots() && self.studio_activity(scene).near(time.get(), STUDIO_NEAR_SECONDS)
    }
    /// The output tone of `scene`'s frames as its media are now observed:
    /// what the disk render cache's identity takes
    /// ([`Self::tone_identity`]), before the frame that draws with it.
    pub(crate) fn sync_tone(&mut self, scene: &Scene) {
        self.sync_hdr(scene);
    }
    /// The HDR view of this content, and the frame cache kept to its tone.
    /// The view reads the media's own peaks: it is of the media as observed
    /// ([`Self::observed_inputs`]), so a clip replaced on disk by one with
    /// another peak is tone-mapped with its own.
    fn sync_hdr(&mut self, scene: &Scene) -> Option<crate::color::HdrView> {
        let view = self.hdr_view(scene);
        let tone = view.and_then(|v| v.tone(self.mastering));
        // The tone is part of each cache key. Switching to another
        // viewer's output must leave the previous viewer's frames intact.
        self.output_tone = tone;
        view
    }
    /// The HDR view of this content (kept for its state).
    fn hdr_view(&mut self, scene: &Scene) -> Option<crate::color::HdrView> {
        let key = (
            scene.content,
            self.setup_edition(scene),
            scene.comp.clone(),
            self.observed_inputs(scene),
        );
        if self.hdr.as_ref().is_none_or(|(k, _)| *k != key) {
            let view = crate::color::HdrView::of(&scene.doc, &scene.comp, &scene.media);
            self.hdr = Some((key, view));
        }
        self.hdr.as_ref().and_then(|(_, view)| *view)
    }
    /// Poll the viewers' pending analyses when rendering goes quiet.
    pub fn flush_scopes(&mut self) -> Option<Duration> {
        self.scopes
            .as_mut()?
            .flush(&self.gpu.device, &self.gpu.queue)
    }
    pub fn export(&mut self, scene: &Scene, time: Ticks, size: Size) -> Result<Vec<f32>> {
        self.export_toned(scene, time, size, None)
    }
    /// [`Self::export`] with a delivery's output tone, as an export job's
    /// request carries it (`pm_export::render::frame_request`).
    pub fn export_toned(
        &mut self,
        scene: &Scene,
        time: Ticks,
        size: Size,
        output_tone: Option<pm_render::OutputTone>,
    ) -> Result<Vec<f32>> {
        self.renderer.clear_scrub_mark();
        self.renderer.set_preview_media(false, false);
        self.last_frame = Instant::now();
        self.idle_released = false;
        self.sync_studio(scene, time)?;
        self.sync_fonts();
        let mut request = pm_render::RenderRequest::sized(size, Precision::Float16);
        request.export = true;
        request.output_kind = pm_render::OutputKind::Final;
        request.output_tone = output_tone;
        self.renderer.set_draw_reuse(false);
        let f = pm_export::render::render_frame(
            &mut self.renderer,
            &scene.doc,
            &scene.comp,
            time,
            &request,
            scene.media.as_ref(),
            &pm_export::render::Unrestricted,
            1,
            &AtomicBool::new(false),
        );
        self.renderer.set_draw_reuse(true);
        let f = f?;
        if let Some(error) = self.failed.lock().unwrap().take() {
            bail!("The GPU refused this frame: {error}");
        }
        if !f.failures.is_empty() {
            bail!("export layer failures: {:?}", f.failures);
        }
        Ok(f.rgba)
    }
    /// The viewer's output tone, as the render cache's identity takes it.
    pub(crate) fn tone_identity(&self) -> Option<String> {
        self.output_tone.map(|tone| format!("{tone:?}"))
    }
    pub fn frame(
        &mut self,
        scene: &Scene,
        spec: FrameSpec,
        layer: Option<&metal::MetalLayer>,
        overlays: &crate::OverlayGeometry,
        read: impl Into<Readback>,
        trace: Arc<std::sync::Mutex<Trace>>,
    ) -> Result<Option<Submission>> {
        let read = read.into();
        self.check_frame_interrupt()?;
        self.govern_memory();
        self.last_frame = Instant::now();
        self.idle_released = false;
        objc2::rc::autoreleasepool(|_| self.encode_inner(scene, spec, layer, overlays, read, trace))
    }
    fn encode_inner(
        &mut self,
        scene: &Scene,
        spec: FrameSpec,
        layer: Option<&metal::MetalLayer>,
        overlays: &crate::OverlayGeometry,
        read: Readback,
        trace: Arc<std::sync::Mutex<Trace>>,
    ) -> Result<Option<Submission>> {
        let capture = read == Readback::Capture;
        {
            let mut t = trace.lock().unwrap();
            t.enter_ms = (now() - t.worker_start) * 1e3;
        }
        self.check_frame_interrupt()?;
        self.drag_frame = spec.moment == Moment::Scrub && !spec.exact;
        let synced = self.sync_studio(scene, spec.time);
        self.drag_frame = false;
        synced?;
        self.check_frame_interrupt()?;
        self.sync_fonts();
        self.gpu.device.poll(wgpu::PollType::Poll)?;
        let FrameSpec { time, output, .. } = spec;
        let comp_size = composition_size(scene);
        let zoom_whole_size = (!self.camera_motion
            && !spec.exact
            && spec.moment == Moment::Paused
            && spec.scale >= 1.
            && output.crop.is_some()
            && (output.is_zoomed() || !self.draws_studio(scene, time)))
        .then_some(comp_size)
        .flatten()
        .filter(|cs| {
            u64::from(cs.width)
                .saturating_mul(u64::from(cs.height))
                .saturating_mul(8)
                <= PAUSED_FULL_BYTES
        });
        let studio_canvas = if zoom_whole_size.is_none() && output.is_zoomed()
            && self.draws_studio(scene, time)
        {
            comp_size.map(|cs| spec.studio_canvas(cs))
        } else {
            None
        };
        let whole_size = zoom_whole_size.or(studio_canvas);
        let size = whole_size.unwrap_or_else(|| spec.size_in(scene));
        let drawn_whole = spec.whole_composition(scene).is_some() || whole_size.is_some();
        let hdr = self.sync_hdr(scene);
        let key = if let Some(cs) = whole_size {
            let mut k = self.cache_key(scene, &spec, cs);
            k.crop = None;
            k.finished |= zoom_whole_size.is_some();
            k
        } else {
            self.cache_key(scene, &spec, size)
        };
        // A revision or observed-input change retires all old cached frames.
        // Whole-composition surfaces stay cached across zoom/pan output
        // geometry changes so zooming and panning sample them directly without
        // re-rendering. Leases held by submitted consumers still protect their
        // storage until completion.
        let current = |c: &CachedFrame| {
            // Allow playback and resting tiers to coexist in the bounded LRU.
            // Lookup below still requires the requested tier.
            let same_tier = crate::policy::CacheKey {
                studio_preview: c.key.studio_preview,
                ..key
            };
            c.key.content != key.content
                || c.key.same_content(same_tier)
                // Drawn ahead, perhaps before Auto changed the resolution.
                || ((c.whole || c.ahead) && c.key.same_scene_content(same_tier))
        };
        // A frame is of its key and its composition.
        let of = |c: &CachedFrame| c.key == key && c.composition == scene.comp;
        // A whole-composition surface of the same scene state and time serves
        // any zoomed/panned viewer crop in the display pass without re-rendering.
        let whole_match = |c: &CachedFrame| {
            c.whole
                && (self.studio_view == crate::studio::ViewCamera::Active
                    || c.key.sampling == key.sampling)
                && c.composition == scene.comp
                && c.key.same_scene_content(key)
                && c.key.time == key.time
                && spec.scale >= 1.
                && comp_size.is_some_and(|cs| c.surface.size == cs)
                && (c.key.finished || c.key.moment == Moment::Paused)
        };
        self.cache.retain(current);
        // A viewer's last good surface stays pinned until its replacement
        // is ready. Its old key cannot serve the new request. Offscreen
        // reads likewise never retire a viewer's presentation.
        if self.settled.as_ref().is_some_and(|c| !current(c)) {
            self.settled = None;
        }
        // A settled picture handed over is shown by the frame of its key,
        // and stays its viewer's from then on.
        let viewer = layer.map_or(Presenter::Headless(scene.content), |layer| {
            Presenter::Layer(layer.as_ptr() as usize)
        });
        if !spec.exact
            && let Some(handed) = self.settled.take_if(|c| of(c) || whole_match(c))
        {
            self.showing.retain(|(of, _)| *of != viewer);
            // A main viewer and a popout of each of two projects.
            if self.showing.len() >= 4 {
                self.showing.remove(0);
            }
            self.showing.push((viewer, handed));
        }
        let mut whole_hit = false;
        let shown = (!spec.exact)
            .then(|| {
                self.showing
                    .iter()
                    .find(|(_, c)| of(c))
                    .map(|(_, c)| (c.surface.clone(), c.failures.clone(), false))
                    .or_else(|| {
                        self.showing
                            .iter()
                            .find(|(_, c)| whole_match(c))
                            .map(|(_, c)| (c.surface.clone(), c.failures.clone(), true))
                    })
            })
            .flatten()
            .map(|(surface, failures, from_whole)| {
                whole_hit |= from_whole;
                (surface, failures)
            });
        let hit = (self.cache_enabled && !spec.exact && shown.is_none())
            .then(|| {
                self.cache
                    .iter()
                    .position(of)
                    .map(|idx| (idx, false))
                    .or_else(|| {
                        self.cache
                            .iter()
                            .position(whole_match)
                            .map(|idx| (idx, true))
                    })
            })
            .flatten();
        if let Some((_, true)) = hit {
            whole_hit = true;
        }
        let hit = hit.map(|(idx, _)| idx);
        let mut stand_ins = false;
        let mut compat_late = Vec::new();
        // A frame rendered on disk: shown in an uncropped viewer instead of
        // drawn again (the present pass scales it to the drawable), playing,
        // scrubbing and paused alike: it is the composition-size frame an
        // export draws, so a paused playhead in a rendered range shows its
        // picture at once, whatever else the GPU is doing. A capture always
        // draws its own exact frame.
        let canvas = output.crop.map_or((output.width, output.height), |c| {
            (c.canvas_width, c.canvas_height)
        });
        let looked = hit.is_none()
            && shown.is_none()
            && !spec.exact
            && self.setup_edition(scene) == scene.doc.edition()
            && self.focus_group.is_none()
            && self.point_edit_layer.is_none()
            && self.studio_view == crate::studio::ViewCamera::Active
            // Its own read-ahead uploads the next frame on disk.
            && read != Readback::Ahead;
        // A playing or paused frame waits a moment for its frame on disk
        // rather than drawing what was rendered because it can't be drawn
        // in time (a dragged one never waits).
        let patience = match spec.moment {
            Moment::Playing => crate::render_cache::PATIENCE,
            Moment::Paused => crate::render_cache::PAUSED_PATIENCE,
            Moment::Scrub => std::time::Duration::ZERO,
        };
        // A paused frame shows the frame on disk when it would draw the whole
        // composition at its own size (at Fit or zoomed/panned in Full/Auto).
        let as_drawn = spec.moment != Moment::Paused
            || spec.settles_final(scene)
            || zoom_whole_size.is_some();
        let fits = |disk_size: &Size| {
            as_drawn
                && ((canvas.0 <= disk_size.width && canvas.1 <= disk_size.height)
                    || (zoom_whole_size.is_some() && comp_size == Some(*disk_size)))
        };
        let asked = std::time::Instant::now();
        // Uploaded in the slack after the frame before: nothing to read.
        // Shown only while it still is this frame's picture.
        let uploaded = self.disk_next.take().filter(|next| {
            looked
                && fits(&next.size)
                && self
                    .disk
                    .as_ref()
                    .is_some_and(|disk| next.is(disk, scene, time))
        });
        let disk = match (looked && uploaded.is_none())
            .then(|| Some(self.disk.as_ref()?.read_within(scene, time, patience)))
            .flatten()
        {
            Some(crate::render_cache::Read::Frame(size, pixels, _)) if fits(&size) => {
                self.disk_late = 0;
                Some((size, pixels))
            }
            Some(crate::render_cache::Read::Late(size))
                if spec.moment == Moment::Playing
                    && fits(&size)
                    && self.disk_late < crate::render_cache::LATE_AT_MOST =>
            {
                self.disk_late += 1;
                return Err(DiskFramePending.into());
            }
            other => {
                // Drawn after all: the frames after it give way again.
                if matches!(other, Some(crate::render_cache::Read::Late(_))) {
                    self.disk_late = 0;
                }
                None
            }
        };
        // A paused playhead keeps the frames a play starts from read.
        if spec.moment == Moment::Paused
            && let Some(disk) = &self.disk
        {
            disk.warm(scene, time);
        }
        if uploaded.is_some() {
            self.disk_late = 0;
        }
        let from_disk = disk.is_some() || uploaded.is_some();
        // The source is the whole composition: presented as the drawable's
        // window of the canvas, a rendered frame, a cached whole surface, and
        // a drawn one alike.
        let whole = from_disk || drawn_whole || whole_hit;
        trace.lock().unwrap().disk_wait_ms = asked.elapsed().as_secs_f64() * 1e3;
        trace.lock().unwrap().disk = match (looked, from_disk) {
            (false, _) => 0,
            (true, false) => 1,
            (true, true) => 2,
        };
        let mut drawn = None;
        let mut size = disk.as_ref().map_or(size, |(size, _)| *size);
        size = uploaded.as_ref().map_or(size, |next| next.size);
        let (surface, failures) = if let Some(next) = uploaded {
            trace.lock().unwrap().cache_hit = true;
            (next.surface, Arc::from(Vec::new()))
        } else if let Some(shown) = shown {
            trace.lock().unwrap().cache_hit = true;
            size = shown.0.size;
            shown
        } else if let Some(index) = hit {
            let mut entry = self.cache.remove(index).unwrap();
            entry.ahead = false;
            drawn = entry.drawn;
            let found = (entry.surface.clone(), entry.failures.clone());
            size = entry.surface.size;
            self.cache.push_back(entry);
            trace.lock().unwrap().cache_hit = true;
            found
        } else {
            let uploading = std::time::Instant::now();
            let playing = spec.moment == Moment::Playing && !spec.exact;
            let surface = self.cache_surface_for(size, playing)?;
            if let Some((_, pixels)) = disk {
                self.upload(&surface, size, &pixels);
                if let Some(error) = self.failed.lock().unwrap().take() {
                    bail!("The GPU refused this frame: {error}");
                }
                let mut t = trace.lock().unwrap();
                t.cache_hit = true;
                t.disk_upload_ms = uploading.elapsed().as_secs_f64() * 1e3;
                drop(t);
                (surface, Arc::from(Vec::new()))
            } else {
                // A settled picture is never drawn on this thread: the
                // viewer keeps its preview until one is handed over. A
                // path-traced 3D scene's is: it is traced whole, with the
                // viewer's tier, camera and progress, as the worker draws
                // every 3D picture. A bounded static title is cheap enough
                // to keep its native grid here at Stop too.
                if !spec.exact
                    && zoom_whole_size.is_none()
                    && spec.final_picture(scene)
                    && !self.draws_studio(scene, time)
                    && self.studio_view == crate::studio::ViewCamera::Active
                    && self.text_grid_scale(scene, &spec.output).is_none()
                {
                    return Err(SettledPending.into());
                }
                self.check_frame_interrupt()?;
                let target = Target::wrap(surface.texture.clone());
                let mut request = if let Some(cs) = zoom_whole_size {
                    let mut req = pm_render::RenderRequest::sized(cs, Precision::Float16);
                    req.motion_blur =
                        pm_render::motion::MotionBlur::Kind(pm_protocol::frame::MotionBlurKind::Export);
                    req.sampling = pm_render::sampling::Sampling::Final;
                    req.read_ahead = false;
                    req.output_kind = pm_render::OutputKind::Final;
                    req.viewer = true;
                    req
                } else {
                    let mut req = spec.request(scene)?;
                    if let Some(canvas) = studio_canvas {
                        req.output_size = canvas;
                        req.scale = None;
                        req.origin = None;
                    }
                    req
                };
                if !spec.exact && (self.camera_motion || spec.moment == Moment::Scrub) {
                    request.output_kind = pm_render::OutputKind::Preview;
                }
                request.sampling = self.frame_sampling(scene, &spec);
                request.output_tone = self.output_tone;
                request.focus_group = (!spec.exact).then(|| self.focus_group.clone()).flatten();
                request.point_edit_layer = (!spec.exact).then(|| self.point_edit_layer.clone()).flatten();
                // An exact read never takes a stand-in, whatever the moment,
                // and draws from original media without reused draws.
                // PM_ABL_PREVIEW=0 turns preview-size media off (measurement only).
                let preview = pm_media::decode::diag::knob("PM_ABL_PREVIEW") != Some(0);
                self.renderer.set_preview_media(
                    preview && zoom_whole_size.is_none() && spec.preview_stills(scene),
                    preview && spec.preview_video(),
                );
                self.renderer.set_draw_reuse(!spec.exact);
                self.renderer
                    .set_scrub(spec.moment == Moment::Scrub && !spec.exact);
                if spec.moment == Moment::Playing {
                    // Playback returns a scrub allowance at once.
                    self.renderer.clear_scrub_mark();
                }
                self.renderer.set_playback(if spec.exact {
                    None
                } else {
                    spec.decode_deadline
                });
                self.renderer.set_isolate_layers(true);
                if let Some(store) = &self.compat_document {
                    store.begin_frame(if spec.exact {
                        Moment::Paused
                    } else {
                        spec.moment
                    });
                }
                trace.lock().unwrap().render_start = now();
                let cpu_start = crate::trace::thread_cpu_ms();
                let count_work = trace.lock().unwrap().count_work;
                let work = count_work.then(pm_perf::snapshot);
                pm_render::media::note_reads();
                pm_perf::stall::stall(pm_perf::stall::Stage::Render);
                let time_pieces = self.time_pieces(&trace);
                self.renderer.set_on_piece(Some(time_pieces));
                let rendered = self.renderer.render_into(
                    &scene.doc,
                    &scene.comp,
                    time,
                    &request,
                    scene.media.as_ref(),
                    &target,
                    None,
                );
                self.renderer.set_on_piece(None);
                let reads = pm_render::media::take_reads();
                {
                    let mut t = trace.lock().unwrap();
                    t.render_submitted = now();
                    t.render_cpu_ms = crate::trace::thread_cpu_ms() - cpu_start;
                    if let Some(work) = work {
                        t.work = pm_perf::snapshot().since(&work);
                        if let Ok(rendered) = &rendered {
                            t.source_stand_ins = rendered.stand_ins.clone();
                        }
                    }
                    t.images_over = self.renderer.image_over_budget();
                }
                drawn = Some(self.mark_drawn(Some(&trace)));
                let effect_program_us = self.renderer.take_effect_program_build_us();
                if count_work && effect_program_us > 0 {
                    eprintln!(
                        "PM_EFFECT_BUILD ticks={} us={effect_program_us}",
                        time.get(),
                    );
                }
                self.renderer.set_scrub(false);
                self.renderer.set_playback(None);
                self.renderer.set_isolate_layers(false);
                compat_late = self
                    .compat_document
                    .as_ref()
                    .map(|store| store.end_frame())
                    .unwrap_or_default();
                let rendered = rendered?;
                self.check_frame_interrupt()?;
                self.renderer.trim_submitted_frame_caches();
                if let Some(error) = self.failed.lock().unwrap().take() {
                    bail!("The GPU refused this frame: {error}");
                }
                if let Some(error) = self.fonts.as_ref().and_then(|f| f.after_render()) {
                    return Err(FontsPending(error.to_string()).into());
                }
                let failures: Arc<[LayerFailure]> = rendered.failures.into();
                stand_ins = !rendered.stand_ins.is_empty() || !compat_late.is_empty();
                // A frame with stand-ins is not the exact picture of its
                // time, and one that read another version of a file than
                // the one its key was taken from is not that key's.
                if self.cache_enabled
                    && !spec.exact
                    && !stand_ins
                    && self.reads_observed(scene, &reads)
                {
                    let is_whole = drawn_whole || output.crop.is_none();
                    self.cache.push_back(CachedFrame {
                        key,
                        composition: scene.comp.clone(),
                        surface: surface.clone(),
                        failures: failures.clone(),
                        whole: is_whole,
                        ahead: read == Readback::Ahead,
                        drawn,
                    });
                }
                (surface, failures)
            }
        };
        if read == Readback::Ahead {
            return Ok(Some(Submission {
                drawable: None,
                trace,
                command: self.queue.new_command_buffer().to_owned(),
                surface,
                readback: None,
                #[cfg(test)]
                presented: None,
                #[cfg(test)]
                before_completed: None,
                width: output.width,
                height: output.height,
                failures,
                stand_ins,
                compat_late,
            }));
        }
        // Keep every viewer's current good surface, including frames drawn
        // directly rather than by the settler. Idle/cache eviction must not
        // return visible storage to the reusable pool.
        if !spec.exact
            && !capture
            && !stand_ins
            && failures.is_empty()
            && self.cache_enabled
            && !whole_hit
            && self
                .cache
                .iter()
                .any(|c| of(c) && Arc::ptr_eq(&c.surface, &surface))
        {
            let is_whole = drawn_whole || output.crop.is_none();
            self.showing.retain(|(id, _)| *id != viewer);
            if self.showing.len() >= 4 {
                self.showing.remove(0);
            }
            self.showing.push((
                viewer,
                CachedFrame {
                    key,
                    composition: scene.comp.clone(),
                    surface: surface.clone(),
                    failures: failures.clone(),
                    whole: is_whole,
                    ahead: false,
                    drawn: None,
                },
            ));
        }
        if let Some(tap) = self
            .scope_frames
            .as_ref()
            .and_then(std::sync::Weak::upgrade)
        {
            // An Output reading takes the project's output tone, as delivery
            // does: SDR white on the standard range, the mastering peak on PQ.
            let mut config = tap.0;
            if config.stage == pm_render::scopes::ScopeStage::Output && config.tone.is_none() {
                config.tone =
                    crate::color::HdrView::of(&scene.doc, scene.comp.as_str(), &scene.media)
                        .and_then(|view| {
                            pm_render::OutputTone::for_target(
                                view.source_peak,
                                view.mastering_peak,
                                config.signal == pm_render::scopes::ScopeSignal::Pq,
                            )
                        });
            }
            self.scopes
                .get_or_insert_with(|| crate::scopes::Tap::new(self.gpu.device.clone()))
                .frame(&self.gpu.device, &self.gpu.queue, &surface, config, &tap);
        } else {
            // A busy unscoped viewer must also drain pending analyses.
            self.flush_scopes();
        }
        let picture = Drawn {
            surface,
            failures,
            size,
            whole,
            at: drawn,
            stand_ins,
            compat_late,
        };
        let present = self.present(picture, output, layer, overlays, hdr, read, trace)?;
        Ok(present.encode(&mut self.capture_target))
    }
    /// The present of `picture` in `output` on `layer` (or offscreen).
    #[allow(clippy::too_many_arguments)]
    fn present(
        &mut self,
        picture: Drawn,
        output: Output,
        layer: Option<&metal::MetalLayer>,
        overlays: &crate::OverlayGeometry,
        hdr: Option<crate::color::HdrView>,
        read: Readback,
        trace: Arc<std::sync::Mutex<Trace>>,
    ) -> Result<Present> {
        if layer.is_none()
            && self.offscreen.as_ref().is_none_or(|t| {
                t.width() != output.width as u64 || t.height() != output.height as u64
            })
        {
            self.offscreen = Some(picture_texture(&self.metal, output));
        }
        let mut params = overlays.params();
        params.output = hdr
            .map_or(self.mastering, |v| v.mastering(self.mastering))
            .params()?;
        // What the delivery holds, for the range overlay: an HDR project's
        // master in Rec. 2020, or SDR white in Rec. 709 (an SDR project, or
        // an HDR project's SDR view, whose picture is already toned).
        params.range = match hdr {
            Some(v) if params.output[0] != 3. => [v.mastering_peak / 203., 1.],
            _ => [1., 0.],
        };
        params.whole = u32::from(picture.whole);
        Ok(Present {
            // One not drawn here (settled or uploaded) follows all work so far.
            drawn_at: picture.at.unwrap_or_else(|| self.mark_drawn(None)),
            drawn: self.drawn.clone(),
            metal: self.metal.clone(),
            queue: self.present_queue.clone(),
            pipeline: self.pipeline.clone(),
            offscreen: self.offscreen.clone().filter(|_| layer.is_none()),
            layer: layer.cloned(),
            picture,
            params,
            output,
            read,
            trace,
        })
    }
    /// The present, at its turn, of the playing frame of `spec` that waits
    /// drawn ahead; it goes on waiting until [`Self::shown`].
    pub(crate) fn present_ahead(
        &mut self,
        scene: &Scene,
        spec: &FrameSpec,
        layer: Option<&metal::MetalLayer>,
        overlays: &crate::OverlayGeometry,
        read: Readback,
        trace: Arc<std::sync::Mutex<Trace>>,
    ) -> Option<Present> {
        let hdr = self.sync_hdr(scene);
        let size = spec.size_in(scene);
        let key = self.cache_key(scene, spec, size);
        let c = self
            .cache
            .iter()
            .find(|c| c.ahead && c.key == key && c.composition == scene.comp)?;
        let picture = Drawn {
            surface: c.surface.clone(),
            failures: c.failures.clone(),
            size: c.surface.size,
            whole: spec.whole_composition(scene).is_some(),
            at: c.drawn,
            stand_ins: false,
            compat_late: Vec::new(),
        };
        trace.lock().unwrap().cache_hit = true;
        self.present(picture, spec.output, layer, overlays, hdr, read, trace)
            .ok()
    }
    /// A frame drawn ahead was shown from its [`Present`].
    pub(crate) fn shown(&mut self, surface: &Arc<ExportedSurface>) {
        for c in &mut self.cache {
            c.ahead &= !Arc::ptr_eq(&c.surface, surface);
        }
    }
    /// Counts a frame drawn, signalling `drawn` when the GPU has drawn it
    /// (and all submitted before it), and notes in `trace` its own GPU time.
    fn mark_drawn(&mut self, trace: Option<&Arc<std::sync::Mutex<Trace>>>) -> u64 {
        self.draws += 1;
        let marker = self.queue.new_command_buffer();
        marker.encode_signal_event(&self.drawn, self.draws);
        let trace = trace.cloned();
        on_gpu_done(marker, self.gpu_free.clone(), move |free, done| {
            if let Some(trace) = &trace {
                let mut t = trace.lock().unwrap();
                let ms = ((done - t.render_submitted.max(free)) * 1e3).max(0.);
                t.render_gpu_ms = Some(t.render_gpu_pieces_ms + ms);
            }
        });
        marker.commit();
        self.draws
    }
    /// Notes in `trace` the GPU time of each piece of a frame the renderer
    /// submits in several: the GPU is drawing the first long before the
    /// frame's last submission.
    fn time_pieces(&self, trace: &Arc<std::sync::Mutex<Trace>>) -> pm_render::slices::OnPiece {
        let (queue, gpu_free, trace) = (self.queue.clone(), self.gpu_free.clone(), trace.clone());
        Box::new(move |took| {
            let submitted = now() - took.as_secs_f64();
            let marker = queue.new_command_buffer();
            let trace = trace.clone();
            on_gpu_done(marker, gpu_free.clone(), move |free, done| {
                trace.lock().unwrap().render_gpu_pieces_ms +=
                    ((done - submitted.max(free)) * 1e3).max(0.);
            });
            marker.commit();
        })
    }
    #[cfg(test)]
    pub(crate) fn invalidate_submission(&self, submission: &mut Submission) {
        assert!(submission.drawable.is_none());
        // The queue records just one blit with an unretained reference.
        // Releasing its buffer before commit gives a real Invalid Resource
        // completion, without executing a faulting shader.
        submission.command = objc2::rc::autoreleasepool(|_| {
            let command = self
                .present_queue
                .new_command_buffer_with_unretained_references();
            let buffer = self.metal.new_buffer(4096, metal::MTLResourceOptions::StorageModePrivate);
            let blit = command.new_blit_command_encoder();
            blit.fill_buffer(&buffer, metal::NSRange::new(0, 4096), 0);
            blit.end_encoding();
            command.to_owned()
        });
    }

    /// Native text grids spend only the allowance already granted to this
    /// renderer, and give way under pressure just like the other previews.
    pub(crate) fn text_grid_scale(&self, scene: &Scene, output: &Output) -> Option<f64> {
        (crate::memory::pressure() == crate::memory::Pressure::Normal)
            .then(|| FrameSpec::text_grid_scale(scene, output, self.memory_client.grant()))
            .flatten()
    }
    /// How many playing frames of `spec`'s size may wait finished in the
    /// output cache beside the one on screen: none when memory is short.
    pub(crate) fn frames_ahead(&self, spec: &FrameSpec) -> usize {
        let most = playing_ahead(self.playing_frame, crate::memory::pressure());
        let size = spec.render_size();
        most.min(self.output_capacity(size, true, self.ahead_room()) - 1)
    }
    /// What frames waiting their turn may take past the cache's own bytes,
    /// out of what playback gets beside the grant: a 4K frame is 63 MiB, and
    /// one of them waiting does not cover a scene cut in.
    fn ahead_room(&self) -> u64 {
        if playing_ahead(self.playing_frame, crate::memory::pressure()) == 0 {
            return 0;
        }
        self.budgeted_spare / 3
    }
    /// Lets go of the oldest cached frame that is not waiting for its turn.
    fn drop_shown(&mut self) -> bool {
        let shown = self.cache.iter().position(|c| !c.ahead);
        shown.and_then(|at| self.cache.remove(at)).is_some()
    }
    /// How many output surfaces of `size` the cache holds, with `room` for
    /// frames ahead.
    fn output_capacity(&self, size: Size, playing: bool, room: u64) -> usize {
        let bytes = u64::from(size.width) * u64::from(size.height) * 8;
        // PM_FIX_OUT_HALF: the output frame cache keeps within half the
        // engine's grant, leaving the rest to decode and conversion.
        let limit = if pm_media::decode::diag::knob("PM_FIX_OUT_HALF") == Some(1)
            || pm_media::decode::diag::video2()
            || pm_media::decode::diag::knob("PM_SCRUB_EXTRA_MIB").is_some_and(|m| m > 0)
            || pm_media::decode::diag::knob("PM_FIX_SHARES") == Some(1)
        {
            FRAME_CACHE_BYTES.min(self.memory_client.grant() / 2)
        } else {
            FRAME_CACHE_BYTES
        };
        // A linear playback run needs its current and upcoming surfaces,
        // not a long cache of frames it has already passed. Returning those
        // bytes lets the same grant retain the live video working set.
        let most = if playing {
            let ahead = playing_ahead(self.playing_frame, crate::memory::pressure());
            (ahead as u64 + 1).clamp(3, CACHED_OUTPUT_FRAMES)
        } else {
            CACHED_OUTPUT_FRAMES
        };
        ((limit + room) / bytes.max(1)).clamp(1, most) as usize
    }
    /// A pooled surface of `size` for a frame the cache will hold, making
    /// room in the cache first.
    fn cache_surface(&mut self, size: Size) -> Result<Arc<ExportedSurface>> {
        self.cache_surface_for(size, false)
    }
    fn cache_surface_for(&mut self, size: Size, playing: bool) -> Result<Arc<ExportedSurface>> {
        // Keep the long output queue only for a loop that can fit in it.
        // Linear playback gives those bytes back to working targets and
        // video decode as the playhead moves through the composition.
        let linear = playing && (!self.keep_playback_loop || self.renderer.reads_video());
        let mut capacity = self.output_capacity(size, linear, 0);
        if playing {
            // The room for frames ahead is for those waiting, this one and
            // the one on screen, not for frames already shown.
            let waiting = self.cache.iter().filter(|c| c.ahead).count();
            let most = self.output_capacity(size, true, self.ahead_room());
            capacity = capacity.max(most.min(waiting + 2));
        }
        while self.cache.len() >= capacity {
            if !self.drop_shown() {
                self.cache.pop_front();
            }
        }
        self.pool
            .retain(|s| s.size == size || Arc::strong_count(s) > 1);
        // Back to the bound once frames that took surfaces past it land.
        while self.pool.len() > POOL_BOUND {
            let Some(free) = self.pool.iter().position(|s| Arc::strong_count(s) == 1) else {
                break;
            };
            self.pool.remove(free);
        }
        // Reclaim free surplus when a paused cache becomes a playing pool.
        // In-flight references are kept and return on subsequent frames.
        while self.pool.iter().filter(|s| s.size == size).count() > capacity {
            let Some(free) = self
                .pool
                .iter()
                .position(|s| s.size == size && Arc::strong_count(s) == 1)
            else {
                break;
            };
            self.pool.remove(free);
        }
        // The half-grant bound covers the output surfaces in flight too,
        // including frames with stand-ins (which never enter `self.cache`).
        // Keeping a full cache beside those surfaces starved video decode
        // at large preview sizes and reopened its decoder on every frame.
        while self.pool.iter().filter(|s| s.size == size).count() >= capacity
            && !self
                .pool
                .iter()
                .any(|s| s.size == size && Arc::strong_count(s) == 1)
        {
            if !self.drop_shown() {
                // Only pinned surfaces and frames waiting for their turn
                // remain. A frame in flight cannot be reclaimed; the
                // existing eleven-surface bound still applies.
                break;
            }
        }
        // The bound counts every size, so at the bound with none of this
        // size free, cached frames of any size go, oldest first: a paused
        // viewer's large pictures held a scrub's small surfaces out of the
        // pool, every frame, until playback emptied the cache (PM-444).
        while self.pool.len() >= POOL_BOUND
            && !self
                .pool
                .iter()
                .any(|s| s.size == size && Arc::strong_count(s) == 1)
            && self.cache.pop_front().is_some()
        {
            self.pool
                .retain(|s| s.size == size || Arc::strong_count(s) > 1);
        }
        let free_of = |pool: &[Arc<ExportedSurface>]| {
            pool.iter()
                .find(|s| s.size == size && Arc::strong_count(s) == 1)
                .cloned()
        };
        // Still none: what is not on screen goes too, the frame read ahead
        // from disk and a settled picture not yet shown (both are made
        // again when wanted), and free surfaces of other sizes.
        if free_of(&self.pool).is_none() && self.pool.len() >= POOL_BOUND {
            self.disk_next = None;
            self.settled = None;
            self.pool
                .retain(|s| s.size == size || Arc::strong_count(s) > 1);
        }
        Ok(match free_of(&self.pool) {
            Some(s) => s,
            None => {
                // Every surface is held by frames on screen or in flight.
                // The frame still gets one, past the bound: a viewer that
                // stops while the playhead runs is worse than a surface more
                // for a moment, and the pool comes back to the bound as those
                // frames land (free ones above it go first, above).
                // Twice the bound held is a leak, not frames in flight.
                anyhow::ensure!(
                    self.pool.len() < 2 * POOL_BOUND,
                    "bounded source pool exhausted ({})",
                    self.pool_holders()
                );
                if self.pool.len() >= POOL_BOUND {
                    eprintln!("viewer surfaces past their bound ({})", self.pool_holders());
                }
                let s = Arc::new(ExportedSurface::create(
                    &self.gpu.device,
                    &SurfaceRequest {
                        size,
                        format: SurfaceFormat::Rgba16Float,
                    },
                )?);
                self.pool.push(s.clone());
                s
            }
        })
    }
    /// Who holds the pool's surfaces, for the line that says it went past
    /// its bound:
    /// cached, shown, settled, read ahead, and elsewhere (frames in flight,
    /// a viewer's report of the frame it presented).
    fn pool_holders(&self) -> String {
        let held_by = |s: &Arc<ExportedSurface>| {
            if self.cache.iter().any(|c| Arc::ptr_eq(&c.surface, s)) {
                0
            } else if self.showing.iter().any(|(_, c)| Arc::ptr_eq(&c.surface, s)) {
                1
            } else if self.settled.as_ref().is_some_and(|c| Arc::ptr_eq(&c.surface, s)) {
                2
            } else if self.disk_next.as_ref().is_some_and(|d| Arc::ptr_eq(&d.surface, s)) {
                3
            } else {
                4
            }
        };
        let mut counts = [0; 5];
        for s in &self.pool {
            counts[held_by(s)] += 1;
        }
        let sizes = self.pool.iter().fold(Vec::<(Size, usize)>::new(), |mut v, s| {
            match v.iter_mut().find(|(size, _)| *size == s.size) {
                Some((_, n)) => *n += 1,
                None => v.push((s.size, 1)),
            }
            v
        });
        let sizes: Vec<String> = sizes
            .iter()
            .map(|(s, n)| format!("{n} at {}×{}", s.width, s.height))
            .collect();
        format!(
            "{} cached, {} shown, {} settled, {} read ahead, {} elsewhere; {}",
            counts[0],
            counts[1],
            counts[2],
            counts[3],
            counts[4],
            sizes.join(", ")
        )
    }
    /// Asks for a paused viewer's settled picture (`spec`: the final
    /// picture of its time, [`FrameSpec::final_picture`]): drawn off this
    /// thread by [`crate::settle`], in slices `gate` admits, into a surface
    /// of this engine. [`Engine::take_settled`] hands it over when it is
    /// done; the [`Engine::frame`] of `spec` then presents it.
    pub(crate) fn settle(
        &mut self,
        scene: &Scene,
        spec: FrameSpec,
        gate: pm_render::slices::Gate,
    ) -> Result<Asked> {
        self.sync_fonts();
        self.sync_hdr(scene);
        let size = spec.size_in(scene);
        let key = self.cache_key(scene, &spec, size);
        let of = |c: &CachedFrame| c.key == key && c.composition == scene.comp;
        if self.settled.as_ref().is_some_and(of)
            || self.showing.iter().any(|(_, c)| of(c))
            || (self.cache_enabled && self.cache.iter().any(of))
        {
            return Ok(Asked::Ready);
        }
        if self.settler.is_none() {
            self.settler = Some(crate::settle::Settler::spawn(
                &self.gpu,
                self.renderer.effects().sibling(),
                self.waker.clone(),
                self.settle_budget,
            )?);
        }
        if self.settler.as_ref().is_some_and(|settler| settler.busy()) {
            return Ok(Asked::Busy);
        }
        // One that panicked is made again ([`crate::settle::Settler::dead`]).
        if self.settler.as_ref().is_some_and(|settler| settler.dead()) {
            self.settler = Some(crate::settle::Settler::spawn(
                &self.gpu,
                self.renderer.effects().sibling(),
                self.waker.clone(),
                self.settle_budget,
            )?);
        }
        let mut request = spec.request(scene)?;
        request.output_tone = self.output_tone;
        request.focus_group = (!spec.exact).then(|| self.focus_group.clone()).flatten();
        request.point_edit_layer = (!spec.exact).then(|| self.point_edit_layer.clone()).flatten();
        let surface = self.cache_surface(size)?;
        let job = crate::settle::Job {
            key,
            scene: scene.clone(),
            spec,
            request,
            surface,
            resources: self.resources.clone(),
            compat: self.compat_document.clone(),
            fonts: self.settle_fonts.clone(),
            gate,
        };
        self.settler.as_ref().expect("made above").draw(job);
        Ok(Asked::Started)
    }
    /// The settled picture that finished since the last call, if one did.
    /// One that is the exact picture of the current state (the media as
    /// they were last looked at, the view's tone, the fonts and the
    /// contributed definitions now) is kept for the frame of its key; one
    /// of a state that moved while it was drawn (after its last look, even
    /// during its last GPU work) is not kept anywhere.
    ///
    /// `now`: the asking viewer's mastering view and resources as they are
    /// now (`None`: it is gone). This engine's own are whichever viewer's it
    /// drew last.
    pub(crate) fn take_settled(
        &mut self,
        now: Option<(crate::color::Mastering, u64)>,
    ) -> Option<(crate::settle::Timing, Settled)> {
        use crate::settle::Outcome;
        let done = self.settler.as_ref()?.take()?;
        let current = matches!(done.outcome, Outcome::Drawn { .. })
            && now.is_some_and(|now| self.is_current(&done, now));
        let end = match done.outcome {
            Outcome::Drawn { failures, exact } => {
                if let Some(error) = self.failed.lock().unwrap().take() {
                    Settled::Failed(anyhow!("The GPU refused this frame: {error}"))
                } else if exact && current && self.reads_observed(&done.scene, &done.reads) {
                    let is_whole = done.key.crop.is_none()
                        || composition_size(&done.scene) == Some(done.surface.size);
                    self.settled = Some(CachedFrame {
                        key: done.key,
                        composition: done.scene.comp.clone(),
                        surface: done.surface,
                        failures: failures.into(),
                        whole: is_whole,
                        ahead: false,
                        drawn: None,
                    });
                    Settled::Kept
                } else {
                    Settled::Unkept
                }
            }
            Outcome::GaveWay => Settled::GaveWay,
            Outcome::Pending(needs) => Settled::Pending(needs),
            Outcome::Failed(error) => Settled::Failed(error),
        };
        Some((done.timing, end))
    }
    /// Whether a finished settled picture is of the state now: the view's
    /// tone as its mastering makes it now, the fonts the broker has now
    /// (and the ones it was drawn with), the contributed definitions.
    fn is_current(
        &mut self,
        done: &crate::settle::Settled,
        (mastering, resources): (crate::color::Mastering, u64),
    ) -> bool {
        // A font activated while it was drawn is seen here, not only with
        // the next frame: the picture never outlives the fonts it is of.
        self.sync_fonts();
        let tone = self
            .hdr_view(&done.scene)
            .and_then(|view| view.tone(mastering));
        done.key.tone == tone_id(tone)
            && done.key.fonts == self.font_generation
            && done.fonts == done.key.fonts
            && done.key.resources == resources
    }
    /// A settled picture handed over that is not its viewer's picture any
    /// more: kept beside the drawn frames, for when the viewer is back at
    /// its time.
    pub(crate) fn shelve_settled(&mut self) {
        if let Some(kept) = self.settled.take().filter(|_| self.cache_enabled) {
            self.cache.retain(|c| c.key != kept.key);
            self.cache.push_back(kept);
        }
    }
    /// [`Engine::frame`] for a caller with no worker loop (the windowless
    /// renderer, tests): a settled picture is asked for and waited for
    /// here, then presented.
    pub fn frame_settled(
        &mut self,
        scene: &Scene,
        spec: FrameSpec,
        layer: Option<&metal::MetalLayer>,
        overlays: &crate::OverlayGeometry,
        capture: bool,
        trace: Arc<std::sync::Mutex<Trace>>,
    ) -> Result<Option<Submission>> {
        match self.frame(scene, spec, layer, overlays, capture, trace.clone()) {
            Err(error) if error.is::<SettledPending>() => {
                self.settle_now(scene, spec, || false)?;
                self.frame(scene, spec, layer, overlays, capture, trace)
            }
            other => other,
        }
    }
    /// The settled picture of `spec`, asked for and waited for. False: it
    /// gave way (`stop`), or could not be kept.
    pub(crate) fn settle_now(
        &mut self,
        scene: &Scene,
        spec: FrameSpec,
        stop: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Result<bool> {
        let gate: pm_render::slices::Gate = Arc::new(move |_| stop());
        loop {
            let ours = match self.settle(scene, spec, gate.clone())? {
                Asked::Ready => return Ok(true),
                Asked::Started => true,
                // Another picture is being drawn: its end is not this
                // one's answer; this one is asked again after it.
                Asked::Busy => false,
            };
            let (_, end) = loop {
                let now = (self.mastering, self.resources.generation);
                if let Some(done) = self.take_settled(Some(now)) {
                    break done;
                }
                std::thread::sleep(Duration::from_millis(1));
            };
            if !ours {
                continue;
            }
            match end {
                Settled::Kept => return Ok(true),
                Settled::GaveWay | Settled::Unkept => return Ok(false),
                Settled::Pending(needs) => bail!("waiting for {} override layers", needs.len()),
                Settled::Failed(error) => return Err(error),
            }
        }
    }
    /// The raster override answers a frame at `time` would need and that
    /// are not answered yet, from its plan alone (playback's look-ahead).
    pub fn compat_needs(&mut self, scene: &Scene, time: Ticks, spec: FrameSpec) -> Vec<CompatNeed> {
        if self.compat_document.is_none() {
            return Vec::new();
        }
        let Ok(request) = spec.request(scene) else {
            return Vec::new();
        };
        self.renderer
            .compat_missing(
                &scene.doc,
                &scene.comp,
                time,
                &request,
                scene.media.as_ref(),
            )
            .unwrap_or_default()
    }
}
/// Viewer requests tagged with their document edition for test isolation.
#[cfg(test)]
pub(crate) static SAMPLED: std::sync::Mutex<
    Vec<(u64, bool, Moment, f64, pm_render::sampling::Sampling)>,
> = std::sync::Mutex::new(Vec::new());
/// Every viewer request's (exact, moment, media files), for tests.
#[cfg(test)]
pub(crate) static MEDIA_SAMPLED: std::sync::Mutex<
    Vec<(bool, Moment, Arc<pm_export::render::MediaPaths>)>,
> = std::sync::Mutex::new(Vec::new());
/// Delays every completion handler (tests: Metal's completion queue running
/// late under load).
#[cfg(test)]
pub(crate) static LATE_COMPLETION_MS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

/// FNV-1a over a picture's size and its stored bytes (RGBA half floats).
pub fn picture_hash(width: u32, height: u32, bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for b in width
        .to_le_bytes()
        .iter()
        .chain(&height.to_le_bytes())
        .chain(bytes)
    {
        hash = (hash ^ u64::from(*b)).wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

impl Submission {
    pub fn pixels(&self) -> Vec<[f64; 3]> {
        let b = self.readback.as_ref().unwrap();
        let values = unsafe {
            std::slice::from_raw_parts(
                b.contents().cast::<u16>(),
                self.width as usize * self.height as usize * 4,
            )
        };
        values
            .chunks_exact(4)
            .map(|p| [p[0], p[1], p[2]].map(|v| half::f16::from_bits(v).to_f64()))
            .collect()
    }
    /// A hash of the picture read back, as stored (half floats, alpha
    /// included) with its size: equal hashes are equal pictures.
    pub fn picture_hash(&self) -> u64 {
        let b = self.readback.as_ref().unwrap();
        let bytes = unsafe {
            std::slice::from_raw_parts(
                b.contents().cast::<u8>(),
                self.width as usize * self.height as usize * 8,
            )
        };
        picture_hash(self.width, self.height, bytes)
    }
    pub fn commit(&self) {
        self.submit(None);
    }
    pub fn submit(&self, due: Option<f64>) {
        // Metal's present convenience methods may create autoreleased helpers.
        // Drain these every frame as well as the encoding pool above.
        self.submit_notifying(due, None);
    }
    pub fn submit_notifying(&self, due: Option<f64>, wake: Option<Arc<dyn Fn() + Send + Sync>>) {
        self.submit_synced(due, wake, false);
    }
    /// Commits the frame. With `synced`, its drawable is not presented by
    /// the commit: the caller then calls [`Self::present_synced`]. The two
    /// are separate so that the viewer can commit under its state lock and
    /// wait for the GPU outside it.
    pub fn submit_synced(
        &self,
        due: Option<f64>,
        wake: Option<Arc<dyn Fn() + Send + Sync>>,
        synced: bool,
    ) {
        objc2::rc::autoreleasepool(|_| self.submit_inner(due, wake, synced));
    }
    /// Presents a frame committed with `synced`: `sync` runs inside the Core
    /// Animation transaction that presents the drawable
    /// (`presentsWithTransaction`), once the GPU work is scheduled: layer
    /// changes it makes show in the same display frame as the picture.
    /// Waits for the GPU: never call it holding a lock the main thread takes.
    pub fn present_synced(&self, sync: impl FnOnce()) {
        let Some(drawable) = &self.drawable else {
            return;
        };
        objc2::rc::autoreleasepool(|_| {
            // Core Animation holds the whole transaction until the picture's
            // GPU work is done, then shows it all in one display frame.
            self.command.wait_until_scheduled();
            objc2_quartz_core::CATransaction::begin();
            objc2_quartz_core::CATransaction::setDisableActions(true);
            sync();
            drawable.present();
            objc2_quartz_core::CATransaction::commit();
            // This thread has no run loop: the implicit transaction a layer
            // change opened here would hold the one above until it ends.
            objc2_quartz_core::CATransaction::flush();
        });
    }
    fn submit_inner(
        &self,
        due: Option<f64>,
        wake: Option<Arc<dyn Fn() + Send + Sync>>,
        synced: bool,
    ) {
        let synced = synced && self.drawable.is_some();
        if let Some(drawable) = &self.drawable {
            presents_with_transaction(drawable, synced);
            self.trace.lock().unwrap().present_requested = now();
            let t = self.trace.clone();
            let displayed = wake.clone();
            drawable.add_presented_handler(
                &block::ConcreteBlock::new(move |d: &metal::DrawableRef| {
                    let mut t = t.lock().unwrap();
                    t.display = Some(d.presented_time());
                    t.display_callback = now();
                    drop(t);
                    if let Some(wake) = &displayed {
                        wake();
                    }
                })
                .copy(),
            );
            if synced {
                // Presented by `present_synced`, in the transaction.
            } else if let Some(due) = due {
                unsafe {
                    use objc2::{msg_send, runtime::AnyObject};
                    let _: () = msg_send![self.command.as_ptr() as *mut AnyObject,
                        presentDrawable:drawable.as_ptr() as *mut AnyObject,atTime:due];
                }
            } else {
                self.command.present_drawable(drawable);
            }
        }
        let t = self.trace.clone();
        self.command.add_scheduled_handler(
            &block::ConcreteBlock::new(move |_: &metal::CommandBufferRef| {
                t.lock().unwrap().scheduled = now();
            })
            .copy(),
        );
        let t = self.trace.clone();
        let lease = self.surface.clone();
        #[cfg(test)]
        let before_completed = self.before_completed.clone();
        self.command.add_completed_handler(
            &block::ConcreteBlock::new(move |b: &metal::CommandBufferRef| {
                let _keep_until_complete = &lease;
                #[cfg(test)]
                if let Some(hook) = &before_completed {
                    hook(b.status());
                }
                #[cfg(test)]
                std::thread::sleep(std::time::Duration::from_millis(
                    LATE_COMPLETION_MS.load(std::sync::atomic::Ordering::Relaxed),
                ));
                let mut t = t.lock().unwrap();
                t.gpu_start = gpu_time(b, true);
                t.gpu_done = gpu_time(b, false);
                t.completed = now();
                t.gpu_ok = b.status() == metal::MTLCommandBufferStatus::Completed;
                drop(t);
                if let Some(wake) = &wake {
                    wake();
                }
            })
            .copy(),
        );
        self.trace.lock().unwrap().commit = now();
        self.command.commit();
    }
    pub fn complete(&self) -> Result<()> {
        self.command.wait_until_completed();
        if self.command.status() != metal::MTLCommandBufferStatus::Completed {
            bail!("Metal consumer failed: {:?}", self.command.status());
        }
        Ok(())
    }
}
impl Drop for Engine {
    fn drop(&mut self) {
        self.gpu.wait_idle();
    }
}

/// The drawable's layer presents in a Core Animation transaction (`on`) or
/// by itself. Changed only when it differs: playing frames go by themselves.
fn presents_with_transaction(drawable: &metal::MetalDrawableRef, on: bool) {
    unsafe {
        use objc2::{msg_send, runtime::AnyObject};
        let layer: *mut AnyObject = msg_send![drawable.as_ptr() as *mut AnyObject, layer];
        if layer.is_null() {
            return;
        }
        let current: bool = msg_send![layer, presentsWithTransaction];
        if current != on {
            let _: () = msg_send![layer, setPresentsWithTransaction: on];
        }
    }
}

fn gpu_time(b: &metal::CommandBufferRef, start: bool) -> f64 {
    unsafe {
        use objc2::{msg_send, runtime::AnyObject};
        let p = b.as_ptr() as *mut AnyObject;
        if start {
            msg_send![p, GPUStartTime]
        } else {
            msg_send![p, GPUEndTime]
        }
    }
}

#[cfg(test)]
mod sampling_tests {
    use super::*;
    use pm_render::sampling::Sampling;

    #[test]
    fn only_reduced_drag_frames_take_the_playback_resampler() {
        let output = Output {
            width: 64,
            height: 36,
            display: 0,
            headroom: 1.,
            crop: None,
        };
        let spec = |moment, scale| FrameSpec {
            moment,
            scale,
            exact: false,
            ..FrameSpec::exact(Ticks::new(0).unwrap(), output)
        };
        assert_eq!(spec(Moment::Playing, 1.).sampling(), Sampling::Final);
        assert_eq!(spec(Moment::Playing, 0.5).sampling(), Sampling::Final);
        assert_eq!(spec(Moment::Scrub, 0.5).sampling(), Sampling::Playback);
        assert_eq!(spec(Moment::Scrub, 1.).sampling(), Sampling::Final);
        assert_eq!(spec(Moment::Paused, 0.5).sampling(), Sampling::Final);
        assert_eq!(spec(Moment::Paused, 1.).sampling(), Sampling::Final);
        // A capture during a reduced drag reads the final picture.
        let capture = FrameSpec {
            exact: true,
            ..spec(Moment::Scrub, 0.5)
        };
        assert_eq!(capture.sampling(), Sampling::Final);
        // Only playing frames read an image sequence's next files ahead.
        assert!(spec(Moment::Playing, 1.).read_ahead());
        assert!(!spec(Moment::Scrub, 0.5).read_ahead());
        assert!(!spec(Moment::Paused, 1.).read_ahead());
        assert!(!capture.read_ahead());
    }
}

#[cfg(test)]
mod lifetime_tests {
    use super::*;
    /// A font installed or removed is the generation the disk render
    /// cache observes at once, before any frame renders with it.
    #[test]
    fn the_font_generation_follows_the_broker_before_a_frame() {
        let mut engine = Engine::new(Gpu::new("font-generation-test").unwrap()).unwrap();
        let broker = pm_text::host::FontBroker::new();
        broker.set_generation(1);
        engine.set_fonts(pm_render::text::host::RenderFonts::new(broker.clone()));
        assert_eq!(engine.font_generation(), Some(1));
        broker.set_generation(2);
        assert_eq!(engine.font_generation(), Some(2));
    }
    /// A settled picture whose render met a font failure is not kept
    /// (fonts are installed afresh), and the next one is.
    #[test]
    fn a_settled_picture_that_met_a_font_failure_is_not_kept() {
        let mut engine = Engine::new(Gpu::new("refine-fonts-test").unwrap()).unwrap();
        let broker = pm_text::host::FontBroker::new();
        engine.set_fonts(pm_render::text::host::RenderFonts::new(broker));
        let scene = Scene {
            doc: Arc::new(pm_model::Document::new(
                Some(pm_model::canonical::canonical_project(
                    pm_model::json::parse(include_str!("../tests/fixtures/shapes.json")).unwrap(),
                )),
                1,
            )),
            comp: "Pshapes-primitives-root".into(),
            media: Default::default(),
            content: 1,
        };
        let spec = FrameSpec {
            scale: 4.,
            exact: false,
            ..FrameSpec::exact(
                Ticks::from_whole_seconds(1),
                Output {
                    width: 160,
                    height: 90,
                    display: 0,
                    headroom: 1.,
                    crop: None,
                },
            )
        };
        // The settling renderer's own fonts (the same broker).
        engine
            .settle_fonts
            .as_ref()
            .unwrap()
            .health
            .fail("the font host went away".into());
        assert!(!engine.settle_now(&scene, spec, || false).unwrap());
        assert!(engine.settled.is_none() && engine.cache.is_empty());
        assert!(engine.settle_now(&scene, spec, || false).unwrap());
        assert!(engine.settled.is_some());
    }
    #[test]
    fn a_heavy_frame_can_give_way_after_planning() {
        use std::sync::{Mutex, atomic::{AtomicU64, Ordering}};

        let mut project = pm_model::json::parse(include_str!("../tests/fixtures/shapes.json")).unwrap();
        let layers = project.as_object_mut().unwrap().get_mut("layers").unwrap();
        let layers = layers.as_array_mut().unwrap();
        let template = layers[0].clone();
        *layers = (0..256).map(|i| {
            let mut layer = template.clone();
            layer.as_object_mut().unwrap().insert(
                "id", pm_model::Value::String(format!("layer-{i}").into()),
            );
            layer
        }).collect();
        let scene = Scene {
            doc: Arc::new(pm_model::Document::new(
                Some(pm_model::canonical::canonical_project(project)), 1,
            )),
            comp: "Pshapes-primitives-root".into(),
            media: Default::default(),
            content: 1,
        };
        let mut engine = Engine::new(Gpu::new("draw-boundary-cancel").unwrap()).unwrap();
        let spec = FrameSpec {
            exact: false,
            moment: Moment::Scrub,
            ..FrameSpec::exact(Ticks::ZERO, Output {
                width: 64, height: 64, display: 0, headroom: 1., crop: None,
            })
        };
        let generation = Arc::new(AtomicU64::new(0));
        engine.set_frame_interrupt(&scene, Some((generation.clone(), 0)));
        let inject_input = generation.clone();
        engine.renderer.slices_mut().expect("large frames draw in slices").set_gate(
            Arc::new(move |_| {
                inject_input.store(1, Ordering::Release);
                true
            }),
        );
        let draw = |engine: &mut Engine| {
            engine.frame(
                &scene, spec, None, &Default::default(), false,
                Arc::new(Mutex::new(Trace::default())),
            )
        };
        assert!(matches!(
            draw(&mut engine).err().and_then(|e| e.downcast::<RenderError>().ok()),
            Some(RenderError::Abandoned)
        ));
        assert_eq!(generation.load(Ordering::Acquire), 1);
        engine.set_frame_interrupt(&scene, Some((generation, 1)));
        let frame = draw(&mut engine).unwrap().unwrap();
        frame.commit();
        frame.complete().unwrap();
    }

    /// A drag's frames (a new revision each step) keep the effects the
    /// document registered (re-registering them cost 100 ms a step on a
    /// project with many contributed effects); the frame after release, a
    /// paused one, registers them again.
    #[test]
    fn drag_frames_keep_the_documents_registered_effects() {
        let mut engine = Engine::new(Gpu::new("drag-effects-test").unwrap()).unwrap();
        let at = |revision: u64| Scene {
            doc: Arc::new(pm_model::Document::new(
                Some(pm_model::canonical::canonical_project(
                    pm_model::json::parse(include_str!("../tests/fixtures/shapes.json")).unwrap(),
                )),
                revision,
            )),
            comp: "Pshapes-primitives-root".into(),
            media: Default::default(),
            content: 1,
        };
        let t = Ticks::from_whole_seconds(1);
        engine.sync_studio(&at(1), t).unwrap();
        assert_eq!(engine.effects_registered, 1);
        engine.drag_frame = true;
        for revision in 2..5 {
            engine.sync_studio(&at(revision), t).unwrap();
        }
        assert_eq!(engine.effects_registered, 1, "drag steps keep them");
        engine.drag_frame = false;
        engine.sync_studio(&at(5), t).unwrap();
        assert_eq!(engine.effects_registered, 2, "the release registers again");
        // Closing a document takes its effects out of the renderer: opened
        // again as it was, it would draw without them.
        engine.release_project_memory();
        engine.sync_studio(&at(5), t).unwrap();
        assert_eq!(engine.effects_registered, 3, "so does opening it again");
    }
    /// The settling renderer's caches are held to its part of the engine's
    /// grant and counted with the engine's (its own decode service too); a
    /// trim request makes it let go of what it keeps between pictures.
    #[test]
    fn the_settling_renderer_is_held_to_its_part_of_the_grant() {
        let mut engine = Engine::new(Gpu::new("settle-grant-test").unwrap()).unwrap();
        let scene = Scene {
            doc: Arc::new(pm_model::Document::new(
                Some(pm_model::canonical::canonical_project(
                    pm_model::json::parse(include_str!("../tests/fixtures/shapes.json")).unwrap(),
                )),
                1,
            )),
            comp: "Pshapes-primitives-root".into(),
            media: Default::default(),
            content: 1,
        };
        let spec = FrameSpec {
            scale: 4.,
            exact: false,
            ..FrameSpec::exact(
                Ticks::from_whole_seconds(1),
                Output {
                    width: 160,
                    height: 90,
                    display: 0,
                    headroom: 1.,
                    crop: None,
                },
            )
        };
        assert!(engine.settle_now(&scene, spec, || false).unwrap());
        let held = |engine: &Engine| engine.settler_held().unwrap();
        // The grant moves with the engines that share it: no picture being
        // drawn gives way for that.
        engine.memory_client = crate::memory::Registration::alone(256 << 20);
        engine
            .memory_request
            .store(256 << 20, std::sync::atomic::Ordering::Release);
        engine.govern_memory();
        if engine.budgeted_pressure == crate::memory::Pressure::Normal {
            assert!(!engine.settler.as_ref().unwrap().gives_way());
        }
        // The grant as governed now: an eighth of what the output surfaces
        // leave goes to the settler, whose next turn takes it.
        engine
            .memory_request
            .store(0, std::sync::atomic::Ordering::Release);
        engine.govern_memory();
        assert!(engine.settler.as_ref().unwrap().gives_way());
        let share = engine.memory_client.grant();
        let surfaces = engine.memory_usage().surface_bytes;
        let expected = split_for_settling(share.saturating_sub(surfaces)).1;
        assert_eq!(engine.settle_budget, expected);
        let start = Instant::now();
        while held(&engine).budget != expected {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "{:?}",
                held(&engine)
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(held(&engine).peak > 0, "its working set was measured");
        // After the trim request it keeps nothing of the picture's work.
        let start = Instant::now();
        while held(&engine).target_pool + held(&engine).images + held(&engine).converted > 0 {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "{:?}",
                held(&engine)
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        // And the engine's count includes what it keeps.
        let usage = engine.memory_usage();
        let h = held(&engine);
        assert!(usage.text_bytes >= h.text && usage.decoder_bytes >= h.decoders);
    }
    /// A panic while a settled picture is drawn is caught: the picture
    /// fails with why (its viewer keeps the preview and says so), nothing
    /// waits for it forever, and the next settled picture is drawn by a
    /// settler made again.
    #[test]
    fn a_panic_while_settling_fails_that_picture_and_settling_goes_on() {
        let mut engine = Engine::new(Gpu::new("settle-panic-test").unwrap()).unwrap();
        let scene = |content| Scene {
            doc: Arc::new(pm_model::Document::new(
                Some(pm_model::canonical::canonical_project(
                    pm_model::json::parse(include_str!("../tests/fixtures/shapes.json")).unwrap(),
                )),
                1,
            )),
            comp: "Pshapes-primitives-root".into(),
            media: Default::default(),
            content,
        };
        let spec = FrameSpec {
            scale: 4.,
            exact: false,
            ..FrameSpec::exact(
                Ticks::from_whole_seconds(1),
                Output {
                    width: 160,
                    height: 90,
                    display: 0,
                    headroom: 1.,
                    crop: None,
                },
            )
        };
        // Nothing may wait for it forever.
        let answered = Arc::new(AtomicBool::new(false));
        let watch = answered.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(60));
            if !watch.load(std::sync::atomic::Ordering::Acquire) {
                eprintln!("waited a minute for a settled picture whose drawing panicked");
                std::process::abort();
            }
        });
        let why = engine
            .settle_now(&scene(crate::settle::PANICS), spec, || false)
            .expect_err("the picture fails")
            .to_string();
        answered.store(true, std::sync::atomic::Ordering::Release);
        assert!(why.contains("a settled picture panicked"), "{why}");
        assert!(engine.settled.is_none() && engine.cache.is_empty());
        assert!(engine.settle_now(&scene(2), spec, || false).unwrap());
        assert!(engine.settled.is_some());
    }
    #[test]
    fn delayed_metal_completion_retains_the_actual_source_texture() {
        let mut engine = Engine::new(Gpu::new("completion-lease-test").unwrap()).unwrap();
        let doc = pm_model::Document::new(
            Some(pm_model::canonical::canonical_project(
                pm_model::json::parse(include_str!("../tests/fixtures/shapes.json")).unwrap(),
            )),
            1,
        );
        let scene = Scene {
            doc: Arc::new(doc),
            comp: "C001".into(),
            media: Default::default(),
            content: 1,
        };
        // Use the fixture's real composition id, independent of its display name.
        let value = scene.doc.to_value().unwrap();
        let scene = Scene {
            comp: value
                .as_object()
                .unwrap()
                .get("compId")
                .unwrap()
                .as_str()
                .unwrap()
                .into(),
            ..scene
        };
        let spec = FrameSpec::exact(
            Ticks::ZERO,
            Output {
                width: 160,
                height: 90,
                display: 0,
                headroom: 1.,
                crop: None,
            },
        );
        let s = loop {
            match engine.frame(
                &scene,
                spec,
                None,
                &Default::default(),
                false,
                Arc::default(),
            ) {
                Err(e) if transient(&e) => std::thread::sleep(std::time::Duration::from_millis(5)),
                other => break other.unwrap().unwrap(),
            }
        };
        let event = engine.metal.new_shared_event();
        s.command.encode_wait_for_event(&event, 1);
        let weak = Arc::downgrade(&s.surface);
        s.commit();
        let command = s.command.clone();
        drop(s);
        engine.clear_cache();
        engine.pool.clear();
        assert!(
            weak.upgrade().is_some(),
            "GPU source released before completion"
        );
        assert_ne!(command.status(), metal::MTLCommandBufferStatus::Completed);
        event.set_signaled_value(1);
        command.wait_until_completed();
        assert_eq!(command.status(), metal::MTLCommandBufferStatus::Completed);
    }
    /// A settled picture, drawn off this thread in slices, is the frame a
    /// capture draws whole, pixel for pixel; one that gives way leaves
    /// nothing behind.
    #[test]
    fn a_settled_picture_is_the_whole_frame_and_gives_way() {
        let mut engine = Engine::new(Gpu::new("settle-slices-test").unwrap()).unwrap();
        let doc = pm_model::Document::new(
            Some(pm_model::canonical::canonical_project(
                pm_model::json::parse(include_str!("../tests/fixtures/shapes.json")).unwrap(),
            )),
            1,
        );
        let scene = Scene {
            doc: Arc::new(doc),
            comp: "Pshapes-primitives-root".into(),
            media: Default::default(),
            content: 1,
        };
        let output = Output {
            width: 160,
            height: 90,
            display: 0,
            headroom: 1.,
            crop: None,
        };
        let spec = FrameSpec {
            scale: 4.,
            exact: false,
            ..FrameSpec::exact(Ticks::from_whole_seconds(1), output)
        };
        let read = |engine: &Engine, surface: &ExportedSurface| {
            pm_gpu::readback::read_f32(&engine.gpu.device, &engine.gpu.queue, &surface.texture)
                .unwrap()
        };
        // Whole, as a capture draws it on this thread.
        let capture = FrameSpec {
            exact: true,
            ..spec
        };
        let drawn = engine
            .frame(
                &scene,
                capture,
                None,
                &Default::default(),
                true,
                Arc::default(),
            )
            .unwrap()
            .unwrap();
        drawn.commit();
        drawn.complete().unwrap();
        let whole = read(&engine, &drawn.surface);
        // This thread never draws a settled picture itself.
        let refused = engine
            .frame(
                &scene,
                spec,
                None,
                &Default::default(),
                false,
                Arc::default(),
            )
            .err()
            .expect("a settled picture is not drawn on the worker");
        assert!(refused.is::<SettledPending>() && transient(&refused));
        // Its viewer asked for something newer: nothing is kept.
        assert!(!engine.settle_now(&scene, spec, || true).unwrap());
        assert!(engine.settled.is_none() && engine.cache.is_empty());
        // In slices: the same pixels, shown by the frame of its key.
        assert!(engine.settle_now(&scene, spec, || false).unwrap());
        let sliced = read(&engine, &engine.settled.as_ref().unwrap().surface.clone());
        assert_eq!(sliced.len(), 640 * 360 * 4);
        let worst = whole
            .iter()
            .zip(&sliced)
            .map(|(a, b)| (a - b).abs())
            .fold(0f32, f32::max);
        assert!(worst == 0., "the settled picture differs by {worst}");
        let shown = engine
            .frame(
                &scene,
                spec,
                None,
                &Default::default(),
                false,
                Arc::default(),
            )
            .unwrap()
            .unwrap();
        assert!(engine.settled.is_none() && engine.showing.len() == 1);
        assert!(Arc::ptr_eq(&shown.surface, &engine.showing[0].1.surface));
    }

    #[test]
    fn idle_upkeep_deadlines_replace_the_poll() {
        let ms = Duration::from_millis;
        // A frame was drawn: the idle release is due two seconds after it.
        assert_eq!(next_maintenance(false, ms(0), 0, 0), Some(ms(2000)));
        assert_eq!(next_maintenance(false, ms(1500), 0, 0), Some(ms(500)));
        // Overdue: at once (never a zero wait that spins).
        assert_eq!(next_maintenance(false, ms(2500), 0, 0), Some(ms(1)));
        // Released, nothing kept or borrowed: nothing is due.
        assert_eq!(next_maintenance(true, ms(9000), 0, 0), None);
        // A borrowed scrub allowance is looked at as often as before.
        assert_eq!(next_maintenance(true, ms(9000), 1 << 20, 0), Some(ms(250)));
        assert_eq!(next_maintenance(false, ms(100), 1 << 20, 0), Some(ms(250)));
        // Kept paused decoders: each second, only once released.
        assert_eq!(next_maintenance(true, ms(9000), 0, 2), Some(ms(1000)));
        assert_eq!(next_maintenance(false, ms(1900), 0, 2), Some(ms(100)));
        assert_eq!(next_maintenance(true, ms(9000), 1, 2), Some(ms(250)));
    }

    /// An engine says when its idle upkeep is next due.
    #[test]
    fn an_engine_schedules_its_idle_release() {
        let mut engine = Engine::new(Gpu::new("idle-deadline-test").unwrap()).unwrap();
        let due = engine.next_maintenance().expect("the idle release is due");
        assert!(due <= Duration::from_secs(2), "{due:?}");
        engine.release_idle_memory();
        assert!(engine.is_idle_released());
        assert_eq!(engine.next_maintenance(), None);
        engine.budgeted_extra = 1;
        assert_eq!(engine.next_maintenance(), Some(Duration::from_millis(250)));
        engine.budgeted_extra = 0;
    }

    /// The worker's loop takes one usage sample a pass: the one governing
    /// returns. It is the usage `memory_usage` measures after governing
    /// (the device's own allocation aside, which moves with Metal's
    /// deferred frees and is read again by the loop).
    #[test]
    fn govern_returns_the_usage_it_reports() {
        let mut engine = Engine::new(Gpu::new("govern-usage-test").unwrap()).unwrap();
        let scene = Scene {
            doc: Arc::new(pm_model::Document::new(
                Some(pm_model::canonical::canonical_project(
                    pm_model::json::parse(include_str!("../tests/fixtures/shapes.json")).unwrap(),
                )),
                1,
            )),
            comp: "Pshapes-primitives-root".into(),
            media: Default::default(),
            content: 1,
        };
        let spec = FrameSpec::exact(
            Ticks::from_whole_seconds(1),
            Output {
                width: 160,
                height: 90,
                display: 0,
                headroom: 1.,
                crop: None,
            },
        );
        let trace = Arc::new(std::sync::Mutex::new(Trace::default()));
        let submission = loop {
            if let Some(submission) = engine
                .frame(&scene, spec, None, &Default::default(), false, trace.clone())
                .unwrap()
            {
                break submission;
            }
        };
        submission.commit();
        submission.complete().unwrap();
        drop(submission);
        let without_device = |mut usage: crate::memory::CacheUsage| {
            usage.gpu_allocated_bytes = 0;
            usage
        };
        let governed = engine.govern_memory();
        // A frame drawn without a layer holds no presentation surface, and
        // other tests' engines can shrink the shared grant so governing
        // trims the vector cache: the target it made is what is always
        // counted.
        assert!(governed.targets_created > 0, "{governed:?}");
        assert_eq!(
            without_device(governed),
            without_device(engine.memory_usage())
        );
        // A lease request trims; the usage returned is the trimmed one.
        engine
            .memory_request
            .store(0, std::sync::atomic::Ordering::Release);
        let governed = engine.govern_memory();
        assert_eq!(
            without_device(governed),
            without_device(engine.memory_usage())
        );
        // Idle upkeep within two seconds of a frame lets nothing go.
        if engine.last_frame.elapsed() < Duration::from_secs(1) {
            assert_eq!(engine.maintain_memory(), Maintained::default());
        }
    }

    /// The frame cache holds viewer pictures only. A paused viewer frame at
    /// a scale is kept and served again at that scale; an exact read of the
    /// same time and scale (a capture, an export frame) is drawn from the
    /// originals every time, is never kept, and never takes or displaces
    /// the viewer picture that is.
    #[test]
    fn an_exact_frame_at_a_scale_is_drawn_each_time_beside_the_cached_viewer_frame() {
        let mut engine = Engine::new(Gpu::new("exact-scale-cache-test").unwrap()).unwrap();
        let doc = pm_model::Document::new(
            Some(pm_model::canonical::canonical_project(
                pm_model::json::parse(include_str!("../tests/fixtures/shapes.json")).unwrap(),
            )),
            1,
        );
        let scene = Scene {
            doc: Arc::new(doc),
            comp: "Pshapes-primitives-root".into(),
            media: Default::default(),
            content: 1,
        };
        let output = Output {
            width: 160,
            height: 90,
            display: 0,
            headroom: 1.,
            crop: None,
        };
        let exact = FrameSpec {
            scale: 4.,
            ..FrameSpec::exact(Ticks::from_whole_seconds(1), output)
        };
        let viewer = FrameSpec {
            exact: false,
            ..exact
        };
        // Draws `spec` and says whether the frame cache served it.
        let draw = |engine: &mut Engine, spec: FrameSpec| {
            let trace = Arc::new(std::sync::Mutex::new(Trace::default()));
            loop {
                if let Some(submission) = engine
                    .frame(
                        &scene,
                        spec,
                        None,
                        &Default::default(),
                        false,
                        trace.clone(),
                    )
                    .unwrap()
                {
                    submission.commit();
                    submission.complete().unwrap();
                    break;
                }
            }
            trace.lock().unwrap().cache_hit
        };
        // The viewer's picture at that scale is a settled one: drawn off
        // this thread, handed over and kept.
        assert!(engine.settle_now(&scene, viewer, || false).unwrap());
        assert!(draw(&mut engine, viewer), "the settled picture is shown");
        assert_eq!(engine.showing.len(), 1, "and kept at its scale");
        assert!(draw(&mut engine, viewer), "the same viewer frame is served");
        for read in 1..=2 {
            assert!(
                !draw(&mut engine, exact),
                "exact read {read} took a cached picture"
            );
            assert!(
                engine.cache.is_empty() && engine.showing.len() == 1,
                "exact read {read} was kept"
            );
        }
        assert!(
            draw(&mut engine, viewer),
            "the viewer frame is still served after the exact reads"
        );
        let another_time = FrameSpec {
            time: Ticks::from_whole_seconds(2),
            scale: 2.,
            ..exact
        };
        assert!(!draw(&mut engine, another_time));
        assert_eq!(
            engine.showing.len(),
            1,
            "offscreen read dropped the visible frame"
        );
        assert!(
            draw(&mut engine, viewer),
            "offscreen reads preserve the viewer"
        );
        // The idle timer and critical-pressure path share this purge. Keep
        // the displayed frame pinned until its replacement is handed over.
        let surface = engine.showing[0].1.surface.clone();
        let pixels =
            pm_gpu::readback::read_f32(&engine.gpu.device, &engine.gpu.queue, &surface.texture)
                .unwrap();
        engine.release_idle_memory();
        assert_eq!(
            engine.showing.len(),
            1,
            "idle purge dropped the visible frame"
        );
        assert!(Arc::ptr_eq(&surface, &engine.showing[0].1.surface));
        assert!(
            draw(&mut engine, viewer),
            "idle purge forced visible pixels to reload"
        );
        assert_eq!(
            pixels,
            pm_gpu::readback::read_f32(&engine.gpu.device, &engine.gpu.queue, &surface.texture,)
                .unwrap()
        );
        engine
            .memory_request
            .store(0, std::sync::atomic::Ordering::Release);
        engine.govern_memory();
        assert_eq!(
            engine.showing.len(),
            1,
            "budget trim dropped the visible frame"
        );
        assert!(Arc::ptr_eq(&surface, &engine.showing[0].1.surface));
        crate::memory::simulate_pressure(crate::memory::Pressure::Critical);
        engine.govern_memory();
        crate::memory::simulate_pressure(crate::memory::Pressure::Normal);
        assert!(
            Arc::ptr_eq(&surface, &engine.showing[0].1.surface),
            "critical pressure dropped the visible frame"
        );
        assert!(draw(&mut engine, viewer), "critical pressure forced a reload");
        let edited = Scene {
            doc: Arc::new(pm_model::Document::new(
                Some(pm_model::canonical::canonical_project(
                    pm_model::json::parse(include_str!("../tests/fixtures/shapes.json")).unwrap(),
                )),
                2,
            )),
            comp: scene.comp.clone(),
            media: scene.media.clone(),
            content: scene.content,
        };
        let pending = engine
            .frame(
                &edited,
                viewer,
                None,
                &Default::default(),
                false,
                Arc::default(),
            )
            .err()
            .expect("edited settled frame must wait for its replacement");
        assert!(pending.is::<SettledPending>());
        assert!(
            Arc::ptr_eq(&surface, &engine.showing[0].1.surface),
            "an edit discarded the picture before its replacement was ready"
        );
        assert!(engine.settle_now(&edited, viewer, || false).unwrap());
        let replacement = engine
            .frame(
                &edited,
                viewer,
                None,
                &Default::default(),
                false,
                Arc::default(),
            )
            .unwrap()
            .unwrap();
        replacement.commit();
        replacement.complete().unwrap();
        assert_eq!(engine.showing.len(), 1);
        assert!(!Arc::ptr_eq(&surface, &engine.showing[0].1.surface));
        let preview = FrameSpec {
            scale: 1.,
            ..viewer
        };
        let direct = engine
            .frame(
                &edited,
                preview,
                None,
                &Default::default(),
                false,
                Arc::default(),
            )
            .unwrap()
            .unwrap();
        direct.commit();
        direct.complete().unwrap();
        assert_eq!(engine.showing.len(), 1);
        assert!(Arc::ptr_eq(&direct.surface, &engine.showing[0].1.surface));
        engine.release_idle_memory();
        assert!(
            Arc::ptr_eq(&direct.surface, &engine.showing[0].1.surface),
            "a directly drawn preview must also survive idle purge"
        );
        engine.release_project_memory();
        assert!(
            engine.showing.is_empty(),
            "project close releases the presentation"
        );
    }

    #[test]
    fn only_a_traced_frame_counts_its_work() {
        let mut engine = Engine::new(Gpu::new("work-count-test").unwrap()).unwrap();
        let doc = pm_model::Document::new(
            Some(pm_model::canonical::canonical_project(
                pm_model::json::parse(include_str!("../tests/fixtures/shapes.json")).unwrap(),
            )),
            1,
        );
        let comp = doc
            .to_value()
            .unwrap()
            .as_object()
            .unwrap()
            .get("compId")
            .unwrap()
            .as_str()
            .unwrap()
            .to_owned();
        let scene = Scene {
            doc: Arc::new(doc),
            comp,
            media: Default::default(),
            content: 1,
        };
        let output = Output {
            width: 160,
            height: 90,
            display: 0,
            headroom: 1.,
            crop: None,
        };
        let mut draw = |at: i32, count_work: bool| {
            let trace = Arc::new(std::sync::Mutex::new(Trace {
                count_work,
                ..Default::default()
            }));
            let spec = FrameSpec::exact(Ticks::from_whole_seconds(at), output);
            loop {
                match engine.frame(
                    &scene,
                    spec,
                    None,
                    &Default::default(),
                    false,
                    trace.clone(),
                ) {
                    Err(e) if transient(&e) => {
                        std::thread::sleep(std::time::Duration::from_millis(5))
                    }
                    other => {
                        other.unwrap().unwrap().commit();
                        break;
                    }
                }
            }
            trace.lock().unwrap().work
        };
        assert_eq!(draw(0, false), pm_perf::Counters::default());
        assert!(draw(1, true).get(pm_perf::Counter::LayersPlanned) > 0);
    }
    #[test]
    fn a_contributed_effect_changes_rendered_pixels_through_its_snapshot() {
        use pm_protocol::definitions::{
            DefinitionFlags, DefinitionKind, DefinitionOrigin, DefinitionSnapshot, ParamSpec,
            WrappedGlsl,
        };
        let mut value: serde_json::Value =
            serde_json::from_str(include_str!("../tests/fixtures/shapes.json")).unwrap();
        value["layers"][0]["fx"] = serde_json::json!([{
            "id":"fx1","type":"synthetic.black","version":1,"on":true,
            "p":{"amount":{"v":1,"kf":[],"expr":null}}
        }]);
        let body = "o = vec4(0.0, 0.0, 0.0, src(v_uv).a * u_amount);";
        let source = format!(
            "#version 300 es\nprecision highp float;\nin vec2 v_uv;\nuniform sampler2D u_tex;\nout vec4 o;\nvec4 src(vec2 uv){{return texture(u_tex,uv);}}\nuniform float u_amount;\nvoid main(){{\n{body}\n}}\n"
        );
        let definition = DefinitionSnapshot {
            id: "synthetic.black".into(),
            kind: DefinitionKind::Effect,
            version: 0,
            origin: DefinitionOrigin::Local,
            renderer: None,
            glsl: Some(WrappedGlsl {
                body_line_offset: 8,
                body_utf16_len: body.len() as u32,
                body_utf8_len: body.len() as u32,
                source,
            }),
            params: vec![ParamSpec::Number {
                key: "amount".into(),
                default: 1.,
                min: 0.,
                max: 1.,
                step: None,
            }],
            flags: DefinitionFlags::default(),
        };
        let size = Size::new(160, 90);
        // Contributions reach the engine as the viewer's pinned resource snapshot.
        let draw = |gpu: &str, value: &serde_json::Value, definitions: Vec<DefinitionSnapshot>| {
            let parsed = pm_model::json::parse(&value.to_string()).unwrap();
            let comp = parsed.get("compId").unwrap().as_str().unwrap().to_owned();
            let scene = Scene {
                doc: Arc::new(pm_model::Document::new(
                    Some(pm_model::canonical::canonical_project(parsed)),
                    1,
                )),
                comp,
                media: Default::default(),
                content: 1,
            };
            let mut engine = Engine::new(Gpu::new(gpu).unwrap()).unwrap();
            engine.set_resources(Arc::new(crate::resources::ResourceSnapshot {
                definitions,
                ..Default::default()
            }));
            let pixels = engine.export(&scene, Ticks::ZERO, size).unwrap();
            (pixels, engine.definition_failure.take())
        };
        let mut plain: serde_json::Value = value.clone();
        plain["layers"][0]["fx"] = serde_json::json!([]);
        let (before, _) = draw("contributed-effect", &plain, vec![]);
        let (after, _) = draw("contributed-effect-after", &value, vec![definition.clone()]);
        assert_ne!(before, after, "the contributed program drew");
        // A broken contribution fails alone: unused it costs nothing, and the
        // valid one beside it still draws.
        let mut broken = definition.clone();
        broken.id = "synthetic.broken".into();
        broken.glsl.as_mut().unwrap().source = "not glsl".into();
        let mut invalid = definition.clone();
        invalid.id = "synthetic.invalid".into();
        invalid.params[0] = ParamSpec::Number {
            key: "Not A Key".into(),
            default: 1.,
            min: 2.,
            max: 1.,
            step: None,
        };
        let (unused, failure) = draw(
            "contributed-effect-broken",
            &plain,
            vec![broken.clone(), invalid.clone()],
        );
        assert_eq!(before, unused, "unused bad definitions change nothing");
        assert!(failure.is_some());
        let (beside, _) = draw(
            "contributed-effect-beside",
            &value,
            vec![broken, invalid, definition],
        );
        assert_eq!(
            after, beside,
            "a good definition is untouched beside a bad one"
        );
    }
    #[test]
    fn encoded_hdr_outputs_match_independent_f64_reference() {
        use crate::color::{self, Mastering};
        use pm_color::tonemap::{hlg_oetf, pq_eotf, pq_inverse_eotf};
        let mut engine = Engine::new(Gpu::new("mastering-reference").unwrap()).unwrap();
        let value = pm_model::json::parse(include_str!("../tests/fixtures/shapes.json")).unwrap();
        let comp = value.get("compId").unwrap().as_str().unwrap().to_owned();
        let scene = Scene {
            doc: Arc::new(pm_model::Document::new(
                Some(pm_model::canonical::canonical_project(value)),
                1,
            )),
            comp,
            media: Default::default(),
            content: 1,
        };
        let size = Size::new(160, 90);
        let reference = loop {
            match engine.export(&scene, Ticks::ZERO, size) {
                Err(e) if transient(&e) => std::thread::sleep(std::time::Duration::from_millis(5)),
                other => break other.unwrap(),
            }
        };
        for mode in [
            Mastering::Pq {
                source_peak: 1000.,
                target_peak: 203.,
            },
            Mastering::Pq {
                source_peak: 1000.,
                target_peak: 1000.,
            },
            Mastering::Hlg {
                source_peak: 1000.,
                target_peak: 1000.,
            },
        ] {
            engine.mastering = mode;
            let sub = engine
                .frame(
                    &scene,
                    FrameSpec::exact(
                        Ticks::ZERO,
                        Output {
                            width: 160,
                            height: 90,
                            display: 0,
                            headroom: 1.,
                            crop: None,
                        },
                    ),
                    None,
                    &Default::default(),
                    true,
                    Arc::default(),
                )
                .unwrap()
                .unwrap();
            sub.commit();
            sub.complete().unwrap();
            let u = mode.params().unwrap();
            let mut worst = 0_f64;
            for (actual, encoded) in sub.pixels().iter().zip(reference.chunks_exact(4)) {
                let a = encoded[3] as f64;
                if a < 0.999 {
                    continue;
                }
                let p = color::p3(encoded);
                let mut c = [
                    0.753833 * p[0] + 0.198597 * p[1] + 0.047570 * p[2],
                    0.045744 * p[0] + 0.941777 * p[1] + 0.012479 * p[2],
                    -0.001210 * p[0] + 0.017602 * p[1] + 0.983609 * p[2],
                ]
                .map(|v| v * 203.);
                if u[2] < u[1] {
                    c = c
                        .map(|n| pq_eotf(pm_color::tonemap::eetf(pq_inverse_eotf(n), u[1] as f64)));
                }
                let expected = if u[0] == 1. {
                    c.map(pq_inverse_eotf)
                } else {
                    let c = c.map(|v| (v / 1000.).max(0.));
                    let y = 0.2627 * c[0] + 0.6780 * c[1] + 0.0593 * c[2];
                    c.map(|v| {
                        hlg_oetf(if y > 0. {
                            v * y.powf(1. / 1.2 - 1.)
                        } else {
                            0.
                        })
                    })
                };
                for (a, b) in actual.iter().zip(expected) {
                    worst = worst.max((a - b).abs());
                }
            }
            assert!(worst < 0.002, "{mode:?}: max signal error {worst}");
        }
    }
}

#[cfg(test)]
mod gpu_time_tests {
    use super::*;
    use serde_json::json;
    const SIZE: (u32, u32) = (1920, 1080);
    /// `count` solids over most of the canvas, each with a blend mode, so
    /// each is drawn in passes of its own.
    fn blended(count: usize) -> Scene {
        let ch = |v: f64| json!({"v": v, "kf": [], "expr": null});
        let layers: Vec<_> = (0..count)
            .map(|i| {
                json!({
                    "id": format!("s{i}"), "type": "solid", "name": "s", "from": 0, "dur": 1,
                    "on": true, "solo": false, "mblur": false, "blend": "add", "fx": [], "masks": [],
                    "p": {
                        "position.x": ch((i % 16) as f64), "position.y": ch((i % 9) as f64),
                        "anchor.x": ch(0.), "anchor.y": ch(0.), "scale.x": ch(100.),
                        "scale.y": ch(100.), "rotation": ch(0.), "opacity": ch(1.)
                    },
                    "d": {"color": "#FF6B1A", "w": 1800, "h": 1000}
                })
            })
            .collect();
        let project = json!({
            "id": "P", "name": "P", "compId": "C", "compName": "C", "w": SIZE.0, "h": SIZE.1,
            "fps": 30, "dur": 1, "bg": "#000000", "layers": layers, "comps": {}, "assets": {},
            "markers": [], "work": [0, 1], "params": {}
        });
        Scene {
            doc: Arc::new(pm_model::Document::new(
                Some(pm_model::canonical::canonical_project(
                    pm_model::json::parse(&project.to_string()).unwrap(),
                )),
                1,
            )),
            comp: "C".into(),
            media: Arc::default(),
            content: 1,
        }
    }
    /// Draws `scene` and returns the GPU time its trace reports, its passes
    /// and, `held`, how long the GPU took over all of the frame: it is kept
    /// from starting until the frame is submitted whole.
    fn draw(engine: &mut Engine, scene: &Scene, held: bool) -> (f64, u64, f64) {
        engine.cache.clear();
        let spec = FrameSpec::exact(
            Ticks::ZERO,
            Output {
                width: SIZE.0,
                height: SIZE.1,
                display: 0,
                headroom: 1.,
                crop: None,
            },
        );
        let gate = engine.metal.new_shared_event();
        if held {
            let wait = engine.queue.new_command_buffer();
            wait.encode_wait_for_event(&gate, 1);
            wait.commit();
        }
        let trace = Arc::new(std::sync::Mutex::new(Trace {
            count_work: true,
            ..Default::default()
        }));
        let sub = engine
            .frame(scene, spec, None, &Default::default(), false, trace.clone())
            .unwrap()
            .unwrap();
        assert!(sub.failures.is_empty(), "{:?}", sub.failures);
        sub.commit();
        let started = now();
        gate.set_signaled_value(1);
        sub.complete().unwrap();
        let took = (now() - started) * 1e3;
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let t = trace.lock().unwrap();
            if let Some(ms) = t.render_gpu_ms {
                let passes = t.work.get(pm_perf::Counter::RenderPasses)
                    + t.work.get(pm_perf::Counter::ComputePasses);
                return (ms, passes, took);
            }
            drop(t);
            assert!(Instant::now() < deadline, "no GPU time was noted");
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    /// A frame of a thousand passes is submitted in pieces, and the GPU is
    /// well into it when the last one is submitted: the time reported is
    /// what the GPU takes over all of them.
    #[test]
    fn a_frame_submitted_in_pieces_reports_the_time_of_all_of_them() {
        let mut engine = Engine::new(Gpu::new("frame-pieces-time").unwrap()).unwrap();
        let scene = blended(700);
        draw(&mut engine, &scene, false);
        let (mut reported, mut real) = (f64::INFINITY, f64::INFINITY);
        for _ in 0..5 {
            let (ms, passes, _) = draw(&mut engine, &scene, false);
            assert!((800..4000).contains(&passes), "{passes} passes");
            reported = reported.min(ms);
            real = real.min(draw(&mut engine, &scene, true).2);
        }
        println!("reported {reported:.1} ms, real {real:.1} ms");
        assert!(
            reported > real * 0.7 && reported < real * 1.5,
            "{reported:.1} ms reported of a frame the GPU takes {real:.1} ms over"
        );
    }
}

#[cfg(test)]
mod playback_pool_tests {
    use super::*;

    /// PM-444: a paused viewer's cache full of large pictures, the one it
    /// shows and the one its report holds, then a scrub of small surfaces
    /// with three in flight and the newest one held by its report: every
    /// scrub frame finds a surface. (The pool's bound counts every size;
    /// only cached frames of the asked size were given back, so the large
    /// ones held the scrub out of the pool, every frame, until playback
    /// emptied the cache.)
    #[test]
    fn a_scrub_finds_surfaces_past_a_cache_of_large_paused_pictures() {
        let mut engine =
            Engine::without_definitions(Gpu::new("scrub-past-paused").unwrap(), None).unwrap();
        let large = Size::new(1920, 1080);
        let small = Size::new(480, 270);
        let project = pm_model::json::parse(r##"{"id":"P","compId":"C","w":1920,"h":1080,"fps":30,"dur":2,"layers":[],"comps":{},"assets":{}}"##).unwrap();
        let scene = Scene {
            doc: Arc::new(pm_model::Document::new(
                Some(pm_model::canonical::canonical_project(project)),
                1,
            )),
            comp: "C".into(),
            media: Arc::default(),
            content: 1,
        };
        let output = Output {
            width: large.width,
            height: large.height,
            display: 0,
            headroom: 1.,
            crop: None,
        };
        let mut key = engine.cache_key(&scene, &FrameSpec::exact(Ticks::ZERO, output), large);
        let mut time = 0;
        let mut cache = |engine: &mut Engine, surface: &Arc<ExportedSurface>| {
            time += 1;
            key.time = time;
            engine.cache.push_back(CachedFrame {
                key,
                composition: scene.comp.clone(),
                surface: surface.clone(),
                failures: Arc::default(),
                whole: true,
                ahead: false,
                drawn: None,
            });
        };
        // Paused pictures cached, and the settled picture shown and the
        // one being settled, held beside the cache.
        for _ in 0..12 {
            let surface = engine.cache_surface(large).unwrap();
            cache(&mut engine, &surface);
        }
        let held = [
            engine.cache_surface(large).unwrap(),
            engine.cache_surface(large).unwrap(),
        ];
        // The scrub: three frames in flight; each one done is cached, and
        // the newest done is the one the viewer's report holds.
        let mut flights = VecDeque::new();
        let mut reported = None;
        for step in 0..120 {
            if flights.len() == 3 {
                let done: Arc<ExportedSurface> = flights.pop_front().unwrap();
                cache(&mut engine, &done);
                reported = Some(done);
            }
            match engine.cache_surface(small) {
                Ok(surface) => flights.push_back(surface),
                Err(e) => panic!("scrub step {step}: {e} (pool {})", engine.pool.len()),
            }
        }
        assert!(reported.is_some());
        assert!(engine.pool.len() <= POOL_BOUND);
        drop((held, flights, reported));
        // A pool full of frames in flight, none cached, still gives the next
        // frame a surface, past the bound, and comes back to the bound once
        // they land; twice the bound held is a leak, and the error says what
        // holds it.
        engine.cache.clear();
        let flying: Vec<_> = (0..POOL_BOUND)
            .map(|_| engine.cache_surface(small).unwrap())
            .collect();
        let past = engine
            .cache_surface(large)
            .expect("a frame past a full pool");
        assert_eq!(engine.pool.len(), POOL_BOUND + 1);
        drop((flying, past));
        engine.cache_surface(small).unwrap();
        assert!(engine.pool.len() <= POOL_BOUND, "{}", engine.pool.len());
        let leaked: Vec<_> = (0..2 * POOL_BOUND)
            .map_while(|_| engine.cache_surface(small).ok())
            .collect();
        assert_eq!(leaked.len(), 2 * POOL_BOUND);
        let Err(error) = engine.cache_surface(small) else {
            panic!("twice the bound held gave a surface")
        };
        let error = error.to_string();
        assert!(
            error.contains("0 cached") && error.contains(&format!("{} elsewhere", 2 * POOL_BOUND)),
            "{error}"
        );
    }

    #[test]
    fn a_playing_pool_returns_surplus_without_increasing_its_grant() {
        let mut engine = Engine::without_definitions(
            Gpu::new("playing-pool-returns-surplus").unwrap(),
            None,
        )
        .unwrap();
        let grant = 256 << 20;
        engine.memory_client = crate::memory::Registration::alone(grant);
        let size = Size::new(1612, 850);
        let held: Vec<_> = (0..6)
            .map(|_| engine.cache_surface(size).unwrap())
            .collect();
        assert_eq!(engine.pool.len(), 6);
        drop(held);
        engine.keep_playback_loop = false;
        let mut flights = VecDeque::new();
        for _ in 0..32 {
            if flights.len() == 3 {
                flights.pop_front();
            }
            flights.push_back(engine.cache_surface_for(size, true).unwrap());
            assert_eq!(engine.pool.len(), 3, "free surfaces of past frames must return");
            assert_eq!(
                engine.memory_client.grant(),
                grant,
                "the playback allowance stays fixed"
            );
        }
        assert!(
            engine.memory_usage().surface_bytes
                <= 3 * u64::from(size.width) * u64::from(size.height) * 8
        );
    }

    /// Enough 4K frames wait for a scene cut in where memory is spared for
    /// them; a project that never gets ahead holds no more than before.
    #[test]
    fn four_k_frames_wait_in_spared_memory_only() {
        let mut engine =
            Engine::without_definitions(Gpu::new("four-k-ahead").unwrap(), None).unwrap();
        engine.playing_frame = Some(1. / 60.);
        let size = Size::new(3840, 2160);
        let mut ahead = |spare| {
            engine.budgeted_spare = spare;
            // Another test may simulate pressure meanwhile: none wait then.
            loop {
                let room = engine.ahead_room();
                let frames = engine.output_capacity(size, true, room) - 1;
                if crate::memory::pressure() == crate::memory::Pressure::Normal && room == spare / 3
                {
                    return frames;
                }
                std::thread::yield_now();
            }
        };
        // The cache's own bytes follow the grant, which engines share: one
        // frame waits in them at most.
        assert!(ahead(0) <= 1);
        assert!((1..=3).contains(&ahead(384 << 20)));
        assert!((3..=5).contains(&ahead(768 << 20)));
        let mut flights = VecDeque::new();
        for _ in 0..16 {
            if flights.len() == 3 {
                flights.pop_front();
            }
            flights.push_back(engine.cache_surface_for(size, true).unwrap());
            assert!(
                engine.pool.len() <= 3,
                "nothing waits, nothing more is held"
            );
        }
    }

    /// A short loop keeps every 4K frame it draws ahead until its turn.
    #[test]
    fn a_short_loop_keeps_the_frames_it_draws_ahead() {
        let mut engine =
            Engine::without_definitions(Gpu::new("loop-ahead").unwrap(), None).unwrap();
        let project = pm_model::json::parse(r##"{"id":"P","compId":"C","w":3840,"h":2160,"fps":30,"dur":2,"layers":[],"comps":{},"assets":{}}"##).unwrap();
        let scene = Scene {
            doc: Arc::new(pm_model::Document::new(
                Some(pm_model::canonical::canonical_project(project)),
                1,
            )),
            comp: "C".into(),
            media: Arc::default(),
            content: 1,
        };
        let size = Size::new(3840, 2160);
        let output = Output { width: 3840, height: 2160, display: 0, headroom: 1., crop: None };
        let key = engine.cache_key(&scene, &FrameSpec::exact(Ticks::ZERO, output), size);
        engine.playing_frame = Some(1. / 30.);
        engine.budgeted_spare = 768 << 20;
        assert!(engine.keep_playback_loop);
        // Another test may simulate pressure meanwhile: none wait then.
        let kept = loop {
            engine.cache.clear();
            let normal = || crate::memory::pressure() == crate::memory::Pressure::Normal;
            let before = normal();
            let depth = engine.output_capacity(size, true, engine.ahead_room()) - 1;
            // The one on screen, then those ahead of their turn.
            for n in 0..=depth {
                let surface = engine.cache_surface_for(size, true).unwrap();
                engine.cache.push_back(CachedFrame {
                    key: key.clone(),
                    composition: "C".into(),
                    surface,
                    failures: Arc::default(),
                    whole: true,
                    ahead: n > 0,
                    drawn: None,
                });
            }
            let waiting = engine.cache.iter().filter(|c| c.ahead).count();
            if before && normal() && depth >= 3 {
                break (waiting, depth);
            }
            std::thread::yield_now();
        };
        assert_eq!(kept.0, kept.1, "a frame was dropped before its turn");
    }

    #[test]
    fn in_flight_stand_ins_share_the_output_cache_allowance() {
        let mut engine =
            Engine::without_definitions(Gpu::new("playback-output-pool").unwrap(), None).unwrap();
        engine.memory_client = crate::memory::Registration::alone(256 << 20);
        let size = Size::new(1920, 1080);
        let bytes = u64::from(size.width) * u64::from(size.height) * 8;
        let capacity =
            (FRAME_CACHE_BYTES.min(engine.memory_client.grant() / 2) / bytes).clamp(1, 8) as usize;
        let project = pm_model::json::parse(r##"{"id":"P","compId":"C","w":1920,"h":1080,"fps":30,"dur":2,"layers":[],"comps":{},"assets":{}}"##).unwrap();
        let scene = Scene {
            doc: Arc::new(pm_model::Document::new(
                Some(pm_model::canonical::canonical_project(project)),
                1,
            )),
            comp: "C".into(),
            media: Arc::default(),
            content: 1,
        };
        let spec = FrameSpec::exact(
            Ticks::ZERO,
            Output {
                width: size.width,
                height: size.height,
                display: 0,
                headroom: 1.,
                crop: None,
            },
        );
        let mut key = engine.cache_key(&scene, &spec, size);
        let mut flights = VecDeque::new();
        for n in 0..32 {
            if flights.len() == 3 {
                flights.pop_front();
            }
            let surface = engine.cache_surface(size).unwrap();
            if n % 2 == 0 {
                key.time = n;
                engine.cache.push_back(CachedFrame {
                    key,
                    composition: scene.comp.clone(),
                    surface: surface.clone(),
                    failures: Arc::default(),
                    whole: true,
                    ahead: false,
                    drawn: None,
                });
            }
            // Alternate exact cached pictures and uncached stand-ins, with
            // the same three in-flight references the playing viewer holds.
            flights.push_back(surface);
            assert!(
                engine.pool.len() <= capacity.max(3),
                "frame {n}: {} surfaces for an allowance of {capacity}",
                engine.pool.len()
            );
        }
    }
}

#[cfg(test)]
mod paused_media_tests {
    use super::*;
    /// A 64 × 64 composition showing 480 px of 3-px stripes at 6.25 %.
    fn stripes() -> Scene {
        let clip = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(
            "../../../../engine/crates/pm-render/tests/fixtures/video/stripes-709-limited.mp4",
        );
        let p = |k: &str, v: f64| format!(r#""{k}":{{"v":{v},"kf":[],"expr":null}}"#);
        let transform = [
            p("position.x", 32.),
            p("position.y", 32.),
            p("anchor.x", 0.),
            p("anchor.y", 0.),
            p("scale.x", 6.25),
            p("scale.y", 6.25),
            p("rotation", 0.),
            p("opacity", 100.),
        ]
        .join(",");
        let project = format!(
            r##"{{"id":"P","name":"P","compId":"C","compName":"C","w":64,"h":64,"fps":30,"dur":1,"bg":"#000000",
            "layers":[{{"id":"v","type":"video","name":"clip","from":0,"dur":1,"on":true,"solo":false,"mblur":false,
              "p":{{{transform}}},"fx":[],"masks":[],"d":{{"asset":"clip","trim":0,"speed":1,"w":480,"h":480}}}}],
            "comps":{{}},"assets":{{"clip":{{"id":"clip","type":"video","name":"clip","w":480,"h":480,"dur":1}}}},
            "markers":[],"work":[0,1],"params":{{}}}}"##
        );
        Scene {
            doc: Arc::new(pm_model::Document::new(
                Some(pm_model::canonical::canonical_project(
                    pm_model::json::parse(&project).unwrap(),
                )),
                1,
            )),
            comp: "C".into(),
            media: Arc::new(pm_export::render::MediaPaths {
                paths: [("clip".to_string(), clip)].into(),
                ..Default::default()
            }),
            content: 1,
        }
    }
    fn drawn(engine: &mut Engine, scene: &Scene, spec: FrameSpec) -> Vec<[f64; 3]> {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let sub = engine
                .frame(scene, spec, None, &Default::default(), true, Arc::default())
                .unwrap()
                .unwrap();
            sub.commit();
            sub.complete().unwrap();
            assert!(sub.failures.is_empty(), "{:?}", sub.failures);
            if !sub.stand_ins {
                return sub.pixels();
            }
            assert!(Instant::now() < deadline, "the clip's frame never landed");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    #[test]
    fn frames_wait_ahead_only_while_memory_allows() {
        use crate::memory::Pressure::{Critical, Normal, Warning};
        assert_eq!(playing_ahead(Some(1. / 30.), Normal), 5);
        assert_eq!(playing_ahead(Some(1. / 60.), Normal), 9);
        for (frame, pressure) in [
            (None, Normal),
            (Some(1. / 30.), Warning),
            (Some(1. / 30.), Critical),
        ] {
            assert_eq!(playing_ahead(frame, pressure), 0);
        }
    }
    /// A playing frame drawn ahead is shown at its turn without being drawn
    /// again, and is the picture its turn would have drawn. It waits through
    /// a change of resolution, and an edit retires it.
    #[test]
    fn a_frame_drawn_ahead_is_the_picture_of_its_turn() {
        let mut engine = Engine::new(Gpu::new("ahead-test").unwrap()).unwrap();
        engine.keep_playback_loop = false;
        let mut scene = stripes();
        let output = Output {
            width: 64,
            height: 64,
            display: 0,
            headroom: 1.,
            crop: None,
        };
        let at = |frame: i64, scale: f64| FrameSpec {
            exact: false,
            moment: Moment::Playing,
            scale,
            ..FrameSpec::exact(
                Ticks::new(frame * pm_protocol::common::TICKS_PER_SECOND / 30).unwrap(),
                output,
            )
        };
        let ahead = |engine: &mut Engine, scene: &Scene, spec: FrameSpec| {
            let deadline = Instant::now() + Duration::from_secs(20);
            loop {
                let none = Default::default();
                let sub = engine
                    .frame(scene, spec, None, &none, Readback::Ahead, Arc::default())
                    .unwrap()
                    .unwrap();
                sub.commit();
                sub.complete().unwrap();
                if !sub.stand_ins {
                    return;
                }
                assert!(Instant::now() < deadline, "the clip's frame never landed");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        let hit = |engine: &mut Engine, scene: &Scene, spec: FrameSpec| {
            let trace = Arc::new(std::sync::Mutex::new(Trace::default()));
            let none = Default::default();
            let sub = engine
                .frame(scene, spec, None, &none, true, trace.clone())
                .unwrap()
                .unwrap();
            sub.commit();
            sub.complete().unwrap();
            let hit = trace.lock().unwrap().cache_hit;
            (hit, sub.pixels())
        };
        let shown = drawn(&mut engine, &scene, at(0, 1.));
        assert!(!shown.is_empty());
        for (frame, scale) in [(1, 1.), (2, 0.5), (3, 1.)] {
            ahead(&mut engine, &scene, at(frame, scale));
        }
        let mut apart = Engine::new(Gpu::new("at-its-turn-test").unwrap()).unwrap();
        for (frame, scale) in [(1, 1.), (2, 0.5), (3, 1.)] {
            let (cached, pixels) = hit(&mut engine, &scene, at(frame, scale));
            assert!(cached, "frame {frame} was drawn again");
            assert!(
                pixels == drawn(&mut apart, &scene, at(frame, scale)),
                "frame {frame}"
            );
        }
        ahead(&mut engine, &scene, at(4, 1.));
        scene.content += 1;
        assert!(
            !hit(&mut engine, &scene, at(4, 1.)).0,
            "an edit draws it again"
        );
        assert!(engine.cache.len() <= 6 && engine.pool.len() <= POOL_BOUND);
    }
    /// A paused frame shows a large clip drawn small exactly as an export
    /// (a capture) draws it: the source read through the export's path, not
    /// a preview-sized copy.
    #[test]
    fn a_paused_frame_reads_video_as_the_export_does() {
        let mut engine = Engine::new(Gpu::new("paused-media-test").unwrap()).unwrap();
        let scene = stripes();
        let output = Output {
            width: 64,
            height: 64,
            display: 0,
            headroom: 1.,
            crop: None,
        };
        let exact = drawn(&mut engine, &scene, FrameSpec::exact(Ticks::ZERO, output));
        let paused = FrameSpec {
            exact: false,
            ..FrameSpec::exact(Ticks::ZERO, output)
        };
        assert!(!paused.preview_video());
        let shown = drawn(&mut engine, &scene, paused);
        // The clip is drawn (grey stripes averaged, not the black ground).
        assert!(shown[32 * 64 + 32][0] > 0.2, "{:?}", shown[32 * 64 + 32]);
        assert_eq!(shown, exact);
        // Playing frames may read the smaller copy.
        assert!(
            FrameSpec {
                moment: Moment::Playing,
                ..paused
            }
            .preview_video()
        );
    }
}

#[cfg(test)]
mod viewer_output_tests {
    use super::*;
    use crate::color::Mastering;
    /// `n` white solids `w` px wide, every other `w` px from x = 0, one stop
    /// over white (2.0 encoded), on black, in a 64 × 36 composition.
    fn columns(n: usize, w: f64) -> Scene {
        columns_in(n, w, "")
    }
    /// [`columns`] in an HDR project (1000-nit mastering peak).
    fn hdr_columns() -> Scene {
        columns_in(
            1,
            64.,
            r#""color":{"mode":"hdr","masteringPeak":1000},"colorDepth":32,"#,
        )
    }
    fn columns_in(n: usize, w: f64, color: &str) -> Scene {
        let ch = |v: f64| format!(r#"{{"v":{v},"kf":[],"expr":null}}"#);
        let layers = (0..n)
            .map(|i| {
                // The anchor (0, 0) is the solid's top-left corner.
                let x = 2. * w * i as f64;
                let transform = [
                    ("position.x", x),
                    ("position.y", 0.),
                    ("anchor.x", 0.),
                    ("anchor.y", 0.),
                    ("scale.x", 100.),
                    ("scale.y", 100.),
                    ("rotation", 0.),
                    ("opacity", 100.),
                ]
                .map(|(k, v)| format!(r#""{k}":{}"#, ch(v)))
                .join(",");
                format!(
                    r##"{{"id":"s{i}","type":"solid","name":"white","from":0,"dur":1,"on":true,"solo":false,"mblur":false,
                    "p":{{{transform}}},"masks":[],"d":{{"color":"#FFFFFF","w":{w},"h":36}},
                    "fx":[{{"id":"e","type":"color","on":true,"p":{{"exposure":{}}}}}]}}"##,
                    ch(1.)
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        let project = format!(
            r##"{{"id":"P","name":"P",{color}"compId":"C","compName":"C","w":64,"h":36,"fps":30,"dur":1,"bg":"#000000",
            "layers":[{layers}],"comps":{{}},"assets":{{}},"markers":[],"work":[0,1],"params":{{}}}}"##
        );
        Scene {
            doc: Arc::new(pm_model::Document::new(
                Some(pm_model::canonical::canonical_project(
                    pm_model::json::parse(&project).unwrap(),
                )),
                1,
            )),
            comp: "C".into(),
            media: Default::default(),
            content: 1,
        }
    }
    /// HLG codes of BT.2020 light (1.0 = 203 cd/m²) shown at `peak`, as an
    /// HLG delivery writes them (pm-export hdr.rs `output_ycbcra`, private).
    fn hlg_codes(light: [f64; 3], peak: f64) -> [f64; 3] {
        let gamma = 1.2 + 0.42 * (peak / 1000.0).log10();
        let display = light.map(|v| (v * 203. / peak).max(0.0));
        let yd = 0.2627 * display[0] + 0.6780 * display[1] + 0.0593 * display[2];
        let factor = if yd > 0.0 {
            yd.powf((1.0 - gamma) / gamma)
        } else {
            0.0
        };
        display.map(|v| pm_export::hdr::hlg(v * factor))
    }
    fn halves(b: &metal::Buffer, len: usize) -> Vec<[f64; 3]> {
        let values = unsafe { std::slice::from_raw_parts(b.contents().cast::<u16>(), len * 4) };
        values
            .chunks_exact(4)
            .map(|p| [p[0], p[1], p[2]].map(|v| half::f16::from_bits(v).to_f64()))
            .collect()
    }
    /// (capture readback, presented picture) at the middle of the drawable.
    fn draw(
        engine: &mut Engine,
        scene: &Scene,
        spec: FrameSpec,
        mastering: Mastering,
    ) -> ([f64; 3], Option<[f64; 3]>) {
        draw_with(engine, scene, spec, mastering, &Default::default())
    }
    fn draw_with(
        engine: &mut Engine,
        scene: &Scene,
        spec: FrameSpec,
        mastering: Mastering,
        overlays: &crate::OverlayGeometry,
    ) -> ([f64; 3], Option<[f64; 3]>) {
        engine.mastering = mastering;
        let sub = engine
            .frame(scene, spec, None, overlays, true, Arc::default())
            .unwrap()
            .unwrap();
        sub.commit();
        sub.complete().unwrap();
        assert!(sub.failures.is_empty(), "{:?}", sub.failures);
        let (w, h) = (sub.width as usize, sub.height as usize);
        let at = (h / 2) * w + w / 2;
        (
            sub.pixels()[at],
            sub.presented.as_ref().map(|b| halves(b, w * h)[at]),
        )
    }
    fn output(width: u32, height: u32) -> Output {
        Output {
            width,
            height,
            display: 0,
            headroom: 1.,
            crop: None,
        }
    }
    #[test]
    fn viewer_tones_and_preview_tiers_keep_distinct_cached_frames() {
        use crate::studio::Preview;
        let mut engine = Engine::new(Gpu::new("viewer-cache-isolation").unwrap()).unwrap();
        let scene = hdr_columns();
        let other = Scene {
            content: 2,
            ..scene.clone()
        };
        let spec = FrameSpec {
            exact: false,
            moment: Moment::Scrub,
            ..FrameSpec::exact(Ticks::ZERO, output(32, 18))
        };
        let mut hit = |scene: &Scene, mode, tier| {
            engine.mastering = mode;
            engine.studio_preview(tier);
            let trace = Arc::default();
            let sub = engine
                .frame(
                    scene,
                    spec,
                    None,
                    &Default::default(),
                    false,
                    Arc::clone(&trace),
                )
                .unwrap()
                .unwrap();
            sub.commit();
            sub.complete().unwrap();
            trace.lock().unwrap().cache_hit
        };
        for expected in [false, true] {
            assert_eq!(hit(&scene, Mastering::Edr, Preview::Playback), expected);
            assert_eq!(hit(&scene, Mastering::Edr, Preview::Refine), expected);
            assert_eq!(hit(&other, Mastering::LinearP3, Preview::Playback), expected);
        }
    }

    /// An SDR project's view shows its delivery: a white solid pushed to
    /// twice white (one stop of exposure) shows as white, as the SDR file
    /// holds it; the EDR view keeps the light above white. A capture is the
    /// engine's frame, not the display's picture: it keeps the light.
    #[test]
    fn an_sdr_view_shows_light_above_white_as_the_sdr_delivery_does() {
        let mut engine = Engine::new(Gpu::new("sdr-view-test").unwrap()).unwrap();
        let scene = columns(1, 64.);
        let spec = FrameSpec::exact(Ticks::ZERO, output(64, 36));
        let (edr, _) = draw(&mut engine, &scene, spec, Mastering::Edr);
        assert!(
            edr.iter().all(|c| *c > 1.5),
            "EDR keeps light above white: {edr:?}"
        );
        let (captured, shown) = draw(&mut engine, &scene, spec, Mastering::LinearP3);
        let shown = shown.expect("the presented picture");
        assert!(
            shown.iter().all(|c| (*c - 1.).abs() < 0.002),
            "the SDR view shows white: {shown:?}"
        );
        assert!(
            captured.iter().zip(edr).all(|(c, e)| (*c - e).abs() < 0.01),
            "a capture is the engine's frame: {captured:?} vs {edr:?}"
        );
    }
    /// An HDR project's views show what its deliveries write: light above
    /// the mastering peak (white pushed one stop, 406 cd/m², in a 300 cd/m²
    /// master) over a black-to-white gradient, drawn in the SDR view against the
    /// frame an SDR delivery renders (its output tone, then the SDR file's
    /// range), and in the EDR view against the frame a PQ delivery renders,
    /// each tone chosen as pm-export chooses it.
    #[test]
    fn an_hdr_projects_views_show_what_its_deliveries_render() {
        let mut engine = Engine::new(Gpu::new("hdr-delivery-view-test").unwrap()).unwrap();
        // A gradient from black to white behind the pushed columns: every
        // level, not only black and clipped white.
        let project = r##""color":{"mode":"hdr","masteringPeak":300},"colorDepth":16,
            "backgroundFill":{"type":"linear","angle":0,"stops":[
                {"id":"a","color":"#000000","position":0},{"id":"b","color":"#FFFFFF","position":100}]},"##;
        let scene = columns_in(2, 16., project);
        let (w, h) = (64u32, 36u32);
        let spec = FrameSpec::exact(
            Ticks::ZERO,
            Output {
                headroom: 4.,
                ..output(w, h)
            },
        );
        let content = pm_render::media::hdr_content(&scene.doc, &scene.comp, scene.media.as_ref());
        let delivered = |engine: &mut Engine, hdr: bool| {
            let tone = pm_render::OutputTone::for_target(content.peak_nits as f32, 300., hdr);
            let rgba = engine
                .export_toned(&scene, Ticks::ZERO, Size::new(w, h), tone)
                .unwrap();
            rgba.chunks_exact(4)
                .map(|p| {
                    [p[0], p[1], p[2]].map(|v| f64::from(pm_color::transfer::display_decode_f32(v)))
                })
                .collect::<Vec<_>>()
        };
        let to_709 = pm_color::primaries::conversion(
            pm_protocol::color::Primaries::DisplayP3,
            pm_protocol::color::Primaries::Bt709,
        )
        .unwrap();
        let shown = |engine: &mut Engine, mastering| {
            // As the viewer draws: the view's tone taken for the scene first.
            engine.mastering = mastering;
            engine.sync_tone(&scene);
            let sub = engine
                .frame(
                    &scene,
                    spec,
                    None,
                    &Default::default(),
                    true,
                    Arc::default(),
                )
                .unwrap()
                .unwrap();
            sub.commit();
            sub.complete().unwrap();
            // The SDR view presents its delivery's clip; the EDR view shows
            // the engine's frame as it is.
            sub.presented
                .as_ref()
                .map_or_else(|| sub.pixels(), |b| halves(b, (w * h) as usize))
                .into_iter()
                .map(|p| pm_color::primaries::apply(&to_709, p))
                .collect::<Vec<_>>()
        };
        let worst = |a: &[[f64; 3]], b: &[[f64; 3]]| {
            a.iter()
                .zip(b)
                .flat_map(|(x, y)| (0..3).map(move |c| (x[c] - y[c]).abs() / y[c].abs().max(1.)))
                .fold(0f64, f64::max)
        };
        // SDR: the file holds 0..1 of the toned frame.
        let sdr_file: Vec<[f64; 3]> = delivered(&mut engine, false)
            .into_iter()
            .map(|p| p.map(|v| v.clamp(0., 1.)))
            .collect();
        let sdr_view = shown(&mut engine, Mastering::LinearP3);
        let d = worst(&sdr_view, &sdr_file);
        eprintln!("SDR view against the SDR delivery's frame: {d:e}");
        assert!(d < 2e-3, "SDR view {d:e}");
        // EDR: the PQ file holds the toned frame's light.
        let hdr_file = delivered(&mut engine, true);
        let edr_view = shown(&mut engine, Mastering::Edr);
        let d = worst(&edr_view, &hdr_file);
        eprintln!("EDR view against the PQ delivery's frame: {d:e}");
        assert!(d < 2e-3, "EDR view {d:e}");
        let lit = hdr_file[(h as usize / 2) * w as usize + 8];
        eprintln!("a pushed column in the PQ delivery's frame: {lit:?} (1.0 = 203 cd/m²)");
        // PQ and HLG: the view's signal against the codes each file writes
        // from the same toned frame (pm-export hdr.rs: BT.2020, 203 cd/m²
        // white, HLG displayed at the master with BT.2100's system gamma).
        let to_2020 = pm_color::primaries::conversion(
            pm_protocol::color::Primaries::Bt709,
            pm_protocol::color::Primaries::Bt2020,
        )
        .unwrap();
        let pq_file: Vec<[f64; 3]> = hdr_file
            .iter()
            .map(|p| pm_color::primaries::apply(&to_2020, *p).map(|v| pm_export::hdr::pq(v * 203.)))
            .collect();
        let hlg_file: Vec<[f64; 3]> = hdr_file
            .iter()
            .map(|p| hlg_codes(pm_color::primaries::apply(&to_2020, *p), 300.))
            .collect();
        let signal = |engine: &mut Engine, mastering| {
            engine.mastering = mastering;
            engine.sync_tone(&scene);
            let sub = engine
                .frame(&scene, spec, None, &Default::default(), true, Arc::default())
                .unwrap()
                .unwrap();
            sub.commit();
            sub.complete().unwrap();
            sub.pixels()
        };
        let absolute = |a: &[[f64; 3]], b: &[[f64; 3]]| {
            a.iter()
                .zip(b)
                .flat_map(|(x, y)| (0..3).map(move |c| (x[c] - y[c]).abs()))
                .fold(0f64, f64::max)
        };
        let unset = Mastering::Pq {
            source_peak: 1000.,
            target_peak: 1000.,
        };
        let d = absolute(&signal(&mut engine, unset), &pq_file);
        eprintln!("PQ view against the PQ delivery's codes: {d:e}");
        // Half a 10-bit code: the file's quantum.
        assert!(d < 0.5 / 1023., "PQ view {d:e}");
        let unset = Mastering::Hlg {
            source_peak: 1000.,
            target_peak: 1000.,
        };
        let d = absolute(&signal(&mut engine, unset), &hlg_file);
        eprintln!("HLG view against the HLG delivery's codes: {d:e}");
        assert!(d < 0.5 / 1023., "HLG view {d:e}");
    }
    /// A gain-map still shows its HDR light on an HDR display: in an HDR
    /// project's EDR view (a display with 4× headroom) its bright half reads
    /// three times SDR white, as its gain map describes, and its 18 % grey
    /// stays 18 %; an SDR project's view shows the same still within white.
    /// Read back from the picture the view presents.
    #[test]
    fn a_gain_map_still_shows_its_light_above_white_in_the_edr_view() {
        let still = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../../engine/fixtures/hdr-stills/still-gainmap.heic");
        let scene = |color: &str| {
            let ch = |v: f64| format!(r#"{{"v":{v},"kf":[],"expr":null}}"#);
            let transform = [
                ("position.x", 32.),
                ("position.y", 18.),
                ("scale.x", 100.),
                ("scale.y", 100.),
                ("rotation", 0.),
                ("opacity", 100.),
            ]
            .map(|(k, v)| format!(r#""{k}":{}"#, ch(v)))
            .join(",");
            let project = format!(
                r##"{{"id":"P","name":"P",{color}"compId":"C","compName":"C","w":64,"h":36,"fps":30,"dur":1,"bg":"#000000",
                "layers":[{{"id":"i","type":"image","name":"still","from":0,"dur":1,"on":true,"solo":false,"mblur":false,
                  "p":{{{transform}}},"fx":[],"masks":[],"d":{{"asset":"pic","fit":"stretch","w":64,"h":36}}}}],
                "comps":{{}},"assets":{{"pic":{{"id":"pic","type":"image","name":"still","ext":"heic","w":64,"h":36,"dur":0}}}},
                "markers":[],"work":[0,1],"params":{{}}}}"##
            );
            Scene {
                doc: Arc::new(pm_model::Document::new(
                    Some(pm_model::canonical::canonical_project(
                        pm_model::json::parse(&project).unwrap(),
                    )),
                    1,
                )),
                comp: "C".into(),
                media: Arc::new(pm_export::render::MediaPaths {
                    paths: [("pic".to_string(), still.clone())].into(),
                    ..Default::default()
                }),
                content: 1,
            }
        };
        let (w, h) = (64u32, 36u32);
        let spec = FrameSpec::exact(
            Ticks::ZERO,
            Output {
                headroom: 4.,
                ..output(w, h)
            },
        );
        // The middles of the left and right halves, as the view presents
        // them (the still decodes on a worker: drawn until it has landed).
        let shown = |engine: &mut Engine, scene: &Scene, mastering| {
            engine.mastering = mastering;
            engine.sync_tone(scene);
            let deadline = Instant::now() + Duration::from_secs(20);
            loop {
                let sub = engine
                    .frame(scene, spec, None, &Default::default(), true, Arc::default())
                    .unwrap()
                    .unwrap();
                sub.commit();
                sub.complete().unwrap();
                assert!(sub.failures.is_empty(), "{:?}", sub.failures);
                if !sub.stand_ins {
                    let picture = sub
                        .presented
                        .as_ref()
                        .map_or_else(|| sub.pixels(), |b| halves(b, (w * h) as usize));
                    let at = |x: usize| picture[(h as usize / 2) * w as usize + x][1];
                    return [at(8), at(56)];
                }
                assert!(Instant::now() < deadline, "the still never landed");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        let mut engine = Engine::new(Gpu::new("gain-map-edr-view-test").unwrap()).unwrap();
        let hdr = scene(r#""color":{"mode":"hdr","masteringPeak":1000},"colorDepth":32,"#);
        let [grey, bright] = shown(&mut engine, &hdr, Mastering::Edr);
        eprintln!("MEASURE EDR view: grey {grey} bright {bright} (1.0 = SDR white)");
        assert!((grey - 0.18).abs() < 0.01, "18 % grey: {grey}");
        assert!(
            (bright - 3.0).abs() < 0.03 * 3.0,
            "three times white: {bright}"
        );
        let sdr = scene("");
        let [grey, bright] = shown(&mut engine, &sdr, Mastering::LinearP3);
        eprintln!("MEASURE SDR view: grey {grey} bright {bright}");
        assert!((grey - 0.18).abs() < 0.01, "18 % grey: {grey}");
        assert!(bright <= 1.002, "within white: {bright}");
    }
    /// The range overlay tints what the delivery cannot hold: white pushed a
    /// stop in an SDR project is over SDR white (magenta); the same light in
    /// an HDR project's SDR view is toned within white first, so nothing is
    /// tinted. The picture a capture reads is never tinted.
    #[test]
    fn the_range_overlay_tints_what_the_delivery_cannot_hold() {
        let mut engine = Engine::new(Gpu::new("range-overlay-test").unwrap()).unwrap();
        let spec = FrameSpec::exact(Ticks::ZERO, output(64, 36));
        let overlay =
            crate::OverlayGeometry::lossy([]).with_channels(crate::Channels::RangeOverlay);
        let (captured, shown) = draw_with(
            &mut engine,
            &columns(1, 64.),
            spec,
            Mastering::LinearP3,
            &overlay,
        );
        let shown = shown.expect("the presented picture");
        assert!(
            shown[0] > shown[1] * 1.5 && shown[2] > shown[1] * 1.5,
            "over white is tinted magenta: {shown:?}"
        );
        assert!(
            captured.iter().all(|c| *c > 1.5),
            "a capture is the engine's frame: {captured:?}"
        );
        // As the viewer draws: the view's tone taken for the scene first.
        // Another scene for the engine (its own content counter).
        let hdr = Scene {
            content: 2,
            ..hdr_columns()
        };
        engine.mastering = Mastering::LinearP3;
        engine.sync_tone(&hdr);
        assert!(
            engine.output_tone.is_some(),
            "the SDR view of an HDR project is toned"
        );
        let (_, toned) = draw_with(&mut engine, &hdr, spec, Mastering::LinearP3, &overlay);
        let toned = toned.expect("the presented picture");
        assert!(
            (toned[0] - toned[1]).abs() < 0.01 && (toned[2] - toned[1]).abs() < 0.01,
            "the SDR view of an HDR project holds its toned white: {toned:?}"
        );
    }
    /// The trace's picture hash reads the picture presented, as stored: in
    /// an SDR view that is the clipped picture on screen, not the engine's
    /// frame a capture reads; the hash covers the size, alpha and every
    /// half-float bit.
    #[test]
    fn the_traced_picture_is_the_presented_picture_as_stored() {
        let mut engine = Engine::new(Gpu::new("picture-hash-test").unwrap()).unwrap();
        let scene = columns(1, 64.);
        let spec = FrameSpec::exact(Ticks::ZERO, output(64, 36));
        engine.mastering = Mastering::LinearP3;
        let raw = |b: &metal::Buffer, pixels: usize| unsafe {
            std::slice::from_raw_parts(b.contents().cast::<u8>(), pixels * 8).to_vec()
        };
        let mut frame = |read: Readback| {
            let sub = engine
                .frame(
                    &scene,
                    spec,
                    None,
                    &Default::default(),
                    read,
                    Arc::default(),
                )
                .unwrap()
                .unwrap();
            sub.commit();
            sub.complete().unwrap();
            sub
        };
        let captured = frame(Readback::Capture);
        let pixels = (captured.width * captured.height) as usize;
        let shown = raw(captured.presented.as_ref().unwrap(), pixels);
        let engines_frame = raw(captured.readback.as_ref().unwrap(), pixels);
        assert_ne!(
            shown, engines_frame,
            "the SDR view clips what a capture keeps"
        );
        let traced = frame(Readback::Presented);
        assert!(
            raw(traced.readback.as_ref().unwrap(), pixels) == shown,
            "the traced picture is the one presented"
        );
        let hash = |bytes: &[u8]| picture_hash(64, 36, bytes);
        assert_eq!(traced.picture_hash(), hash(&shown));
        let (mut alpha, mut low) = (shown.clone(), shown.clone());
        alpha[6] ^= 1;
        low[0] ^= 1;
        assert_ne!(hash(&alpha), hash(&shown), "alpha counts");
        assert_ne!(hash(&low), hash(&shown), "the last bit of a half counts");
        assert_ne!(
            picture_hash(36, 64, &shown),
            hash(&shown),
            "the size counts"
        );
    }
    /// The channel view is the viewer's alone: the presented picture shows a
    /// channel (or alpha) as grey, while a capture of the same frame is the
    /// engine's frame, the same as with the channel view off.
    #[test]
    fn the_channel_view_is_shown_and_never_captured() {
        use crate::{Channels, OverlayGeometry};
        let ch = |v: f64| format!(r#"{{"v":{v},"kf":[],"expr":null}}"#);
        let transform = [
            ("position.x", 0.),
            ("position.y", 0.),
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
            r##"{{"id":"P","name":"P","compId":"C","compName":"C","w":64,"h":36,"fps":30,"dur":1,"bg":"#000000",
            "layers":[{{"id":"a","type":"solid","name":"a","from":0,"dur":1,"on":true,"solo":false,"mblur":false,
            "p":{{{transform}}},"fx":[],"masks":[],"d":{{"color":"#CC401A","w":64,"h":36}}}}],
            "comps":{{}},"assets":{{}},"markers":[],"work":[0,1],"params":{{}}}}"##
        );
        let scene = Scene {
            doc: Arc::new(pm_model::Document::new(
                Some(pm_model::canonical::canonical_project(
                    pm_model::json::parse(&project).unwrap(),
                )),
                1,
            )),
            comp: "C".into(),
            media: Default::default(),
            content: 1,
        };
        let mut engine = Engine::new(Gpu::new("channel-view-test").unwrap()).unwrap();
        let spec = FrameSpec::exact(Ticks::ZERO, output(64, 36));
        let (rgb, _) = draw(&mut engine, &scene, spec, Mastering::Edr);
        assert!(
            rgb[0] > rgb[1] && rgb[1] > rgb[2],
            "a red-orange solid: {rgb:?}"
        );
        let mut shown = vec![];
        for mode in [
            Channels::Red,
            Channels::Green,
            Channels::Blue,
            Channels::Alpha,
            Channels::AlphaOverlay,
        ] {
            let overlays = OverlayGeometry::default().with_channels(mode);
            let (captured, presented) =
                draw_with(&mut engine, &scene, spec, Mastering::Edr, &overlays);
            assert!(
                captured.iter().zip(rgb).all(|(c, r)| (*c - r).abs() < 1e-3),
                "{mode:?}: a capture is the engine's frame: {captured:?} vs {rgb:?}"
            );
            shown.push((mode, presented.expect("the presented picture")));
        }
        let grey = |p: [f64; 3]| (p[0] - p[1]).abs() < 2e-3 && (p[1] - p[2]).abs() < 2e-3;
        for (mode, p) in &shown[..4] {
            assert!(grey(*p), "{mode:?} shows grey: {p:?}");
        }
        // Red, green and blue in the order the solid holds them; an opaque
        // solid's alpha is white; nothing is transparent, so the overlay is
        // the picture.
        assert!(shown[0].1[0] > shown[1].1[0] && shown[1].1[0] > shown[2].1[0]);
        assert!((shown[3].1[0] - 1.).abs() < 2e-3, "alpha: {:?}", shown[3].1);
        assert!(
            shown[4]
                .1
                .iter()
                .zip(rgb)
                .all(|(p, r)| (*p - r).abs() < 2e-3),
            "alpha overlay over an opaque picture: {:?}",
            shown[4].1
        );
    }
    /// The SDR view shows a colour past white as every SDR file delivers it
    /// (`pm_color::delivery`, channel by channel in Rec.709): two (0.8, 0.25,
    /// 0.1) solids added make (1.6, 0.5, 0.2), shown as (1, 0.5, 0.2).
    #[test]
    fn an_sdr_view_shows_out_of_range_colour_by_the_delivery_rule() {
        let ch = |v: f64| format!(r#"{{"v":{v},"kf":[],"expr":null}}"#);
        let transform = [
            ("position.x", 0.),
            ("position.y", 0.),
            ("anchor.x", 0.),
            ("anchor.y", 0.),
            ("scale.x", 100.),
            ("scale.y", 100.),
            ("rotation", 0.),
            ("opacity", 100.),
        ]
        .map(|(k, v)| format!(r#""{k}":{}"#, ch(v)))
        .join(",");
        let solid = |id: &str, blend: &str| {
            format!(
                r##"{{"id":"{id}","type":"solid","name":"{id}","from":0,"dur":1,"on":true,"solo":false,"mblur":false,"blend":"{blend}",
                "p":{{{transform}}},"fx":[],"masks":[],"d":{{"color":"#CC401A","w":64,"h":36}}}}"##
            )
        };
        let project = format!(
            r##"{{"id":"P","name":"P","compId":"C","compName":"C","w":64,"h":36,"fps":30,"dur":1,"bg":"#000000",
            "layers":[{},{}],"comps":{{}},"assets":{{}},"markers":[],"work":[0,1],"params":{{}}}}"##,
            solid("a", "add"),
            solid("b", "normal")
        );
        let scene = Scene {
            doc: Arc::new(pm_model::Document::new(
                Some(pm_model::canonical::canonical_project(
                    pm_model::json::parse(&project).unwrap(),
                )),
                1,
            )),
            comp: "C".into(),
            media: Default::default(),
            content: 1,
        };
        let mut engine = Engine::new(Gpu::new("sdr-colour-test").unwrap()).unwrap();
        let spec = FrameSpec::exact(Ticks::ZERO, output(64, 36));
        let (_, shown) = draw(&mut engine, &scene, spec, Mastering::LinearP3);
        let shown = shown.expect("the presented picture");
        let encoded = [0xCC, 0x40, 0x1A].map(|v: u8| f64::from(v) / 255.0 * 2.0);
        let dec = |v: f64| {
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        let l = pm_color::delivery::sdr(encoded).map(dec);
        let want = [
            0.8224621 * l[0] + 0.1775380 * l[1],
            0.0331941 * l[0] + 0.9668058 * l[1],
            0.0170827 * l[0] + 0.0723974 * l[1] + 0.9105199 * l[2],
        ];
        assert!(
            shown.iter().zip(want).all(|(s, w)| (s - w).abs() < 0.004),
            "{shown:?} vs the delivered {want:?}"
        );
    }
    /// The SDR view clips each engine sample before it reduces the frame to
    /// the drawable: 1-px columns of twice white and black, drawn at the
    /// composition's size and shown at half size, average to the delivered
    /// grey (encoded 0.5), not to clipped white.
    #[test]
    fn an_sdr_view_clips_before_it_reduces() {
        let mut engine = Engine::new(Gpu::new("sdr-reduce-test").unwrap()).unwrap();
        let scene = columns(32, 1.);
        let spec = FrameSpec {
            scale: 2.,
            ..FrameSpec::exact(Ticks::ZERO, output(32, 18))
        };
        let (_, shown) = draw(&mut engine, &scene, spec, Mastering::LinearP3);
        let shown = shown.expect("the presented picture");
        // Encoded 0.5 is 0.214 linear (sRGB); white would be 1.0.
        assert!(
            shown.iter().all(|c| (*c - 0.214).abs() < 0.03),
            "half white, half black: {shown:?}"
        );
    }

    /// A gate that holds a settled picture at its first submission until
    /// told to go on: (gate, "it is submitting", "go on").
    fn held_at_a_submission() -> (
        pm_render::slices::Gate,
        std::sync::mpsc::Receiver<()>,
        std::sync::mpsc::Sender<()>,
    ) {
        let (at, submitting) = std::sync::mpsc::channel();
        let (go, gone) = std::sync::mpsc::channel::<()>();
        let held = std::sync::Mutex::new(Some((at, gone)));
        let gate: pm_render::slices::Gate = Arc::new(move |expected: Duration| {
            if !expected.is_zero()
                && let Some((at, gone)) = held.lock().unwrap().take()
            {
                at.send(()).unwrap();
                gone.recv().unwrap();
            }
            false
        });
        (gate, submitting, go)
    }
    fn settled_end(engine: &mut Engine) -> Settled {
        loop {
            let now = (engine.mastering, engine.resources.generation);
            if let Some((_, end)) = engine.take_settled(Some(now)) {
                return end;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    /// A settled picture that finished under a state that is not current
    /// any more (the view's tone changed, or a font was activated, while
    /// its last GPU work ran) is neither shown nor kept: asked again, the
    /// picture of the current state is drawn, never the old one served.
    #[test]
    fn a_settled_picture_of_an_old_tone_or_font_state_is_not_kept() {
        let mut engine = Engine::new(Gpu::new("settle-stale-state-test").unwrap()).unwrap();
        let broker = pm_text::host::FontBroker::new();
        broker.set_generation(1);
        engine.set_fonts(pm_render::text::host::RenderFonts::new(broker.clone()));
        let scene = hdr_columns();
        let spec = FrameSpec {
            exact: false,
            ..FrameSpec::exact(Ticks::ZERO, output(64, 36))
        };
        let quiet: pm_render::slices::Gate = Arc::new(|_| false);
        // The view's tone changes during its last submission.
        engine.mastering = Mastering::Edr;
        let (gate, submitting, go) = held_at_a_submission();
        assert!(matches!(
            engine.settle(&scene, spec, gate).unwrap(),
            Asked::Started
        ));
        let edr = engine.output_tone;
        submitting.recv().unwrap();
        engine.mastering = Mastering::LinearP3;
        engine.sync_tone(&scene);
        assert_ne!(engine.output_tone, edr, "the SDR view has another tone");
        go.send(()).unwrap();
        let end = settled_end(&mut engine);
        assert!(
            matches!(end, Settled::Unkept),
            "kept a picture of the old tone"
        );
        engine.shelve_settled();
        assert!(matches!(
            engine.settle(&scene, spec, quiet.clone()).unwrap(),
            Asked::Started
        ));
        assert!(matches!(settled_end(&mut engine), Settled::Kept));
        assert!(matches!(
            engine.settle(&scene, spec, quiet.clone()).unwrap(),
            Asked::Ready
        ));
        // A font is activated during its last submission.
        let later = FrameSpec {
            time: Ticks::new(pm_time::Rate::FPS_30.frame_start(3).unwrap()).unwrap(),
            ..spec
        };
        let (gate, submitting, go) = held_at_a_submission();
        assert!(matches!(
            engine.settle(&scene, later, gate).unwrap(),
            Asked::Started
        ));
        submitting.recv().unwrap();
        broker.set_generation(2);
        go.send(()).unwrap();
        let end = settled_end(&mut engine);
        assert!(
            matches!(end, Settled::Unkept),
            "kept a picture of the old fonts"
        );
        engine.shelve_settled();
        assert!(matches!(
            engine.settle(&scene, later, quiet.clone()).unwrap(),
            Asked::Started
        ));
        assert!(matches!(settled_end(&mut engine), Settled::Kept));
    }
}

#[cfg(test)]
mod frame_cache_tests {
    use super::*;
    /// A 256 × 256 still of 1-px black and white stripes (a 24-bit BMP).
    fn stripes(dir: &std::path::Path) -> std::path::PathBuf {
        let (w, h) = (256u32, 256u32);
        let row = w * 3;
        let size = 54 + row * h;
        let mut b = Vec::with_capacity(size as usize);
        b.extend_from_slice(b"BM");
        b.extend_from_slice(&size.to_le_bytes());
        b.extend_from_slice(&[0; 4]);
        b.extend_from_slice(&54u32.to_le_bytes());
        b.extend_from_slice(&40u32.to_le_bytes());
        b.extend_from_slice(&(w as i32).to_le_bytes());
        b.extend_from_slice(&(h as i32).to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&24u16.to_le_bytes());
        b.extend_from_slice(&[0; 24]);
        for _ in 0..h {
            for x in 0..w {
                let v = if x % 2 == 0 { 255 } else { 0 };
                b.extend_from_slice(&[v, v, v]);
            }
        }
        let path = dir.join("stripes.bmp");
        std::fs::write(&path, b).unwrap();
        path
    }
    fn scene(path: &std::path::Path) -> Scene {
        let ch = |v: f64| format!(r#"{{"v":{v},"kf":[],"expr":null}}"#);
        let transform = [
            ("position.x", 64.),
            ("position.y", 36.),
            ("anchor.x", 0.),
            ("anchor.y", 0.),
            ("scale.x", 23.),
            ("scale.y", 23.),
            ("rotation", 0.),
            ("opacity", 100.),
        ]
        .map(|(k, v)| format!(r#""{k}":{}"#, ch(v)))
        .join(",");
        let project = format!(
            r##"{{"id":"P","name":"P","compId":"C","compName":"C","w":128,"h":72,"fps":30,"dur":1,"bg":"#000000",
            "layers":[{{"id":"i","type":"image","name":"stripes","from":0,"dur":1,"on":true,"solo":false,"mblur":false,
              "p":{{{transform}}},"fx":[],"masks":[],"d":{{"asset":"pic","fit":"stretch","w":256,"h":256}}}}],
            "comps":{{}},"assets":{{"pic":{{"id":"pic","type":"image","name":"stripes","w":256,"h":256,"dur":0}}}},
            "markers":[],"work":[0,1],"params":{{}}}}"##
        );
        Scene {
            doc: Arc::new(pm_model::Document::new(
                Some(pm_model::canonical::canonical_project(
                    pm_model::json::parse(&project).unwrap(),
                )),
                1,
            )),
            comp: "C".into(),
            media: Arc::new(pm_export::render::MediaPaths {
                paths: [("pic".to_string(), path.to_path_buf())].into(),
                ..Default::default()
            }),
            content: 1,
        }
    }
    fn drawn(engine: &mut Engine, scene: &Scene, spec: FrameSpec) -> Vec<[f64; 3]> {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let sub = engine
                .frame(scene, spec, None, &Default::default(), true, Arc::default())
                .unwrap()
                .unwrap();
            sub.commit();
            sub.complete().unwrap();
            assert!(sub.failures.is_empty(), "{:?}", sub.failures);
            if !sub.stand_ins {
                return sub.pixels();
            }
            assert!(Instant::now() < deadline, "the still never landed");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    /// Stopping playback never changes the picture at the moment it stops:
    /// a playing frame draws a reduced still with the final resampler and
    /// from the same source as the paused frame shown at once, at the
    /// composition's own drawable size and at half of it (footage and
    /// precomps don't sharpen when playback stops). What the paused viewer
    /// then settles on, once it has rested, is another picture by design:
    /// the final one, drawn from the original still at the composition's
    /// size, the picture a capture reads (and an export delivers).
    #[test]
    fn playing_and_paused_frames_resample_alike() {
        let dir = tempfile::tempdir().unwrap();
        let scene = scene(&stripes(dir.path()));
        for (width, height) in [(128, 72), (64, 36)] {
            let output = Output {
                width,
                height,
                display: 0,
                headroom: 1.,
                crop: None,
            };
            let spec = |moment| FrameSpec {
                moment,
                exact: false,
                ..FrameSpec::exact(Ticks::ZERO, output)
            };
            let mut engine = Engine::new(Gpu::new("playing-resampler").unwrap()).unwrap();
            let paused = drawn(&mut engine, &scene, spec(Moment::Paused));
            let playing = drawn(&mut engine, &scene, spec(Moment::Playing));
            assert_eq!(
                playing, paused,
                "{width}×{height}: the picture changes when playback stops"
            );
            // Drawn as the worker has it drawn: off its thread, then shown.
            let settled = FrameSpec {
                scale: FrameSpec::paused_full_scale(&scene, &output),
                settled: true,
                ..spec(Moment::Paused)
            };
            assert!(spec(Moment::Paused).settles(&scene) && settled.final_picture(&scene));
            assert!(engine.settle_now(&scene, settled, || false).unwrap());
            let settled_picture = drawn(&mut engine, &scene, settled);
            let capture = drawn(
                &mut engine,
                &scene,
                FrameSpec {
                    exact: true,
                    ..settled
                },
            );
            assert_eq!(
                settled_picture, capture,
                "{width}×{height}: the settled picture is not the one a capture reads"
            );
        }
    }
    /// A rendered frame uploaded ahead of its turn is of one cache state.
    /// When a media file its composition draws from changes on disk, the
    /// document untouched, the cache's next observation retires that state:
    /// the frame already uploaded is not shown either.
    #[test]
    fn an_uploaded_frame_is_dropped_when_its_media_changes() {
        use crate::render_cache::DiskFrames;
        let dir = tempfile::tempdir().unwrap();
        let still = stripes(dir.path());
        let scene = scene(&still);
        let disk = DiskFrames::default();
        disk.set_storage(Some((dir.path().join("frames"), u64::MAX)))
            .unwrap();
        assert!(disk.observe(&scene, &[], None, None, None, 1, Ticks::ZERO));
        disk.test_ready();
        let (first, next) = (disk.test_put(3, 0.25), disk.test_put(4, 0.25));
        let mut engine = Engine::new(Gpu::new("upload-pin").unwrap()).unwrap();
        engine.disk = Some(disk.clone());
        // A playing frame: whether it came from disk (2) or was drawn (1),
        // and its picture.
        let shown = |engine: &mut Engine, time: Ticks| {
            let spec = FrameSpec {
                moment: Moment::Playing,
                exact: false,
                ..FrameSpec::exact(
                    time,
                    Output {
                        width: 128,
                        height: 72,
                        display: 0,
                        headroom: 1.,
                        crop: None,
                    },
                )
            };
            let deadline = Instant::now() + Duration::from_secs(20);
            loop {
                let trace = Arc::new(std::sync::Mutex::new(Trace::default()));
                match engine.frame(&scene, spec, None, &Default::default(), true, trace.clone()) {
                    Ok(sub) => {
                        let sub = sub.unwrap();
                        sub.commit();
                        sub.complete().unwrap();
                        if !sub.stand_ins {
                            return (trace.lock().unwrap().disk, sub.pixels());
                        }
                    }
                    Err(e) => assert!(e.is::<DiskFramePending>(), "{e:#}"),
                }
                assert!(Instant::now() < deadline, "the frame never settled");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        let (from, rendered) = shown(&mut engine, first);
        assert_eq!(from, 2, "the frame on disk plays");
        let deadline = Instant::now() + Duration::from_secs(20);
        while engine.disk_next.is_none() {
            engine.upload_ahead(&scene, next);
            assert!(Instant::now() < deadline, "the next frame was never read");
            std::thread::sleep(Duration::from_millis(5));
        }
        // The still is saved again by another app.
        let mut bytes = std::fs::read(&still).unwrap();
        for b in &mut bytes[54..] {
            *b = 255 - *b;
        }
        bytes.push(0);
        std::fs::write(&still, bytes).unwrap();
        disk.test_recheck_media();
        assert!(disk.observe(&scene, &[], None, None, None, 1, next));
        disk.test_ready();
        let (from, drawn) = shown(&mut engine, next);
        assert_eq!(from, 1, "the upload is of the still as it was");
        assert_ne!(drawn, rendered);
    }
    /// A paused frame at a reduced quality is drawn as ever although its
    /// frame is rendered: the frame on disk is the final picture, which a
    /// reduced frame is not, and whether a frame is rendered never changes
    /// a paused picture.
    #[test]
    fn a_reduced_paused_frame_is_never_replaced_by_the_frame_on_disk() {
        use crate::render_cache::DiskFrames;
        let dir = tempfile::tempdir().unwrap();
        let scene = scene(&stripes(dir.path()));
        let disk = DiskFrames::default();
        disk.set_storage(Some((dir.path().join("frames"), u64::MAX)))
            .unwrap();
        assert!(disk.observe(&scene, &[], None, None, None, 1, Ticks::ZERO));
        disk.test_ready();
        let at = disk.test_put(3, 0.25);
        let mut engine = Engine::new(Gpu::new("reduced-paused").unwrap()).unwrap();
        engine.disk = Some(disk.clone());
        // Whether a paused frame at `scale` came from disk (2) or was drawn (1).
        let mut from = |scale: f64| {
            let spec = FrameSpec {
                exact: false,
                scale,
                ..FrameSpec::exact(
                    at,
                    Output {
                        width: 128,
                        height: 72,
                        display: 0,
                        headroom: 1.,
                        crop: None,
                    },
                )
            };
            let trace = Arc::new(std::sync::Mutex::new(Trace::default()));
            let sub = engine
                .frame(&scene, spec, None, &Default::default(), true, trace.clone())
                .unwrap()
                .unwrap();
            sub.commit();
            sub.complete().unwrap();
            sub.pixels();
            trace.lock().unwrap().disk
        };
        let deadline = Instant::now() + Duration::from_secs(20);
        while from(1.) != 2 {
            assert!(
                Instant::now() < deadline,
                "the frame on disk was never read"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(from(0.5), 1, "a half-resolution paused frame is drawn");
        assert_eq!(from(1.), 2, "at Full the frame on disk is the picture");
    }
    /// PM-444: Play pressed the moment a project shows. Frames are read
    /// ahead from disk while the background render writes more of them, and
    /// every surface of the pool is held elsewhere (the paused viewer's
    /// large pictures on screen and in flight). Every playing frame is drawn,
    /// none stops on the pool, and the pool comes back to its bound once
    /// those land.
    #[test]
    fn play_from_a_cold_open_never_stops_on_a_full_pool() {
        use crate::render_cache::DiskFrames;
        let dir = tempfile::tempdir().unwrap();
        let scene = scene(&stripes(dir.path()));
        let disk = DiskFrames::default();
        disk.set_storage(Some((dir.path().join("frames"), u64::MAX)))
            .unwrap();
        assert!(disk.observe(&scene, &[], None, None, None, 1, Ticks::ZERO));
        disk.test_ready();
        let times: Vec<Ticks> = (0..4).map(|n| disk.test_put(n, 0.25)).collect();
        let step = times[1].get() - times[0].get();
        let mut engine = Engine::new(Gpu::new("cold-play").unwrap()).unwrap();
        engine.disk = Some(disk.clone());
        let held: Vec<_> = (0..POOL_BOUND)
            .map(|_| engine.cache_surface(Size::new(640, 360)).unwrap())
            .collect();
        let mut flights = VecDeque::new();
        for n in 0..36i64 {
            // The background render writes ahead of the playhead.
            if n % 6 == 0 {
                disk.test_put(4 + n / 6, 0.5);
            }
            let time = Ticks::new(times[0].get() + n * step).unwrap();
            engine.upload_ahead(&scene, Ticks::new(time.get() + step).unwrap());
            let spec = FrameSpec {
                moment: Moment::Playing,
                exact: false,
                scale: 0.5,
                ..FrameSpec::exact(
                    time,
                    Output {
                        width: 128,
                        height: 72,
                        display: 0,
                        headroom: 1.,
                        crop: None,
                    },
                )
            };
            let deadline = Instant::now() + Duration::from_secs(20);
            let sub = loop {
                let trace = Arc::new(std::sync::Mutex::new(Trace::default()));
                match engine.frame(&scene, spec, None, &Default::default(), true, trace) {
                    Ok(sub) => break sub.unwrap(),
                    Err(e) => assert!(e.is::<DiskFramePending>(), "frame {n}: {e:#}"),
                }
                assert!(Instant::now() < deadline, "frame {n} never came");
                std::thread::sleep(Duration::from_millis(5));
            };
            sub.commit();
            // Three frames in flight, as the display holds them.
            flights.push_back(sub);
            if flights.len() > 3 {
                flights.pop_front().unwrap().complete().unwrap();
            }
        }
        for sub in flights {
            sub.complete().unwrap();
        }
        drop(held);
        engine.cache_surface(Size::new(64, 36)).unwrap();
        assert!(engine.pool.len() <= POOL_BOUND, "{}", engine.pool.len());
    }
    /// An image sequence read in place, its frames rendered again on disk
    /// (the everyday case: a 3D app writes them again) while the project is
    /// open: the next frames show the new files, never a picture the viewer
    /// cached or a frame the render cache holds of the earlier files; a
    /// frame removed shows its Media Offline card.
    #[test]
    fn a_sequence_rendered_again_shows_its_new_files() {
        use crate::render_cache::DiskFrames;
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("renders");
        std::fs::create_dir(&folder).unwrap();
        let frame = |n: u32| folder.join(format!("shot.{n:04}.bmp"));
        // A 16×16 grey BMP of level `v`, written as a renderer does (a new
        // file renamed over the old).
        let render = |n: u32, v: u8| {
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
            let staged = folder.join("staged.tmp");
            std::fs::write(&staged, b).unwrap();
            std::fs::rename(staged, frame(n)).unwrap();
        };
        for n in 1..=3 {
            render(n, 40 * n as u8);
        }
        let manifest = pm_media::image::sequence::Manifest {
            powermove_image_sequence: 1,
            dir: folder.clone(),
            prefix: "shot.".into(),
            suffix: ".bmp".into(),
            padding: 4,
            first: 1,
            last: 3,
            rate: [30, 1],
        };
        let retained = dir.path().join("retained");
        std::fs::write(&retained, manifest.to_bytes()).unwrap();
        let project = r##"{"id":"P","name":"P","compId":"C","compName":"C","w":16,"h":16,"fps":30,"dur":1,"bg":"#000000",
            "layers":[{"id":"s","type":"video","name":"shot","from":0,"dur":1,"on":true,"solo":false,"mblur":false,
              "p":{"position.x":{"v":8,"kf":[],"expr":null},"position.y":{"v":8,"kf":[],"expr":null},"anchor.x":{"v":0,"kf":[],"expr":null},"anchor.y":{"v":0,"kf":[],"expr":null},"scale.x":{"v":100,"kf":[],"expr":null},"scale.y":{"v":100,"kf":[],"expr":null},"rotation":{"v":0,"kf":[],"expr":null},"opacity":{"v":100,"kf":[],"expr":null}},
              "fx":[],"masks":[],"d":{"asset":"clip","fit":"stretch","w":16,"h":16}}],
            "comps":{},"assets":{"clip":{"id":"clip","type":"video","name":"shot","w":16,"h":16,"dur":0.1,
              "fps":30,"imageSequence":{"fps":30,"frames":3,"first":1,"last":3}}},
            "markers":[],"work":[0,1],"params":{}}"##;
        let scene = Scene {
            doc: Arc::new(pm_model::Document::new(
                Some(pm_model::canonical::canonical_project(
                    pm_model::json::parse(project).unwrap(),
                )),
                1,
            )),
            comp: "C".into(),
            media: Arc::new(pm_export::render::MediaPaths {
                paths: [("clip".to_string(), retained)].into(),
                ..Default::default()
            }),
            content: 1,
        };
        let watched = scene.media.paths["clip"].clone();
        crate::sequence_watch::settle("rendered again test", &watched);
        let disk = DiskFrames::default();
        disk.set_storage(Some((dir.path().join("frames"), u64::MAX)))
            .unwrap();
        assert!(disk.observe(&scene, &[], None, None, None, 1, Ticks::ZERO));
        disk.test_ready();
        let mut engine = Engine::new(Gpu::new("sequence-rendered-again").unwrap()).unwrap();
        engine.disk = Some(disk.clone());
        let output = Output {
            width: 16,
            height: 16,
            display: 0,
            headroom: 1.,
            crop: None,
        };
        let at = |n: i64| Ticks::new(n * pm_protocol::common::TICKS_PER_SECOND / 30).unwrap();
        let spec = |moment, n| FrameSpec {
            moment,
            exact: false,
            ..FrameSpec::exact(at(n), output)
        };
        // The picture's centre, as 8-bit grey.
        let grey = |engine: &mut Engine, moment, n| {
            let pixels = drawn(engine, &scene, spec(moment, n));
            (pixels[8 * 16 + 8][0] * 255.0).round() as i64
        };
        // sRGB codes 40 and 80 read back through the viewer's surface.
        let first = grey(&mut engine, Moment::Paused, 0);
        assert!(first > 0, "file 1 is drawn");
        // Frame 2 of the composition is on disk (as a fill writes it).
        disk.test_put(1, 0.25);
        let from_disk = grey(&mut engine, Moment::Playing, 1);

        render(1, 200);
        render(2, 220);
        crate::sequence_watch::settle("rendered again test", &watched);
        assert!(disk.observe(&scene, &[], None, None, None, 1, at(0)));
        disk.test_ready();
        let again = grey(&mut engine, Moment::Paused, 0);
        assert!(
            again > first + 50,
            "the viewer's cached picture of the old file: {again}"
        );
        let playing = grey(&mut engine, Moment::Playing, 1);
        assert_ne!(
            playing, from_disk,
            "the render cache's frame of the old file"
        );
        assert!(playing > again, "file 2 as rendered again: {playing}");

        let before = grey(&mut engine, Moment::Paused, 2);
        std::fs::remove_file(frame(3)).unwrap();
        crate::sequence_watch::settle("rendered again test", &watched);
        assert!(disk.observe(&scene, &[], None, None, None, 1, at(2)));
        let sub = loop {
            let sub = engine
                .frame(
                    &scene,
                    spec(Moment::Paused, 2),
                    None,
                    &Default::default(),
                    true,
                    Arc::default(),
                )
                .unwrap()
                .unwrap();
            sub.commit();
            sub.complete().unwrap();
            if !sub.stand_ins {
                break sub;
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        assert_ne!(
            (sub.pixels()[8 * 16 + 8][0] * 255.0).round() as i64,
            before,
            "file 3 removed: its card, not its last picture"
        );
    }
    /// Two dragged frames of one render size at one time but different
    /// densities (output 256 at half resolution, output 128 at full) take
    /// different resamplers: the second is drawn for itself, as a cold
    /// engine draws it, never answered from the first's cached frame.
    #[test]
    fn frames_of_one_size_but_another_density_are_not_shared() {
        let dir = tempfile::tempdir().unwrap();
        let scene = scene(&stripes(dir.path()));
        let output = |w, h| Output {
            width: w,
            height: h,
            display: 0,
            headroom: 1.,
            crop: None,
        };
        let reduced = FrameSpec {
            moment: Moment::Scrub,
            scale: 0.5,
            exact: false,
            ..FrameSpec::exact(Ticks::ZERO, output(256, 144))
        };
        let full = FrameSpec {
            moment: Moment::Scrub,
            scale: 1.,
            exact: false,
            ..FrameSpec::exact(Ticks::ZERO, output(128, 72))
        };
        assert_eq!(reduced.render_size(), full.render_size());
        assert_ne!(reduced.sampling(), full.sampling());
        let mut cold = Engine::new(Gpu::new("cache-identity-cold").unwrap()).unwrap();
        let want = drawn(&mut cold, &scene, full);
        let mut engine = Engine::new(Gpu::new("cache-identity").unwrap()).unwrap();
        drawn(&mut engine, &scene, reduced);
        assert_eq!(drawn(&mut engine, &scene, full), want);
    }
    /// A model file saved again by another app (the document untouched):
    /// the frame drawn after the stamps are looked at again is of the new
    /// file, not the geometry the 3D renderer had read before.
    #[cfg(feature = "kernel")]
    #[test]
    fn a_model_saved_again_is_read_again() {
        use serde_json::json;
        // One sphere of radius 1, `squash` as tall as it is wide (an import
        // is framed to its bounds, so a uniform scale would show nothing).
        fn glb(squash: f64) -> Vec<u8> {
            let pm_model::Value::Object(source) = pm_scene3d::to_model(
                &json!({"primitive":"sphere","parameters":{"radius":1,"segments":24}}),
            ) else {
                unreachable!()
            };
            let g = pm_render::scene3d::model::source_of(&source)
                .unwrap()
                .geometry();
            let mut bin = vec![];
            for value in &g.positions {
                bin.extend(value.to_le_bytes());
            }
            let normals = bin.len();
            for value in &g.normals {
                bin.extend(value.to_le_bytes());
            }
            let indices = bin.len();
            for value in &g.indices {
                bin.extend(value.to_le_bytes());
            }
            let end = bin.len();
            while !bin.len().is_multiple_of(4) {
                bin.push(0);
            }
            let mut header = serde_json::to_vec(&json!({
                "asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[0]}],
                "nodes":[{"name":"Ball","mesh":0,"scale":[1,squash,1]}],
                "buffers":[{"byteLength":bin.len()}],
                "bufferViews":[
                    {"buffer":0,"byteOffset":0,"byteLength":normals},
                    {"buffer":0,"byteOffset":normals,"byteLength":indices-normals},
                    {"buffer":0,"byteOffset":indices,"byteLength":end-indices}],
                "accessors":[
                    {"bufferView":0,"componentType":5126,"count":g.positions.len()/3,"type":"VEC3","min":[-1,-1,-1],"max":[1,1,1]},
                    {"bufferView":1,"componentType":5126,"count":g.normals.len()/3,"type":"VEC3"},
                    {"bufferView":2,"componentType":5125,"count":g.indices.len(),"type":"SCALAR"}],
                "materials":[{"name":"Matte","pbrMetallicRoughness":{"baseColorFactor":[0.9,0.9,0.9,1],"metallicFactor":0,"roughnessFactor":0.9}}],
                "meshes":[{"primitives":[{"attributes":{"POSITION":0,"NORMAL":1},"indices":2,"material":0}]}]
            }))
            .unwrap();
            while !header.len().is_multiple_of(4) {
                header.push(b' ');
            }
            let mut out = vec![];
            for word in [
                0x46546c67u32,
                2,
                (12 + 8 + header.len() + 8 + bin.len()) as u32,
                header.len() as u32,
                0x4e4f534a,
            ] {
                out.extend(word.to_le_bytes());
            }
            out.extend(header);
            out.extend((bin.len() as u32).to_le_bytes());
            out.extend(0x004e4942u32.to_le_bytes());
            out.extend(bin);
            out
        }
        use pm_scene3d::{schema::Role, service::new_layer};
        let mut comp = json!({"id":"test","w":64,"h":64,"fps":30,"dur":1,"backgroundFill":{"type":"none"},"layers":[]});
        let layer = |id, role, data, props| {
            new_layer(&comp, id, id, role, data, props, true, None, 0.).unwrap()
        };
        let layers = vec![
            layer(
                "camera",
                Role::Camera,
                json!({"camera":{"p":{"fov":41.1120904,"targetX":0,"targetY":0,"targetZ":0}},"environment":{"p":{"ambient":1}}}),
                json!({"position.x":0,"position.y":0,"position.z":5}),
            ),
            layer(
                "light",
                Role::Light,
                json!({"light":{"type":"sun","p":{"intensity":3}}}),
                json!({}),
            ),
            layer(
                "ball",
                Role::Object,
                json!({"object":{"source":{"assetId":"model"},"useSourceMaterials":true}}),
                json!({"position.x":0,"position.y":0,"position.z":0}),
            ),
        ];
        comp["layers"] = json!(layers);
        let project = json!({"id":"project","compId":"test","comps":{"test":comp},
            "assets":{"model":{"id":"model","kind":"model","format":"glb","name":"Ball"}}});
        let doc = pm_kernel::DocumentStore::new_untitled(
            pm_model::json::parse(&project.to_string()).unwrap(),
        )
        .snapshot()
        .document;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("model.glb");
        std::fs::write(&path, glb(1.)).unwrap();
        let mut media = pm_export::render::MediaPaths::default();
        media.paths.insert("model".into(), path.clone());
        let scene = Scene {
            doc,
            comp: "test".into(),
            media: Arc::new(media),
            content: 1,
        };
        let mut engine = Engine::new(Gpu::new("model-saved-again").unwrap()).unwrap();
        // How much of the 64×64 frame the ball covers.
        let covered = |engine: &mut Engine| {
            let spec = FrameSpec::exact(
                Ticks::ZERO,
                Output {
                    width: 64,
                    height: 64,
                    display: 0,
                    headroom: 1.,
                    crop: None,
                },
            );
            let deadline = Instant::now() + Duration::from_secs(60);
            loop {
                let trace = Arc::new(std::sync::Mutex::new(Trace::default()));
                match engine.frame(&scene, spec, None, &Default::default(), true, trace) {
                    Ok(Some(sub)) => {
                        sub.commit();
                        sub.complete().unwrap();
                        if !sub.stand_ins {
                            assert!(sub.failures.is_empty(), "{:?}", sub.failures);
                            return sub
                                .pixels()
                                .iter()
                                .filter(|p| p.iter().sum::<f64>() > 0.05)
                                .count();
                        }
                    }
                    Ok(None) => {}
                    Err(e) => panic!("{e:#}"),
                }
                assert!(Instant::now() < deadline, "the frame never settled");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        let whole = covered(&mut engine);
        assert!(whole > 200, "the ball is in the picture: {whole} pixels");
        // Another app saves a much flatter ball over it.
        std::fs::write(&path, glb(0.2)).unwrap();
        // Stamps are looked at again after `MEDIA_RECHECK`.
        for seen in &mut engine.media_seen {
            seen.looked = seen
                .looked
                .checked_sub(crate::render_cache::MEDIA_RECHECK * 2)
                .unwrap();
        }
        let flat = covered(&mut engine);
        assert!(
            flat * 2 < whole,
            "the saved file is drawn: {flat} pixels, {whole} before"
        );
    }

    /// Zooming and panning a paused Full-resolution viewer reuses the cached
    /// whole-composition surface directly in `viewer.metal` with zero
    /// `pm_render` re-renders, even across `forget_presenter` (`retarget`).
    #[test]
    fn zooming_and_panning_a_paused_full_frame_reuses_whole_composition_without_rerendering() {
        let dir = tempfile::tempdir().unwrap();
        let scene = scene(&stripes(dir.path()));
        let mut engine = Engine::new(Gpu::new("zoom-pan-whole-hit").unwrap()).unwrap();
        let fit = Output {
            width: 64,
            height: 36,
            display: 0,
            headroom: 1.,
            crop: None,
        };
        let fit_spec = FrameSpec {
            moment: Moment::Paused,
            scale: FrameSpec::paused_full_scale(&scene, &fit),
            exact: false,
            ..FrameSpec::exact(Ticks::ZERO, fit)
        };
        assert!(fit_spec.scale > 1., "Fit should settle at comp_size");
        // Settle the Fit whole-composition frame once.
        let trace = Arc::new(std::sync::Mutex::new(Trace::default()));
        let sub = engine
            .frame_settled(&scene, fit_spec, None, &Default::default(), true, trace)
            .unwrap()
            .unwrap();
        sub.commit();
        sub.complete().unwrap();

        // Simulate a sequence of zoomed & panned crops (including >100% zoom)
        // and a presenter retarget (`forget_presenter`). Every single frame
        // must hit the cached whole-composition surface with zero pm_render.
        let crops = [
            (64, 36, 0, 0, 128, 72),
            (64, 36, 32, 18, 128, 72),
            (64, 36, 64, 36, 128, 72),
            (64, 36, 100, 50, 256, 144),
            (64, 36, 180, 90, 512, 288),
            (64, 36, 16, 8, 192, 108),
        ];
        for (i, (w, h, x, y, cw, ch)) in crops.into_iter().enumerate() {
            if i == 2 {
                // Simulate layer swap on retarget: whole surface must stay cached.
                engine.forget_presenter(0);
            }
            let out = Output {
                width: w,
                height: h,
                display: 0,
                headroom: 1.,
                crop: Some(crate::policy::Crop {
                    x,
                    y,
                    canvas_width: cw,
                    canvas_height: ch,
                }),
            };
            let spec = FrameSpec {
                moment: Moment::Paused,
                scale: 1.,
                exact: false,
                ..FrameSpec::exact(Ticks::ZERO, out)
            };
            let trace = Arc::new(std::sync::Mutex::new(Trace::default()));
            let sub = engine
                .frame(&scene, spec, None, &Default::default(), true, trace.clone())
                .unwrap()
                .unwrap();
            sub.commit();
            sub.complete().unwrap();
            let t = trace.lock().unwrap();
            assert!(t.cache_hit, "step {i}: zoom/pan must hit cached whole surface");
            assert_eq!(
                t.render_start, 0.,
                "step {i}: zoom/pan must not invoke pm_render"
            );
            assert_eq!(sub.pixels().len(), (w * h) as usize);
        }
    }

    /// Starting directly zoomed in renders the whole composition once so
    /// subsequent pans and zooms hit VRAM cache with zero re-renders, while a
    /// document edit invalidates the cached whole surface and re-renders.
    #[test]
    fn starting_zoomed_in_renders_once_then_pans_from_cache_and_invalidates_on_edit() {
        let dir = tempfile::tempdir().unwrap();
        let scene1 = scene(&stripes(dir.path()));
        let mut engine = Engine::new(Gpu::new("zoom-pan-cold-start").unwrap()).unwrap();
        let make_spec = |x, y, cw, ch| FrameSpec {
            moment: Moment::Paused,
            scale: 1.,
            exact: false,
            ..FrameSpec::exact(
                Ticks::ZERO,
                Output {
                    width: 64,
                    height: 36,
                    display: 0,
                    headroom: 1.,
                    crop: Some(crate::policy::Crop {
                        x,
                        y,
                        canvas_width: cw,
                        canvas_height: ch,
                    }),
                },
            )
        };
        // First zoomed frame renders the whole composition once.
        let t0 = Arc::new(std::sync::Mutex::new(Trace::default()));
        let sub0 = engine
            .frame(
                &scene1,
                make_spec(20, 10, 256, 144),
                None,
                &Default::default(),
                true,
                t0.clone(),
            )
            .unwrap()
            .unwrap();
        sub0.commit();
        sub0.complete().unwrap();
        assert!(!t0.lock().unwrap().cache_hit);
        assert!(t0.lock().unwrap().render_start > 0.);

        // Panning and re-zooming immediately hit cache with zero pm_render.
        for (x, y, cw, ch) in [(40, 20, 256, 144), (80, 40, 384, 216), (0, 0, 128, 72)] {
            let t = Arc::new(std::sync::Mutex::new(Trace::default()));
            let sub = engine
                .frame(
                    &scene1,
                    make_spec(x, y, cw, ch),
                    None,
                    &Default::default(),
                    true,
                    t.clone(),
                )
                .unwrap()
                .unwrap();
            sub.commit();
            sub.complete().unwrap();
            let t = t.lock().unwrap();
            assert!(t.cache_hit, "pan/zoom ({x},{y},{cw},{ch}) must hit cache");
            assert_eq!(t.render_start, 0.);
        }

        // Document revision bump invalidates the cached whole surface.
        let scene2 = Scene {
            doc: Arc::new(pm_model::Document::new(
                scene1.doc.root().map(pm_model::Node::to_value),
                scene1.doc.revision() + 1,
            )),
            ..scene1.clone()
        };
        let t_edit = Arc::new(std::sync::Mutex::new(Trace::default()));
        let sub_edit = engine
            .frame(
                &scene2,
                make_spec(40, 20, 256, 144),
                None,
                &Default::default(),
                true,
                t_edit.clone(),
            )
            .unwrap()
            .unwrap();
        sub_edit.commit();
        sub_edit.complete().unwrap();
        assert!(
            !t_edit.lock().unwrap().cache_hit,
            "revision bump must invalidate whole surface"
        );
        assert!(t_edit.lock().unwrap().render_start > 0.);
    }
}
#[cfg(test)]
mod definitions_pending_tests {
    use super::DefinitionsPending;
    #[test]
    fn a_wait_names_the_extension_that_is_loading() {
        let loading = |list: &[(&str, &str)]| -> Vec<(String, String)> {
            list.iter()
                .map(|(id, name)| ((*id).into(), (*name).into()))
                .collect()
        };
        let line = |effects: &[&str], list: &[(&str, &str)]| {
            DefinitionsPending::new(effects, &loading(list)).to_string()
        };
        let both = [("deep-glow", "Deep Glow"), ("blur-kit", "Blur Kit")];
        assert_eq!(
            line(&["deep-glow.effect"], &both),
            "Deep Glow is loading (deep-glow.effect)"
        );
        assert_eq!(
            line(&["deep-glow.effect", "blur-kit.radial"], &both),
            "Deep Glow and Blur Kit are loading (deep-glow.effect, blur-kit.radial)"
        );
        // An effect registered under its extension's own id.
        assert_eq!(line(&["blur-kit"], &both), "Blur Kit is loading (blur-kit)");
        // An id that names no loading extension: everyone still loading.
        assert_eq!(
            line(&["glow"], &[("a", "A"), ("b", "B"), ("c", "C")]),
            "A, B and 1 more are loading (glow)"
        );
        // A prefix is a whole id, not part of one.
        assert_eq!(
            line(
                &["deep-glow-pop.effect"],
                &[
                    ("deep-glow", "Deep Glow"),
                    ("deep-glow-pop", "Deep Glow Pop")
                ]
            ),
            "Deep Glow Pop is loading (deep-glow-pop.effect)"
        );
        assert_eq!(
            line(&["x.y"], &[]),
            "the extensions this project uses are loading (x.y)"
        );
    }
}

#[cfg(test)]
mod text_grid_tests {
    use super::*;

    fn title(extra: &str) -> Scene {
        let project = format!(
            r##"{{"id":"P","compId":"C","w":1920,"h":1080,"fps":30,"dur":3,
            "layers":[{{"id":"T","type":"text","on":true,"from":0,"dur":3,{extra}}}]}}"##
        );
        Scene {
            doc: Arc::new(pm_model::Document::new(
                Some(pm_model::canonical::canonical_project(
                    pm_model::json::parse(&project).unwrap(),
                )),
                1,
            )),
            comp: "C".into(),
            media: Arc::default(),
            content: 1,
        }
    }
    #[test]
    fn native_text_grids_admit_only_bounded_static_titles() {
        let output = Output {
            width: 1429,
            height: 804,
            display: 0,
            headroom: 1.,
            crop: None,
        };
        let plain = title(r#""d":{"text":"Title"},"p":{},"fx":[],"masks":[]"#);
        assert!(FrameSpec::text_grid_scale(&plain, &output, 160 << 20).unwrap() > 1.);
        assert!(FrameSpec::text_grid_scale(&plain, &output, 32 << 20).is_none());
        for extra in [
            r#""type":"video""#,
            r#""fx":[{"id":"blur"}]"#,
            r#""masks":[{"id":"mask"}]"#,
            r#""mblur":true"#,
            r#""parent":"animated-parent""#,
            r#""matteSource":"footage""#,
            r#""p":{"position.x":{"v":0,"kf":[{"t":0,"v":1}]}}"#,
            r#""p":{"position.x":{"v":0,"expr":"time"}}"#,
            r#""d":{"animators":[{"id":"letters"}]}"#,
        ] {
            assert!(
                FrameSpec::text_grid_scale(&title(extra), &output, 160 << 20).is_none(),
                "{extra}"
            );
        }
    }
}

/// Whether a paused viewer keeps the decoders of the clips under its
/// playhead: only while this app is frontmost and not hidden, and memory is
/// not under pressure. Engine processes without an active app never do.
fn keep_paused_decoders() -> bool {
    if crate::memory::pressure() != crate::memory::Pressure::Normal {
        return false;
    }
    if std::env::var_os("PM_KEEP_PAUSED_DECODERS").is_some_and(|v| v == "0") {
        return false;
    }
    app_in_front()
}

fn app_in_front() -> bool {
    let app = objc2_app_kit::NSRunningApplication::currentApplication();
    app.isActive() && !app.isHidden()
}

#[cfg(all(test, feature = "kernel"))]
mod layer_drag_profile {
    use super::*;
    use std::sync::Mutex;

    mod fixture {
        include!("../../kernel/src/drag_fixture.rs");
    }

    #[test]
    fn one_active_title_in_a_639_layer_composition() {
        crate::font_warm::tests::with_test_fonts(|fonts| {
            if std::env::var_os("PM_PROFILE_DRAG_BASELINE").is_some() {
                eprintln!("Before setup reuse");
                profile_drag(fonts.sibling(), false);
                eprintln!("After setup reuse");
            }
            profile_drag(fonts, true);
        });
    }

    #[test]
    fn inactive_studio_layers_do_not_attach_or_draw_even_at_final_quality() {
        use pm_scene3d::{schema::Role, service::new_layer};
        use serde_json::json;

        let mut comp = json!({"id":"test","w":64,"h":64,"fps":30,"dur":30,"layers":[]});
        let mut object = new_layer(
            &comp, "sphere", "Sphere", Role::Object,
            json!({"object":{"source":{"primitive":"sphere"}}}), json!({}), true, None, 0.,
        ).unwrap();
        object["from"] = json!(1);
        object["dur"] = json!(1);
        let mut disabled = object.clone();
        disabled["id"] = json!("disabled");
        disabled["from"] = json!(0);
        disabled["dur"] = json!(4);
        disabled["on"] = json!(false);
        comp["layers"] = json!([object, disabled]);
        let project = json!({"id":"inactive-studio","compId":"test","comps":{"test":comp},"assets":{}});
        let scene = Scene {
            doc: pm_kernel::DocumentStore::new_untitled(
                pm_model::json::parse(&project.to_string()).unwrap(),
            ).snapshot().document,
            comp: "test".into(),
            media: Default::default(),
            content: 1,
        };
        let mut engine = Engine::new(Gpu::new("inactive-studio").unwrap()).unwrap();
        engine.studio_preview(crate::studio::Preview::Final);
        let draw_inactive = |engine: &mut Engine, t: Ticks| {
            assert!(!engine.draws_studio(&scene, t));
            let spec = FrameSpec::exact(t, Output {
                width: 64, height: 64, display: 0, headroom: 1., crop: None,
            });
            let frame = engine.frame(
                &scene, spec, None, &Default::default(), false,
                Arc::new(Mutex::new(Trace::default())),
            ).unwrap().unwrap();
            frame.commit();
            frame.complete().unwrap();
            assert_eq!(engine.renderer.studio_counters(), Default::default());
        };
        draw_inactive(&mut engine, Ticks::ZERO);
        assert!(engine.studio_source.is_none());
        engine.studio_preview(crate::studio::Preview::Fast);
        engine.sync_studio(&scene, Ticks::from_whole_seconds(1)).unwrap();
        assert!(engine.studio_source.is_some());
        let registrations = engine.effects_registered;
        // It stays for a while, for when playback comes back to it.
        draw_inactive(&mut engine, Ticks::from_whole_seconds(3));
        assert!(engine.studio_source.is_some());
        draw_inactive(&mut engine, Ticks::from_whole_seconds(20));
        assert!(engine.studio_source.is_none());
        assert_eq!(engine.effects_registered, registrations);
    }

    #[test]
    fn studio_zoom_and_pan_crop_the_same_picture_as_fit() {
        use pm_scene3d::{schema::Role, service::new_layer};
        use serde_json::json;

        let mut comp = json!({"id":"test","w":128,"h":72,"fps":30,"dur":1,"layers":[]});
        let object = new_layer(
            &comp, "sphere", "Sphere", Role::Object,
            json!({"object":{"source":{"primitive":"sphere"}}}), json!({}), true, None, 0.,
        ).unwrap();
        comp["layers"] = json!([object]);
        let project = json!({"id":"studio-zoom","compId":"test","comps":{"test":comp},"assets":{}});
        let scene = Scene {
            doc: pm_kernel::DocumentStore::new_untitled(
                pm_model::json::parse(&project.to_string()).unwrap(),
            ).snapshot().document,
            comp: "test".into(),
            media: Default::default(),
            content: 1,
        };
        let mut engine = Engine::new(Gpu::new("studio-zoom").unwrap()).unwrap();
        engine.studio_preview(crate::studio::Preview::Fast);
        let draw = |engine: &mut Engine, output, moment| {
            let spec = FrameSpec { exact: false, moment, ..FrameSpec::exact(Ticks::ZERO, output) };
            let trace = Arc::new(Mutex::new(Trace::default()));
            let frame = engine.frame(&scene, spec, None, &Default::default(), true, trace.clone())
                .unwrap().unwrap();
            assert!(frame.failures.is_empty(), "{:?}", frame.failures);
            frame.commit();
            frame.complete().unwrap();
            let cached = trace.lock().unwrap().cache_hit;
            (frame.pixels(), cached)
        };
        let fit = Output { width: 128, height: 72, display: 0, headroom: 1., crop: None };
        let (reference, _) = draw(&mut engine, fit, Moment::Paused);
        assert!(reference.windows(2).any(|p| p[0] != p[1]));
        for moment in [Moment::Paused, Moment::Scrub, Moment::Playing] {
            // A cold zoom cannot rely on an already cached Fit surface.
            engine.clear_cache();
            for (x, y) in [(0, 0), (45, 18), (64, 36)] {
                let output = Output {
                    width: 64, height: 36,
                    crop: Some(crate::policy::Crop { x, y, canvas_width: 128, canvas_height: 72 }),
                    ..fit
                };
                let (pixels, cached) = draw(&mut engine, output, moment);
                let error = pixels.iter().enumerate().map(|(i, pixel)| {
                    let index = (y as usize + i / 64) * 128 + x as usize + i % 64;
                    (pixel[0] - reference[index][0]).abs()
                }).fold(0.0_f64, f64::max);
                assert!(error < 0.005, "{moment:?} crop ({x},{y}) error {error}");
                if x != 0 && moment == Moment::Paused {
                    assert!(cached, "panning should reuse the full 3D frame");
                }
            }
            // At 400%, a fresh render into a non-16:9 viewport must agree
            // with a crop of the full frame already held by the viewer.
            let zoom = Output {
                width: 80, height: 64,
                crop: Some(crate::policy::Crop {
                    x: 156, y: 110, canvas_width: 512, canvas_height: 288,
                }),
                ..fit
            };
            let (warm, cached) = draw(&mut engine, zoom, moment);
            assert!(cached, "{moment:?} should reuse the same canvas at 400%");
            engine.clear_cache();
            let (cold, cached) = draw(&mut engine, zoom, moment);
            assert!(!cached);
            assert!(cold.iter().zip(&warm).all(|(a, b)| (a[0] - b[0]).abs() < 0.005));
        }
    }

    #[test]
    fn studio_camera_motion_keeps_the_document_source() {
        use crate::studio::SceneSource;
        use pm_scene3d::{schema::Role, service::new_layer};
        use serde_json::json;

        let mut comp = json!({"id":"test","w":64,"h":64,"fps":30,"dur":1,"layers":[]});
        let object = new_layer(
            &comp, "sphere", "Sphere", Role::Object,
            json!({"object":{"source":{"primitive":"sphere"}}}), json!({}), true, None, 0.,
        ).unwrap();
        comp["layers"] = json!([object]);
        let project = json!({"id":"studio-camera-cache","compId":"test","comps":{"test":comp},"assets":{}});
        let scene = Scene {
            doc: pm_kernel::DocumentStore::new_untitled(
                pm_model::json::parse(&project.to_string()).unwrap(),
            ).snapshot().document,
            comp: "test".into(),
            media: Default::default(),
            content: 1,
        };
        let mut engine = Engine::new(Gpu::new("studio-camera-cache").unwrap()).unwrap();
        engine.studio_preview(crate::studio::Preview::Fast);
        engine.sync_studio(&scene, Ticks::ZERO).unwrap();
        let source = engine.studio_source.clone().unwrap();
        let effects_registered = engine.effects_registered;
        let request = crate::studio::SceneRequest {
            composition: scene.comp.clone(), revision: scene.doc.revision(),
            ticks: 0, width: 64, height: 64,
            still: None,
        };

        for x in [1., 2.] {
            engine.studio_camera(Some(crate::studio::FreeView {
                eye: [x, 2., 5.], target: [0.; 3], zoom: 1., ortho: false, roll: 0.,
            }).into());
            engine.sync_studio(&scene, Ticks::ZERO).unwrap();
            assert!(Arc::ptr_eq(engine.studio_source.as_ref().unwrap(), &source));
            assert_eq!(engine.effects_registered, effects_registered);
            let input = source.scene(&request).unwrap();
            assert_eq!(input.scene.camera.position.x, x as f32);
            assert!(!input.instances.is_empty());
        }

        // Preview-tier transitions (Paused Refine <-> Playing Playback <-> Scrub Live)
        // must reuse the same ViewerSource/DocumentSource and never re-register effects.
        for preview in [
            crate::studio::Preview::Refine,
            crate::studio::Preview::Playback,
            crate::studio::Preview::Live,
            crate::studio::Preview::Refine,
            crate::studio::Preview::Final,
        ] {
            engine.studio_preview(preview);
            engine.sync_studio(&scene, Ticks::ZERO).unwrap();
            assert!(
                Arc::ptr_eq(engine.studio_source.as_ref().unwrap(), &source),
                "preview transition to {preview:?} rebuilt ViewerSource"
            );
            assert_eq!(engine.effects_registered, effects_registered);
        }
    }

    #[test]
    fn fly_camera_over_316_active_plane_layers() {
        crate::font_warm::tests::with_test_fonts(fly_profile);
    }

    fn fly_profile(fonts: pm_render::text::host::RenderFonts) {
        use serde_json::json;

        let journal = tempfile::tempdir().unwrap();
        let (_actor, kernel) = fixture::open(journal.path().to_owned());
        let published = kernel.published(fixture::PROJECT).unwrap();
        let comp = published.snapshot.render_comp();
        let mut root: serde_json::Value =
            serde_json::from_str(&pm_model::json::to_canonical_string(
                &published.snapshot.document.root().unwrap().to_value(),
            ))
            .unwrap();
        let composition = if root["layers"].is_array() {
            &mut root
        } else {
            &mut root["comps"][&comp]
        };
        let layers = composition["layers"].as_array_mut().unwrap();
        assert_eq!(layers.len(), 639);
        for (i, l) in layers
            .iter_mut()
            .filter(|l| l["group"] == "group0")
            .enumerate()
        {
            l["p"]["position.x"]["v"] = json!(75 + (i % 17) * 105);
            l["p"]["position.y"]["v"] = json!(55 + (i / 17) * 53);
            l["compat"] = json!(2);
            if l["type"] == "shader" {
                l["d"]["code"] = json!("void main() { fragColor = vec4(1.); }");
                l["d"]["w"] = json!(120);
                l["d"]["h"] = json!(32);
            }
        }
        layers.insert(0, json!({
            "id":"fly-camera", "type":"extension", "threeD":true, "on":true,
            "from":0, "dur":103, "p":{"position.z":{"v":7.}},
            "d":{"definition":"powermove.3d.camera","data":{"camera":{"projection":"perspective","p":{}}}}
        }));
        let scene = Scene {
            doc: Arc::new(pm_model::Document::new(
                Some(pm_model::json::parse(&root.to_string()).unwrap()),
                1,
            )),
            comp,
            media: Default::default(),
            content: 1,
        };
        let mut engine = Engine::new(Gpu::new("316-plane-fly-camera").unwrap()).unwrap();
        engine.set_fonts(fonts);
        let spec = FrameSpec {
            exact: false,
            ..FrameSpec::exact(
                Ticks::new(pm_protocol::common::TICKS_PER_SECOND * 19 / 10).unwrap(),
                Output {
                    width: 1920,
                    height: 1080,
                    display: 0,
                    headroom: 1.,
                    crop: None,
                },
            )
        };
        let draw = |engine: &mut Engine, spec, read: bool| {
            let trace = Arc::new(Mutex::new(Trace::default()));
            let start = Instant::now();
            let sub = engine
                .frame(&scene, spec, None, &Default::default(), read, trace.clone())
                .unwrap()
                .expect("a render submission");
            assert!(sub.failures.is_empty(), "{:?}", sub.failures);
            let encode = start.elapsed().as_secs_f64() * 1000.;
            sub.commit();
            sub.complete().unwrap();
            let wall = start.elapsed().as_secs_f64() * 1000.;
            let trace = trace.lock().unwrap();
            let render = (trace.render_submitted - trace.render_start) * 1000.;
            ([encode, render, wall], read.then(|| sub.pixels()))
        };
        for (name, scale) in [("Quarter", 0.25), ("Full", 1.)] {
            let spec = FrameSpec { scale, ..spec };
            let move_camera = |engine: &mut Engine, i| {
                let x = f64::from(i) * 0.015;
                engine.studio_camera(
                    Some(crate::studio::FreeView {
                        eye: [x, 0.2, 7.],
                        target: [x * 0.6, 0., 0.],
                        zoom: 1.,
                        ortho: false,
                        roll: 0.,
                    })
                    .into(),
                );
            };
            engine.camera_motion = true;
            move_camera(&mut engine, 0);
            draw(&mut engine, spec, false);
            let samples: Vec<_> = (1..=20)
                .map(|i| {
                    move_camera(&mut engine, i);
                    draw(&mut engine, spec, false).0
                })
                .collect();
            eprintln!("{name} Fly at 1.9 s");
            fixture::report(
                ["CPU encode", "pm-render", "through GPU completion"],
                &samples,
            );

            engine.camera_motion = false;
            let settled = FrameSpec {
                settled: true,
                ..spec
            };
            let (elapsed, pixels) = draw(&mut engine, settled, true);
            let pixels = pixels.unwrap();
            assert!(pixels.iter().filter(|p| p[0] > 0.1).count() > 100);
            let mut digest = blake3::Hasher::new();
            for pixel in &pixels {
                for c in pixel {
                    digest.update(&c.to_bits().to_le_bytes());
                }
            }
            eprintln!(
                "{name} settled {:.3} ms, pixel digest {}",
                elapsed[2],
                digest.finalize()
            );
            let exact = draw(
                &mut engine,
                FrameSpec {
                    exact: true,
                    ..settled
                },
                true,
            )
            .1
            .unwrap();
            assert!(
                pixels == exact,
                "{name} settled pixels differ from the exact frame"
            );

            engine.studio_camera(crate::studio::ViewCamera::Active);
            let samples: Vec<_> = (0..20)
                .map(|i| {
                    let time = Ticks::new(
                        spec.time.get() + i * pm_protocol::common::TICKS_PER_SECOND / 30,
                    )
                    .unwrap();
                    draw(
                        &mut engine,
                        FrameSpec {
                            time,
                            moment: Moment::Scrub,
                            ..spec
                        },
                        false,
                    )
                    .0
                })
                .collect();
            eprintln!("{name} scrub with the authored camera");
            fixture::report(
                ["CPU encode", "pm-render", "through GPU completion"],
                &samples,
            );
        }
    }

    fn profile_drag(fonts: pm_render::text::host::RenderFonts, reuse_setup: bool) {
        let journal = tempfile::tempdir().unwrap();
        let (_actor, kernel) = fixture::open(journal.path().to_owned());
        let mut engine = Engine::new(Gpu::new("639-layer-drag").unwrap()).unwrap();
        engine.set_fonts(fonts);
        let scene = |p: &pm_kernel::Published| Scene {
            doc: p.snapshot.document.clone(),
            comp: p.snapshot.render_comp(),
            media: Default::default(),
            content: p.snapshot.doc_id,
        };
        let spec = FrameSpec {
            exact: false,
            moment: Moment::Scrub,
            ..FrameSpec::exact(
                Ticks::new((fixture::TIME * pm_protocol::common::TICKS_PER_SECOND as f64) as i64)
                    .unwrap(),
                Output {
                    width: 1555,
                    height: 875,
                    display: 0,
                    headroom: 1.,
                    crop: None,
                },
            )
        };
        let ms = |d: Duration| d.as_secs_f64() * 1000.;
        let frame = |engine: &mut Engine, scene: &Scene, spec| {
            let trace = Arc::new(Mutex::new(Trace::default()));
            let start = Instant::now();
            let submission = engine
                .frame(scene, spec, None, &Default::default(), false, trace.clone())
                .unwrap()
                .expect("a render submission");
            let encode = ms(start.elapsed());
            assert!(submission.failures.is_empty(), "{:?}", submission.failures);
            submission.commit();
            submission.complete().unwrap();
            let trace = trace.lock().unwrap();
            (
                encode,
                (trace.render_submitted - trace.render_start) * 1000.,
            )
        };
        let initial = kernel.published(fixture::PROJECT).unwrap();
        let edition = initial.snapshot.document.edition();
        frame(
            &mut engine,
            &scene(&initial),
            FrameSpec {
                moment: Moment::Paused,
                ..spec
            },
        );
        let studio_content = engine.studio_content.clone();
        let tone_key = engine.hdr.as_ref().unwrap().0.clone();
        let effects_registered = engine.effects_registered;
        let mut samples = Vec::new();
        fixture::drag(&kernel, |p| {
            let start = Instant::now();
            assert!(p.only_transform_values_since(initial.snapshot.doc_id, initial.revision()));
            let scene = scene(&p);
            engine.reuse_scene_setup(&scene, reuse_setup.then_some(edition));
            engine.drag_frame = true;
            engine.sync_studio(&scene, spec.time).unwrap();
            engine.drag_frame = false;
            let sync = ms(start.elapsed());

            let hdr_start = Instant::now();
            engine.sync_hdr(&scene);
            let hdr = ms(hdr_start.elapsed());
            let (encode, render) = frame(&mut engine, &scene, spec);

            if reuse_setup {
                assert_eq!(engine.studio_content, studio_content);
                assert_eq!(engine.hdr.as_ref().unwrap().0, tone_key);
                assert_eq!(engine.effects_registered, effects_registered);
            }
            samples.push([
                ms(p.actor_work),
                ms(p.publication_work),
                sync,
                hdr,
                encode,
                render,
                ms(start.elapsed()),
            ]);
        });
        fixture::report(
            [
                "kernel actor",
                "kernel publish",
                "sync_studio",
                "HDR",
                "engine encode after sync",
                "pm-render",
                "through GPU completion",
            ],
            &samples,
        );
        if reuse_setup {
            fixture::assert_budget(&samples, [0, 1, 2, 3, 4, 5]);
            let released = scene(&kernel.published(fixture::PROJECT).unwrap());
            engine.reuse_scene_setup(&released, None);
            engine.sync_studio(&released, spec.time).unwrap();
            assert_eq!(engine.effects_registered, effects_registered + 1);
            assert_ne!(engine.studio_content, studio_content);
        }
    }

    #[test]
    fn camera_motion_uses_playback_sampling_even_when_paused_full() {
        let doc = Arc::new(pm_model::Document::new(
            Some(
                pm_model::json::parse(
                    r##"{"id":"p","compId":"c","w":1920,"h":1080,"fps":30,"dur":4,"bg":"#000000","assets":{},"comps":{},"layers":[]}"##,
                )
                .unwrap(),
            ),
            1,
        ));
        let scene = Scene {
            doc,
            comp: "c".into(),
            media: Default::default(),
            content: 1,
        };
        let mut engine = Engine::new(Gpu::new("camera-motion-sampling").unwrap()).unwrap();
        engine.studio_camera(
            Some(crate::studio::FreeView {
                eye: [0., 0., 6.],
                target: [0., 0., 0.],
                zoom: 1.,
                ortho: false,
                roll: 0.,
            })
            .into(),
        );
        let spec = FrameSpec {
            exact: false,
            settled: true,
            scale: 1.,
            ..FrameSpec::exact(
                Ticks::ZERO,
                Output {
                    width: 1920,
                    height: 1080,
                    display: 0,
                    headroom: 1.,
                    crop: None,
                },
            )
        };
        assert!(spec.final_picture(&scene));
        engine.camera_motion = true;
        assert_eq!(
            engine.frame_sampling(&scene, &spec),
            pm_render::sampling::Sampling::Playback
        );
        engine.camera_motion = false;
        assert_eq!(
            engine.frame_sampling(&scene, &spec),
            pm_render::sampling::Sampling::Final
        );
    }
}

#[cfg(test)]
mod playback_prepare_tests {
    use super::*;

    #[test]
    fn playback_reserves_a_still_share_and_redistributes_idle_video_capacity() {
        let (frame, image, decoder, vector, pool, text) = playback_cache_parts(true);
        assert_eq!(frame + image + decoder + vector + pool + text, 100);
        assert!(200_000_000 * image / 100 >= 24_908_912);
        let (f, i, d, v, p, t) = playback_cache_parts(false);
        assert_eq!(f + i + d + v + p + t, 100);
        assert!(i > image && v > vector && p > pool && f + d < frame + decoder);
        assert!(f > 0 && d > 0);
    }

    #[test]
    fn playback_can_keep_working_targets_and_stills_together() {
        let cache = (224 << 20) - 2 * 1920 * 1080 * 8;
        let (_, image, _, _, pool, _) = playback_cache_parts(false);
        let allowance = cache * pool / 100;
        assert!(playback_pool_budget(allowance, 0) >= 60 << 20);
        assert!(playback_pool_budget(allowance, 0) <= allowance);
        assert!(cache * image / 100 >= 25_000_000);

        let (_, video_image, _, _, video_pool, _) = playback_cache_parts(true);
        assert!(cache * video_image / 100 >= 25_000_000);
        assert!(playback_pool_budget(cache * video_pool / 100, 0) >= 60_000_000);
    }

    /// Targets, pyramids and the stills of the next cut stay within what the
    /// governor spares, and the stills' room is never the pool's.
    #[test]
    fn playback_targets_leave_the_next_cuts_stills_their_room() {
        // The engine's 12 parts of 14 of each budget (`pm_memory`).
        for (budget, spare) in [(224u64 << 20, 384u64 << 20), (384 << 20, 768 << 20)] {
            let stills = budget * 12 / 14 / 2;
            let targets = playback_target_budget(40 << 20, spare, 0);
            assert_eq!(targets, spare / 3 * 2);
            assert!(playback_pool_budget(targets, spare) <= targets);
            assert!(targets + stills <= spare);
        }
        assert_eq!(playback_target_budget(40 << 20, 0, 0), 40 << 20);
        // Frames waiting for their turn take from the targets, byte for byte.
        let (spare, uhd) = (768 << 20, 3840 * 2160 * 8);
        let waiting = waiting_bytes(6 * uhd, uhd, spare);
        assert_eq!(waiting, 5 * uhd - FRAME_CACHE_BYTES);
        assert_eq!(
            playback_target_budget(0, spare, waiting) + waiting,
            512 << 20
        );
        assert_eq!(waiting_bytes(12 * uhd, uhd, spare), spare / 3);
        // None waiting, no memory to spare: the grant pays, as for any frame.
        assert_eq!(waiting_bytes(3 * uhd, uhd, spare), 0);
        assert_eq!(waiting_bytes(6 * uhd, uhd, 0), 0);
        assert_eq!(playback_pool_budget(200 << 20, 0), 96 << 20);
    }

    #[test]
    fn large_playing_scene_prepares_an_upcoming_video() {
        let mut engine = Engine::new(Gpu::new("large playback preparation").unwrap()).unwrap();
        let mut layers = vec![serde_json::json!({"type":"shape","on":true,"from":0,"dur":4}); 500];
        layers.push(serde_json::json!({
            "type":"video","id":"upcoming","on":true,"from":1,"dur":2,"d":{"asset":"clip"}
        }));
        let project = serde_json::json!({
            "id":"root","w":64,"h":64,"fps":30,"dur":4,"layers":layers,
            "assets":{"clip":{"type":"video","w":64,"h":64}},
        });
        let scene = Scene {
            doc: Arc::new(pm_model::Document::new(
                Some(pm_model::json::parse(&project.to_string()).unwrap()),
                1,
            )),
            comp: "root".into(),
            media: Arc::new(pm_export::render::MediaPaths {
                paths: [(
                    "clip".into(),
                    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                        .join("../../../../engine/fixtures/h264-aac.mp4"),
                )]
                .into(),
                ..Default::default()
            }),
            content: 1,
        };
        assert!(large_scene(&scene));
        let output = Output {
            width: 64,
            height: 64,
            display: 0,
            headroom: 1.,
            crop: None,
        };
        let spec = FrameSpec {
            moment: Moment::Playing,
            exact: false,
            ..FrameSpec::exact(Ticks::ZERO, output)
        };
        assert!(engine.prepare(&scene, Ticks::ZERO, spec).is_empty());
        let prepared = engine.prepare(&scene, Ticks::from_whole_seconds(1), spec);
        assert_eq!(prepared.len(), 1);
        assert_eq!(prepared[0].0, "upcoming");
    }
}
