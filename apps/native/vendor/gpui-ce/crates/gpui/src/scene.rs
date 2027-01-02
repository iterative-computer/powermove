// todo("windows"): remove
#![cfg_attr(windows, allow(dead_code))]

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    AtlasTextureId, AtlasTile, Background, BackgroundTag, Bounds, ContentMask, Corners, Edges,
    Hsla, LinearColorStop, Pixels, Point, Radians, ScaledFilter, ScaledPixels, Size,
    bounds_tree::BoundsTree, point,
};
use smallvec::SmallVec;
use std::{
    fmt::Debug,
    iter::Peekable,
    ops::{Add, Range, Sub},
    rc::Rc,
    slice,
};

mod flatten;
mod plan;
pub use plan::*;
mod abi;
#[doc(hidden)]
pub use abi::{SCENE_BUFFER_LAYOUTS, SceneBufferLayout};

#[allow(non_camel_case_types, unused)]
#[expect(missing_docs)]
pub type PathVertex_ScaledPixels = PathVertex<ScaledPixels>;

#[expect(missing_docs)]
pub type DrawOrder = u32;

pub(crate) const DEFAULT_BORDER_DASHED_LENGTH: f32 = 2.0;
pub(crate) const DEFAULT_BORDER_DASHED_GAP: f32 = 1.0;

/// A boolean with the same four-byte representation in Rust and WGSL.
/// Scene structs use it over one-byte [`bool`] to keep the storage-buffer ABI explicit.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
#[repr(u32)]
pub enum ShaderBool {
    /// The flag is disabled.
    #[default]
    Disabled = 0,
    /// The flag is enabled.
    Enabled = 1,
}

impl ShaderBool {
    /// Returns this flag as a regular Rust boolean.
    pub fn is_enabled(self) -> bool {
        self == Self::Enabled
    }
}

impl From<bool> for ShaderBool {
    fn from(value: bool) -> Self {
        if value { Self::Enabled } else { Self::Disabled }
    }
}

#[derive(Default)]
#[expect(missing_docs)]
pub struct Scene {
    pub(crate) paint_operations: Vec<PaintOperation>,
    primitive_bounds: BoundsTree<ScaledPixels>,
    layer_stack: Vec<Option<DrawOrder>>,
    filter_depth: usize,
    pub shadows: Vec<Shadow>,
    pub quads: Vec<Quad>,
    pub paths: Vec<Path<ScaledPixels>>,
    pub underlines: Vec<Underline>,
    pub monochrome_sprites: Vec<MonochromeSprite>,
    pub subpixel_sprites: Vec<SubpixelSprite>,
    pub polychrome_sprites: Vec<PolychromeSprite>,
    pub surfaces: Vec<PaintSurface>,
    surface_opacities: Vec<f32>,
    pub backdrop_filters: Vec<BackdropFilter>,
    pub filter_boundaries: Vec<FilterBoundary>,
    /// Which of `filter_boundaries` mark a group drawn in place (P-FLAT-OPACITY).
    flat_boundaries: Vec<bool>,
    render_plan: ScenePlan,
    is_finished: bool,
    /// Where the window's origin stands on its surface: past the margin its
    /// shadow is drawn in (`Window::set_outer_margin`). Everything recorded
    /// stays in the window's coordinates; only what `finish` hands to the
    /// renderer moves.
    pub(crate) origin: Point<ScaledPixels>,
}

#[expect(missing_docs)]
impl Scene {
    pub fn clear(&mut self) {
        self.origin = Point::default();
        self.paint_operations.clear();
        self.primitive_bounds.clear();
        self.layer_stack.clear();
        self.filter_depth = 0;
        self.paths.clear();
        self.shadows.clear();
        self.quads.clear();
        self.underlines.clear();
        self.monochrome_sprites.clear();
        self.subpixel_sprites.clear();
        self.polychrome_sprites.clear();
        self.surfaces.clear();
        self.surface_opacities.clear();
        self.backdrop_filters.clear();
        self.filter_boundaries.clear();
        self.flat_boundaries.clear();
        self.render_plan.clear();
        self.is_finished = false;
    }

    pub fn len(&self) -> usize {
        self.paint_operations.len()
    }

    pub fn push_layer(&mut self, bounds: Bounds<ScaledPixels>) {
        self.is_finished = false;
        let order = self.primitive_bounds.insert(bounds);
        self.layer_stack.push(Some(order));
        self.paint_operations
            .push(PaintOperation::StartLayer(bounds));
    }

    pub fn pop_layer(&mut self) {
        self.is_finished = false;
        self.layer_stack.pop();
        self.paint_operations.push(PaintOperation::EndLayer);
    }

    /// Raise the draw-order floor so every primitive inserted afterwards sorts above everything
    /// inserted before. Called before painting deferred draws so overlays (tooltips, popovers,
    /// drag images) sort above the main scene — and a deferred backdrop's order can't fall inside
    /// a content-filter (`filter`) order range left behind by the main scene.
    pub fn raise_order_floor(&mut self) {
        self.is_finished = false;
        let floor = self.primitive_bounds.max_order() + 1;
        self.primitive_bounds.set_order_floor(floor);
    }

    pub(crate) fn is_in_filter_group(&self) -> bool {
        self.filter_depth > 0
    }

    pub fn insert_primitive(&mut self, primitive: impl Into<Primitive>) {
        let mut primitive = primitive.into();
        self.is_finished = false;

        // Cached glyph batches may have been recorded outside isolation. The monochrome
        // pipeline also accepts RGB atlas masks and provides a scalar-alpha fallback.
        if self.is_in_filter_group()
            && let Primitive::SubpixelSprite(sprite) = primitive
        {
            primitive = Primitive::MonochromeSprite(MonochromeSprite {
                order: sprite.order,
                padding: sprite.padding,
                bounds: sprite.bounds,
                content_mask: sprite.content_mask,
                color: sprite.color,
                tile: sprite.tile,
                transformation: sprite.transformation,
            });
        }

        let clipped_bounds = primitive
            .bounds()
            .intersect(&primitive.content_mask().bounds);

        // Isolation boundaries stay paired even when their clipped region is empty.
        // Each marker sorts above prior content, and its order floor keeps following
        // content inside the intended group or after its closing marker.
        let is_filter_boundary = matches!(primitive, Primitive::FilterBoundary(_));

        if clipped_bounds.is_empty() && !is_filter_boundary {
            return;
        }

        let order = if is_filter_boundary {
            let order_bounds = if clipped_bounds.is_empty() {
                *primitive.bounds()
            } else {
                clipped_bounds
            };
            self.primitive_bounds.insert_above_all(order_bounds)
        } else {
            self.layer_stack
                .last()
                .copied()
                .flatten()
                .unwrap_or_else(|| self.primitive_bounds.insert(clipped_bounds))
        };
        match &mut primitive {
            Primitive::Shadow(shadow) => {
                shadow.order = order;
                self.shadows.push(*shadow);
            }
            Primitive::Quad(quad) => {
                quad.order = order;
                self.quads.push(*quad);
            }
            Primitive::Path(path) => {
                path.order = order;
                path.id = PathId(self.paths.len());
                self.paths.push(path.clone());
            }
            Primitive::Underline(underline) => {
                underline.order = order;
                self.underlines.push(*underline);
            }
            Primitive::MonochromeSprite(sprite) => {
                sprite.order = order;
                self.monochrome_sprites.push(*sprite);
            }
            Primitive::SubpixelSprite(sprite) => {
                sprite.order = order;
                self.subpixel_sprites.push(*sprite);
            }
            Primitive::PolychromeSprite(sprite) => {
                sprite.order = order;
                self.polychrome_sprites.push(*sprite);
            }
            Primitive::Surface(surface) => {
                surface.order = order;
                self.surfaces.push(surface.clone());
                self.surface_opacities.push(1.0);
            }
            Primitive::BackdropFilter(filter) => {
                filter.order = order;
                self.backdrop_filters.push(filter.clone());
            }
            Primitive::FilterBoundary(boundary) => {
                boundary.order = order;
                // Every boundary breaks active layer batching and starts a new order segment.
                self.layer_stack.fill(None);
                self.primitive_bounds.set_order_floor(order + 1);

                if boundary.is_start {
                    self.filter_depth += 1;
                } else {
                    self.filter_depth = self.filter_depth.saturating_sub(1);
                }

                self.filter_boundaries.push(boundary.clone());
            }
        }

        self.paint_operations
            .push(PaintOperation::Primitive(primitive));
    }

    /// A quad whose fill is asked for each time it reaches a scene: when it
    /// is painted, and whenever a cached view or a scroll layer holding it is
    /// replayed (P-LIVE-FILL). Unfilled, it keeps its place and draws nothing.
    pub(crate) fn insert_live_quad(&mut self, mut quad: Quad, fill: LiveFill) {
        self.is_finished = false;
        let clipped = quad.bounds.intersect(&quad.content_mask.bounds);
        if clipped.is_empty() {
            return;
        }
        quad.order = self
            .layer_stack
            .last()
            .copied()
            .flatten()
            .unwrap_or_else(|| self.primitive_bounds.insert(clipped));
        self.push_live_quad(quad, fill);
    }

    /// Draws `quad` in its fill now, at the order it has.
    fn push_live_quad(&mut self, quad: Quad, fill: LiveFill) {
        if let Some(background) = (fill.0)().filter(|b| !b.is_transparent()) {
            self.quads.push(Quad {
                background: background.into(),
                border_color: background.opacity(0.).into(),
                ..quad
            });
        }
        self.paint_operations.push(PaintOperation::Live(quad, fill));
    }

    pub fn replay(&mut self, range: Range<usize>, prev_scene: &Scene) {
        self.replay_layers(range, prev_scene, |_, _| false);
    }

    /// Copies a cached view's operations from the last frame. `layer` is called
    /// with `None` to probe whether a scroll layer needs shifting (returning
    /// `true` if so), and with `Some(scene)` to insert shifted ops. When no
    /// scroll layer in `range` needs shifting and the scene is outside active
    /// layers and filter groups, replays the slice in one linear pass preserving
    /// its precomputed relative draw orders instead of re-inserting every
    /// primitive into `primitive_bounds` (Powermove P-FAST-REPLAY).
    pub(crate) fn replay_layers(
        &mut self,
        range: Range<usize>,
        prev_scene: &Scene,
        mut layer: impl FnMut(crate::scroll_layer::ScrollLayerKey, Option<&mut Scene>) -> bool,
    ) {
        let ops = &prev_scene.paint_operations[range.clone()];
        if self.layer_stack.is_empty()
            && self.filter_depth == 0
            && self.try_fast_replay(ops, &mut layer)
        {
            return;
        }
        let mut skipping = 0usize;
        for operation in ops {
            match operation {
                PaintOperation::ScrollLayerStart(key) => {
                    if skipping > 0 {
                        skipping += 1;
                        continue;
                    }
                    self.paint_operations.push(PaintOperation::ScrollLayerStart(*key));
                    if layer(*key, Some(self)) {
                        skipping = 1;
                    }
                }
                PaintOperation::ScrollLayerEnd => {
                    if skipping > 0 {
                        skipping -= 1;
                        if skipping > 0 {
                            continue;
                        }
                    }
                    self.paint_operations.push(PaintOperation::ScrollLayerEnd);
                }
                _ if skipping > 0 => {}
                op => self.insert_operation(op.clone()),
            }
        }
    }

    fn try_fast_replay(
        &mut self,
        ops: &[PaintOperation],
        layer: &mut impl FnMut(crate::scroll_layer::ScrollLayerKey, Option<&mut Scene>) -> bool,
    ) -> bool {
        let mut min_order = DrawOrder::MAX;
        let mut max_order = 0u32;
        let mut has_filter_boundary = false;
        let mut layer_depth = 0i32;
        let mut filter_depth = 0i32;
        let mut union_bounds: Option<Bounds<ScaledPixels>> = None;

        for op in ops {
            match op {
                PaintOperation::ScrollLayerStart(key) => {
                    if layer(*key, None) {
                        return false;
                    }
                }
                PaintOperation::ScrollLayerEnd => {}
                PaintOperation::StartLayer(_) => {
                    layer_depth += 1;
                }
                PaintOperation::EndLayer => {
                    layer_depth -= 1;
                    if layer_depth < 0 {
                        return false;
                    }
                }
                PaintOperation::Live(quad, _) => {
                    min_order = min_order.min(quad.order);
                    max_order = max_order.max(quad.order);
                    let clipped = quad.bounds.intersect(&quad.content_mask.bounds);
                    union_bounds = Some(union_bounds.map_or(clipped, |acc| acc.union(&clipped)));
                }
                PaintOperation::Primitive(primitive) => {
                    let order = primitive.order();
                    min_order = min_order.min(order);
                    max_order = max_order.max(order);
                    let clipped = primitive
                        .bounds()
                        .intersect(&primitive.content_mask().bounds);
                    let order_bounds = match primitive {
                        Primitive::FilterBoundary(boundary) => {
                            has_filter_boundary = true;
                            if boundary.is_start {
                                filter_depth += 1;
                            } else {
                                filter_depth -= 1;
                                if filter_depth < 0 {
                                    return false;
                                }
                            }
                            if clipped.is_empty() {
                                *primitive.bounds()
                            } else {
                                clipped
                            }
                        }
                        _ => {
                            if clipped.is_empty() {
                                continue;
                            }
                            clipped
                        }
                    };
                    union_bounds = Some(match union_bounds {
                        Some(acc) => acc.union(&order_bounds),
                        None => order_bounds,
                    });
                }
            }
        }

        if layer_depth != 0 || filter_depth != 0 {
            return false;
        }

        self.is_finished = false;
        if min_order == DrawOrder::MAX {
            self.paint_operations.extend(ops.iter().cloned());
            return true;
        }

        let union_bounds = union_bounds.unwrap_or_default();
        let base = if has_filter_boundary {
            (self.primitive_bounds.max_order() + 1).max(self.primitive_bounds.order_floor())
        } else {
            (self.primitive_bounds.find_max_ordering(&union_bounds) + 1)
                .max(self.primitive_bounds.order_floor())
        };
        let new_max = base + (max_order - min_order);
        self.primitive_bounds.insert_summary(union_bounds, new_max);
        if has_filter_boundary {
            self.primitive_bounds.set_order_floor(new_max + 1);
        }

        self.paint_operations.reserve(ops.len());
        for op in ops {
            match op {
                PaintOperation::Primitive(primitive) => {
                    let mut primitive = primitive.clone();
                    let order = base + (primitive.order() - min_order);
                    match &mut primitive {
                        Primitive::Shadow(shadow) => {
                            shadow.order = order;
                            self.shadows.push(*shadow);
                        }
                        Primitive::Quad(quad) => {
                            quad.order = order;
                            self.quads.push(*quad);
                        }
                        Primitive::Path(path) => {
                            path.order = order;
                            path.id = PathId(self.paths.len());
                            self.paths.push(path.clone());
                        }
                        Primitive::Underline(underline) => {
                            underline.order = order;
                            self.underlines.push(*underline);
                        }
                        Primitive::MonochromeSprite(sprite) => {
                            sprite.order = order;
                            self.monochrome_sprites.push(*sprite);
                        }
                        Primitive::SubpixelSprite(sprite) => {
                            sprite.order = order;
                            self.subpixel_sprites.push(*sprite);
                        }
                        Primitive::PolychromeSprite(sprite) => {
                            sprite.order = order;
                            self.polychrome_sprites.push(*sprite);
                        }
                        Primitive::Surface(surface) => {
                            surface.order = order;
                            self.surfaces.push(surface.clone());
                            self.surface_opacities.push(1.0);
                        }
                        Primitive::BackdropFilter(filter) => {
                            filter.order = order;
                            self.backdrop_filters.push(filter.clone());
                        }
                        Primitive::FilterBoundary(boundary) => {
                            boundary.order = order;
                            self.filter_boundaries.push(boundary.clone());
                        }
                    }
                    self.paint_operations
                        .push(PaintOperation::Primitive(primitive));
                }
                PaintOperation::Live(quad, fill) => {
                    let order = base + (quad.order - min_order);
                    self.push_live_quad(Quad { order, ..*quad }, fill.clone());
                }
                other => self.paint_operations.push(other.clone()),
            }
        }
        true
    }

    /// Inserts one recorded operation (a primitive or a layer bound).
    pub(crate) fn insert_operation(&mut self, operation: PaintOperation) {
        match operation {
            PaintOperation::Primitive(primitive) => self.insert_primitive(primitive),
            PaintOperation::StartLayer(bounds) => self.push_layer(bounds),
            PaintOperation::EndLayer => self.pop_layer(),
            PaintOperation::Live(quad, fill) => self.insert_live_quad(quad, fill),
            marker => self.paint_operations.push(marker),
        }
    }

    /// The operations painted since `start`, taken out of this scene (a
    /// scroll layer paints into a scene of its own, then keeps them).
    pub(crate) fn take_operations(&mut self) -> Vec<PaintOperation> {
        std::mem::take(&mut self.paint_operations)
    }

    pub fn finish(&mut self) {
        self.shadows.sort_by_key(|shadow| shadow.order);
        self.quads.sort_by_key(|quad| quad.order);
        self.paths.sort_by_key(|path| path.order);
        self.underlines.sort_by_key(|underline| underline.order);
        self.monochrome_sprites
            .sort_by_key(|sprite| (sprite.order, sprite.tile.tile_id));
        self.subpixel_sprites
            .sort_by_key(|sprite| (sprite.order, sprite.tile.tile_id));
        self.polychrome_sprites
            .sort_by_key(|sprite| (sprite.order, sprite.tile.tile_id));
        self.surfaces.sort_by_key(|surface| surface.order);
        self.surface_opacities.resize(self.surfaces.len(), 1.0);
        self.backdrop_filters.sort_by_key(|filter| filter.order);
        // Markers normally get distinct, monotonically-increasing orders (children overlap
        // their group bounds and so sort strictly between the start and end). The `!is_start`
        // tiebreak only matters for a degenerate empty group whose start and end tie: it keeps
        // the start (false = 0) ahead of the end (true = 1) so the pair stays well-formed.
        self.filter_boundaries
            .sort_by_key(|boundary| (boundary.order, !boundary.is_start));
        self.flatten_opacity_groups();
        self.place();
        let commands = std::mem::take(&mut self.render_plan.commands);
        self.render_plan = ScenePlan::build(self, commands);
        self.is_finished = true;
    }

    /// Moves what the renderer draws to the window's place on its surface.
    fn place(&mut self) {
        let by = std::mem::take(&mut self.origin);
        if by == Point::default() {
            return;
        }
        use crate::scroll_layer::{shift_bounds, shift_mask};
        // A turned sprite is turned about a point of the surface.
        let turned = |transformation: &mut TransformationMatrix| {
            let [[a, b], [c, d]] = transformation.rotation_scale;
            transformation.translation[0] += by.x.0 - (a * by.x.0 + b * by.y.0);
            transformation.translation[1] += by.y.0 - (c * by.x.0 + d * by.y.0);
        };
        for s in &mut self.shadows {
            shift_bounds(&mut s.bounds, by);
            shift_bounds(&mut s.element_bounds, by);
            shift_mask(&mut s.content_mask, by);
        }
        for q in &mut self.quads {
            shift_bounds(&mut q.bounds, by);
            shift_mask(&mut q.content_mask, by);
        }
        for p in &mut self.paths {
            shift_bounds(&mut p.bounds, by);
            shift_mask(&mut p.content_mask, by);
            for v in &mut p.vertices {
                v.xy_position += by;
                shift_mask(&mut v.content_mask, by);
            }
        }
        for u in &mut self.underlines {
            shift_bounds(&mut u.bounds, by);
            shift_mask(&mut u.content_mask, by);
        }
        for s in &mut self.monochrome_sprites {
            shift_bounds(&mut s.bounds, by);
            shift_mask(&mut s.content_mask, by);
            turned(&mut s.transformation);
        }
        for s in &mut self.subpixel_sprites {
            shift_bounds(&mut s.bounds, by);
            shift_mask(&mut s.content_mask, by);
            turned(&mut s.transformation);
        }
        for s in &mut self.polychrome_sprites {
            shift_bounds(&mut s.bounds, by);
            shift_mask(&mut s.content_mask, by);
        }
        for s in &mut self.surfaces {
            shift_bounds(&mut s.bounds, by);
            shift_mask(&mut s.content_mask, by);
        }
        for f in &mut self.backdrop_filters {
            shift_bounds(&mut f.bounds, by);
            shift_mask(&mut f.content_mask, by);
        }
        for b in &mut self.filter_boundaries {
            shift_bounds(&mut b.bounds, by);
            shift_mask(&mut b.content_mask, by);
        }
    }

    #[cfg_attr(
        all(
            any(target_os = "linux", target_os = "freebsd"),
            not(any(feature = "x11", feature = "wayland"))
        ),
        allow(dead_code)
    )]
    pub fn batches(&self) -> impl Iterator<Item = PrimitiveBatch> + '_ {
        self.render_commands().iter().map(|command| match command {
            RenderCommand::Batch(batch) => batch.clone(),
            RenderCommand::BeginFilter { boundary_index, .. } => {
                PrimitiveBatch::FilterBoundary(*boundary_index)
            }
            RenderCommand::EndFilter {
                closing_boundary_index,
                ..
            } => PrimitiveBatch::FilterBoundary(*closing_boundary_index),
        })
    }

    /// Returns the backend-neutral sequence of work needed to render this scene.
    ///
    /// In addition to preserving primitive batch order, this pairs content-filter boundaries and
    /// assigns the bounded offscreen target used by each isolated group. GPU backends only need to
    /// manage their target handles; nesting and overflow behavior stay consistent everywhere.
    pub fn render_commands(&self) -> &[RenderCommand] {
        self.render_plan().commands()
    }

    /// Returns the compiled render plan for this finished scene.
    pub fn render_plan(&self) -> &ScenePlan {
        debug_assert!(
            self.is_finished,
            "Scene::finish must be called before rendering"
        );
        self.render_plan.assert_matches(self);
        &self.render_plan
    }

    /// Returns the intrinsic opacity of each surface in [`Self::surfaces`].
    /// Surfaces are fully opaque here; group opacity is applied when compositing.
    pub fn surface_opacities(&self) -> &[f32] {
        &self.surface_opacities
    }

    /// Whether rendering needs an offscreen scene target for filters or grouped opacity.
    pub fn requires_offscreen_rendering(&self) -> bool {
        self.render_plan().requirements().uses_offscreen_target
    }
}

/// Internal representation of [`palette::Hsla`] which is layout sensitive, as its provided to the renderer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[repr(C)]
pub struct SceneHsla {
    /// Hue, in a range from 0 to 1
    pub(crate) h: f32,
    /// Saturation, in a range from 0 to 1
    pub(crate) s: f32,
    /// Lightness, in a range from 0 to 1
    pub(crate) l: f32,
    /// Alpha, in a range from 0 to 1
    pub(crate) a: f32,
}
impl Into<palette::Hsla> for SceneHsla {
    fn into(self) -> palette::Hsla {
        palette::Hsla::new(self.h * 360.0, self.s, self.l, self.a)
    }
}
impl From<palette::Hsla> for SceneHsla {
    fn from(hsla: palette::Hsla) -> Self {
        Self {
            h: hsla.hue.into_positive_degrees() / 360.0,
            s: hsla.saturation,
            l: hsla.lightness,
            a: hsla.alpha,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Default)]
#[cfg_attr(
    all(
        any(target_os = "linux", target_os = "freebsd"),
        not(any(feature = "x11", feature = "wayland"))
    ),
    allow(dead_code)
)]
pub(crate) enum PrimitiveKind {
    // Lowest discriminant: at an equal order, a content-filter group-start is emitted before
    // the group's own content so the renderer redirects rendering before any child draws.
    FilterBoundaryStart,
    Shadow,
    #[default]
    Quad,
    Path,
    Underline,
    MonochromeSprite,
    SubpixelSprite,
    PolychromeSprite,
    Surface,
    BackdropFilter,
    // Highest discriminant: at an equal order, a group-end is emitted after the group's content
    // so the renderer composites the filtered group only once every child has been drawn.
    FilterBoundaryEnd,
}

/// What a live quad is filled with at the moment it is drawn (P-LIVE-FILL).
#[derive(Clone)]
pub(crate) struct LiveFill(pub(crate) Rc<dyn Fn() -> Option<crate::Background>>);

#[derive(Clone)]
pub(crate) enum PaintOperation {
    Primitive(Primitive),
    /// Powermove P-LIVE-FILL: a quad filled anew each time it is drawn.
    Live(Quad, LiveFill),
    StartLayer(Bounds<ScaledPixels>),
    EndLayer,
    /// Powermove P-SCROLL-LAYER: a scroll layer's content follows, up to the
    /// matching end; a replay draws it again from the layer's recording at
    /// the offset it has now (`crate::scroll_layer`).
    ScrollLayerStart(crate::scroll_layer::ScrollLayerKey),
    ScrollLayerEnd,
}

#[derive(Clone)]
#[expect(missing_docs)]
pub enum Primitive {
    Shadow(Shadow),
    Quad(Quad),
    Path(Path<ScaledPixels>),
    Underline(Underline),
    MonochromeSprite(MonochromeSprite),
    SubpixelSprite(SubpixelSprite),
    PolychromeSprite(PolychromeSprite),
    Surface(PaintSurface),
    BackdropFilter(BackdropFilter),
    FilterBoundary(FilterBoundary),
}

#[expect(missing_docs)]
impl Primitive {
    pub fn order(&self) -> DrawOrder {
        match self {
            Primitive::Shadow(shadow) => shadow.order,
            Primitive::Quad(quad) => quad.order,
            Primitive::Path(path) => path.order,
            Primitive::Underline(underline) => underline.order,
            Primitive::MonochromeSprite(sprite) => sprite.order,
            Primitive::SubpixelSprite(sprite) => sprite.order,
            Primitive::PolychromeSprite(sprite) => sprite.order,
            Primitive::Surface(surface) => surface.order,
            Primitive::BackdropFilter(filter) => filter.order,
            Primitive::FilterBoundary(boundary) => boundary.order,
        }
    }

    pub fn bounds(&self) -> &Bounds<ScaledPixels> {
        match self {
            Primitive::Shadow(shadow) => &shadow.bounds,
            Primitive::Quad(quad) => &quad.bounds,
            Primitive::Path(path) => &path.bounds,
            Primitive::Underline(underline) => &underline.bounds,
            Primitive::MonochromeSprite(sprite) => &sprite.bounds,
            Primitive::SubpixelSprite(sprite) => &sprite.bounds,
            Primitive::PolychromeSprite(sprite) => &sprite.bounds,
            Primitive::Surface(surface) => &surface.bounds,
            Primitive::BackdropFilter(filter) => &filter.bounds,
            Primitive::FilterBoundary(boundary) => &boundary.bounds,
        }
    }

    pub fn content_mask(&self) -> &ContentMask<ScaledPixels> {
        match self {
            Primitive::Shadow(shadow) => &shadow.content_mask,
            Primitive::Quad(quad) => &quad.content_mask,
            Primitive::Path(path) => &path.content_mask,
            Primitive::Underline(underline) => &underline.content_mask,
            Primitive::MonochromeSprite(sprite) => &sprite.content_mask,
            Primitive::SubpixelSprite(sprite) => &sprite.content_mask,
            Primitive::PolychromeSprite(sprite) => &sprite.content_mask,
            Primitive::Surface(surface) => &surface.content_mask,
            Primitive::BackdropFilter(filter) => &filter.content_mask,
            Primitive::FilterBoundary(boundary) => &boundary.content_mask,
        }
    }
}

#[cfg_attr(
    all(
        any(target_os = "linux", target_os = "freebsd"),
        not(any(feature = "x11", feature = "wayland"))
    ),
    allow(dead_code)
)]
struct BatchIterator<'a> {
    shadows_start: usize,
    shadows_iter: Peekable<slice::Iter<'a, Shadow>>,
    quads_start: usize,
    quads_iter: Peekable<slice::Iter<'a, Quad>>,
    paths_start: usize,
    paths: &'a [Path<ScaledPixels>],
    paths_iter: Peekable<slice::Iter<'a, Path<ScaledPixels>>>,
    underlines_start: usize,
    underlines_iter: Peekable<slice::Iter<'a, Underline>>,
    monochrome_sprites_start: usize,
    monochrome_sprites_iter: Peekable<slice::Iter<'a, MonochromeSprite>>,
    subpixel_sprites_start: usize,
    subpixel_sprites_iter: Peekable<slice::Iter<'a, SubpixelSprite>>,
    polychrome_sprites_start: usize,
    polychrome_sprites_iter: Peekable<slice::Iter<'a, PolychromeSprite>>,
    surfaces_start: usize,
    surfaces_iter: Peekable<slice::Iter<'a, PaintSurface>>,
    backdrop_filters_start: usize,
    backdrop_filters_iter: Peekable<slice::Iter<'a, BackdropFilter>>,
    filter_boundaries_start: usize,
    filter_boundaries_iter: Peekable<slice::Iter<'a, FilterBoundary>>,
}

impl<'a> BatchIterator<'a> {
    fn new(scene: &'a Scene) -> Self {
        Self {
            shadows_start: 0,
            shadows_iter: scene.shadows.iter().peekable(),
            quads_start: 0,
            quads_iter: scene.quads.iter().peekable(),
            paths_start: 0,
            paths: &scene.paths,
            paths_iter: scene.paths.iter().peekable(),
            underlines_start: 0,
            underlines_iter: scene.underlines.iter().peekable(),
            monochrome_sprites_start: 0,
            monochrome_sprites_iter: scene.monochrome_sprites.iter().peekable(),
            subpixel_sprites_start: 0,
            subpixel_sprites_iter: scene.subpixel_sprites.iter().peekable(),
            polychrome_sprites_start: 0,
            polychrome_sprites_iter: scene.polychrome_sprites.iter().peekable(),
            surfaces_start: 0,
            surfaces_iter: scene.surfaces.iter().peekable(),
            backdrop_filters_start: 0,
            backdrop_filters_iter: scene.backdrop_filters.iter().peekable(),
            filter_boundaries_start: 0,
            filter_boundaries_iter: scene.filter_boundaries.iter().peekable(),
        }
    }
}

fn precedes_limit(
    order: DrawOrder,
    kind: PrimitiveKind,
    limit: Option<(DrawOrder, PrimitiveKind)>,
) -> bool {
    limit.is_none_or(|limit| (order, kind) < limit)
}

fn has_corner_smoothing(corner_smoothing: f32) -> bool {
    corner_smoothing > 0.0
}

impl<'a> Iterator for BatchIterator<'a> {
    type Item = PrimitiveBatch;

    fn next(&mut self) -> Option<Self::Item> {
        let orders_and_kinds = [
            (
                self.shadows_iter.peek().map(|s| s.order),
                PrimitiveKind::Shadow,
            ),
            (self.quads_iter.peek().map(|q| q.order), PrimitiveKind::Quad),
            (self.paths_iter.peek().map(|q| q.order), PrimitiveKind::Path),
            (
                self.underlines_iter.peek().map(|u| u.order),
                PrimitiveKind::Underline,
            ),
            (
                self.monochrome_sprites_iter.peek().map(|s| s.order),
                PrimitiveKind::MonochromeSprite,
            ),
            (
                self.subpixel_sprites_iter.peek().map(|s| s.order),
                PrimitiveKind::SubpixelSprite,
            ),
            (
                self.polychrome_sprites_iter.peek().map(|s| s.order),
                PrimitiveKind::PolychromeSprite,
            ),
            (
                self.surfaces_iter.peek().map(|s| s.order),
                PrimitiveKind::Surface,
            ),
            (
                self.backdrop_filters_iter.peek().map(|f| f.order),
                PrimitiveKind::BackdropFilter,
            ),
            (
                self.filter_boundaries_iter.peek().map(|b| b.order),
                // The same vec yields both start and end markers; the discriminant decides
                // where the next marker sorts relative to draw batches at an equal order
                // (start before content, end after).
                match self.filter_boundaries_iter.peek() {
                    Some(boundary) if boundary.is_start => PrimitiveKind::FilterBoundaryStart,
                    _ => PrimitiveKind::FilterBoundaryEnd,
                },
            ),
        ];
        // Find the two lowest live cursors in one fixed-size scan.
        let mut first = None;
        let mut second = None;
        for (order, kind) in orders_and_kinds {
            let Some(order) = order else {
                continue;
            };
            let candidate = (order, kind);
            if first.is_none_or(|current| candidate < current) {
                second = first;
                first = Some(candidate);
            } else if second.is_none_or(|current| candidate < current) {
                second = Some(candidate);
            }
        }
        let (_, batch_kind) = first?;
        let max_order_and_kind = second;

        match batch_kind {
            PrimitiveKind::Shadow => {
                let smoothed =
                    has_corner_smoothing(self.shadows_iter.peek().unwrap().corner_smoothing);
                let shadows_start = self.shadows_start;
                let mut shadows_end = shadows_start + 1;
                self.shadows_iter.next();
                while self
                    .shadows_iter
                    .next_if(|shadow| {
                        precedes_limit(shadow.order, batch_kind, max_order_and_kind)
                            && has_corner_smoothing(shadow.corner_smoothing) == smoothed
                    })
                    .is_some()
                {
                    shadows_end += 1;
                }
                self.shadows_start = shadows_end;
                Some(PrimitiveBatch::Shadows {
                    range: shadows_start..shadows_end,
                    smoothed,
                })
            }
            PrimitiveKind::Quad => {
                let first = self.quads_iter.peek().unwrap();
                let smoothed = has_corner_smoothing(first.corner_smoothing);
                let erases = first.erases();
                let quads_start = self.quads_start;
                let mut quads_end = quads_start + 1;
                self.quads_iter.next();
                while self
                    .quads_iter
                    .next_if(|quad| {
                        precedes_limit(quad.order, batch_kind, max_order_and_kind)
                            && has_corner_smoothing(quad.corner_smoothing) == smoothed
                            && quad.erases() == erases
                    })
                    .is_some()
                {
                    quads_end += 1;
                }
                self.quads_start = quads_end;
                Some(PrimitiveBatch::Quads {
                    range: quads_start..quads_end,
                    smoothed,
                    erases,
                })
            }
            PrimitiveKind::Path => {
                let paths_start = self.paths_start;
                let mut paths_end = paths_start + 1;
                self.paths_iter.next();
                while self
                    .paths_iter
                    .next_if(|path| precedes_limit(path.order, batch_kind, max_order_and_kind))
                    .is_some()
                {
                    paths_end += 1;
                }
                self.paths_start = paths_end;
                let range = paths_start..paths_end;
                let paths = &self.paths[range.clone()];
                let rasterization_vertex_count = paths.iter().map(|path| path.vertices.len()).sum();
                let sprite_count = if paths
                    .last()
                    .is_some_and(|path| path.order == paths[0].order)
                {
                    paths.len()
                } else {
                    1
                };
                Some(PrimitiveBatch::Paths {
                    range,
                    rasterization_vertex_count,
                    sprite_count,
                })
            }
            PrimitiveKind::Underline => {
                let underlines_start = self.underlines_start;
                let mut underlines_end = underlines_start + 1;
                self.underlines_iter.next();
                while self
                    .underlines_iter
                    .next_if(|underline| {
                        precedes_limit(underline.order, batch_kind, max_order_and_kind)
                    })
                    .is_some()
                {
                    underlines_end += 1;
                }
                self.underlines_start = underlines_end;
                Some(PrimitiveBatch::Underlines(underlines_start..underlines_end))
            }
            PrimitiveKind::MonochromeSprite => {
                let texture_id = self.monochrome_sprites_iter.peek().unwrap().tile.texture_id;
                let sprites_start = self.monochrome_sprites_start;
                let mut sprites_end = sprites_start + 1;
                self.monochrome_sprites_iter.next();
                while self
                    .monochrome_sprites_iter
                    .next_if(|sprite| {
                        precedes_limit(sprite.order, batch_kind, max_order_and_kind)
                            && sprite.tile.texture_id == texture_id
                    })
                    .is_some()
                {
                    sprites_end += 1;
                }
                self.monochrome_sprites_start = sprites_end;
                Some(PrimitiveBatch::MonochromeSprites {
                    texture_id,
                    range: sprites_start..sprites_end,
                })
            }
            PrimitiveKind::SubpixelSprite => {
                let texture_id = self.subpixel_sprites_iter.peek().unwrap().tile.texture_id;
                let sprites_start = self.subpixel_sprites_start;
                let mut sprites_end = sprites_start + 1;
                self.subpixel_sprites_iter.next();
                while self
                    .subpixel_sprites_iter
                    .next_if(|sprite| {
                        precedes_limit(sprite.order, batch_kind, max_order_and_kind)
                            && sprite.tile.texture_id == texture_id
                    })
                    .is_some()
                {
                    sprites_end += 1;
                }
                self.subpixel_sprites_start = sprites_end;
                Some(PrimitiveBatch::SubpixelSprites {
                    texture_id,
                    range: sprites_start..sprites_end,
                })
            }
            PrimitiveKind::PolychromeSprite => {
                let first_sprite = self.polychrome_sprites_iter.peek().unwrap();
                let texture_id = first_sprite.tile.texture_id;
                let smoothed = has_corner_smoothing(first_sprite.corner_smoothing);
                let sprites_start = self.polychrome_sprites_start;
                let mut sprites_end = sprites_start + 1;
                self.polychrome_sprites_iter.next();
                while self
                    .polychrome_sprites_iter
                    .next_if(|sprite| {
                        precedes_limit(sprite.order, batch_kind, max_order_and_kind)
                            && sprite.tile.texture_id == texture_id
                            && has_corner_smoothing(sprite.corner_smoothing) == smoothed
                    })
                    .is_some()
                {
                    sprites_end += 1;
                }
                self.polychrome_sprites_start = sprites_end;
                Some(PrimitiveBatch::PolychromeSprites {
                    texture_id,
                    range: sprites_start..sprites_end,
                    smoothed,
                })
            }
            PrimitiveKind::Surface => {
                let surfaces_start = self.surfaces_start;
                let mut surfaces_end = surfaces_start + 1;
                self.surfaces_iter.next();
                while self
                    .surfaces_iter
                    .next_if(|surface| {
                        precedes_limit(surface.order, batch_kind, max_order_and_kind)
                    })
                    .is_some()
                {
                    surfaces_end += 1;
                }
                self.surfaces_start = surfaces_end;
                Some(PrimitiveBatch::Surfaces(surfaces_start..surfaces_end))
            }
            PrimitiveKind::BackdropFilter => {
                let backdrop_filters_start = self.backdrop_filters_start;
                let mut backdrop_filters_end = backdrop_filters_start + 1;
                self.backdrop_filters_iter.next();
                while self
                    .backdrop_filters_iter
                    .next_if(|filter| precedes_limit(filter.order, batch_kind, max_order_and_kind))
                    .is_some()
                {
                    backdrop_filters_end += 1;
                }
                self.backdrop_filters_start = backdrop_filters_end;
                Some(PrimitiveBatch::BackdropFilters(
                    backdrop_filters_start..backdrop_filters_end,
                ))
            }
            // Boundaries are emitted one at a time (never merged) so the renderer can switch
            // render targets at exactly the right point in the batch stream.
            PrimitiveKind::FilterBoundaryStart | PrimitiveKind::FilterBoundaryEnd => {
                let index = self.filter_boundaries_start;
                self.filter_boundaries_iter.next();
                self.filter_boundaries_start = index + 1;
                Some(PrimitiveBatch::FilterBoundary(index))
            }
        }
    }
}

/// Quad storage paint: gradients use both stops, other paints use just the first color.
#[derive(Debug, Copy, Clone, Default, PartialEq)]
#[repr(C)]
pub struct QuadPaint {
    tag_and_color_space: u32,
    gradient_angle_or_pattern_height: f32,
    colors: [LinearColorStop; 2],
}

impl QuadPaint {
    pub(crate) fn solid(self) -> Option<SceneHsla> {
        (self.tag_and_color_space & 3 == BackgroundTag::Solid as u32)
            .then_some(self.colors[0].color)
    }
}

impl From<Background> for QuadPaint {
    fn from(paint: Background) -> Self {
        let colors = if paint.tag == BackgroundTag::LinearGradient {
            paint.colors
        } else {
            [
                LinearColorStop {
                    color: paint.solid,
                    percentage: 0.0,
                },
                LinearColorStop::default(),
            ]
        };
        Self {
            tag_and_color_space: paint.tag as u32 | (paint.color_space as u32) << 2,
            gradient_angle_or_pattern_height: paint.gradient_angle_or_pattern_height,
            colors,
        }
    }
}

impl From<Hsla> for QuadPaint {
    fn from(color: Hsla) -> Self {
        Self::from(Background::from(color))
    }
}

#[derive(Debug, Copy, Clone)]
#[repr(C)]
#[expect(missing_docs)]
pub struct Quad {
    pub order: DrawOrder,
    pub border_style: BorderStyle,
    pub border_dashed_length: f32,
    pub border_dashed_gap: f32,
    pub bounds: Bounds<ScaledPixels>,
    pub content_mask: ContentMask<ScaledPixels>,
    pub background: QuadPaint,
    pub border_color: QuadPaint,
    pub corner_radii: Corners<ScaledPixels>,
    pub border_widths: Edges<ScaledPixels>,
    pub corner_smoothing: f32,
    /// [`Quad::ERASES`], or zero. The shaders do not read it.
    pub padding: u32,
}

impl Quad {
    /// `padding` of a quad that clears what is under it (P-ERASE-QUAD).
    pub(crate) const ERASES: u32 = 1;

    /// Whether this quad clears what was drawn under it, by its coverage and
    /// its background's alpha, instead of painting over it.
    pub fn erases(&self) -> bool {
        self.padding == Self::ERASES
    }
}

impl Default for Quad {
    fn default() -> Self {
        Self {
            order: Default::default(),
            border_style: Default::default(),
            border_dashed_length: DEFAULT_BORDER_DASHED_LENGTH,
            border_dashed_gap: DEFAULT_BORDER_DASHED_GAP,
            bounds: Default::default(),
            content_mask: Default::default(),
            background: Default::default(),
            border_color: Default::default(),
            corner_radii: Default::default(),
            border_widths: Default::default(),
            corner_smoothing: Default::default(),
            padding: Default::default(),
        }
    }
}

impl From<Quad> for Primitive {
    fn from(quad: Quad) -> Self {
        Primitive::Quad(quad)
    }
}

#[derive(Debug, Copy, Clone)]
#[repr(C)]
#[expect(missing_docs)]
pub struct Underline {
    pub order: DrawOrder,
    pub padding: u32,
    pub bounds: Bounds<ScaledPixels>,
    pub content_mask: ContentMask<ScaledPixels>,
    pub color: SceneHsla,
    pub thickness: ScaledPixels,
    pub wavy: ShaderBool,
}

impl From<Underline> for Primitive {
    fn from(underline: Underline) -> Self {
        Primitive::Underline(underline)
    }
}

#[derive(Debug, Copy, Clone)]
#[repr(C)]
#[expect(missing_docs)]
pub struct Shadow {
    pub order: DrawOrder,
    pub blur_radius: ScaledPixels,
    pub bounds: Bounds<ScaledPixels>,
    pub corner_radii: Corners<ScaledPixels>,
    pub content_mask: ContentMask<ScaledPixels>,
    pub color: Background,
    pub element_bounds: Bounds<ScaledPixels>,
    pub element_corner_radii: Corners<ScaledPixels>,
    /// Whether this shadow is rendered inside the element instead of outside it.
    pub inset: ShaderBool,
    pub corner_smoothing: f32,
}

impl From<Shadow> for Primitive {
    fn from(shadow: Shadow) -> Self {
        Primitive::Shadow(shadow)
    }
}

/// A backdrop filter blurs (and may otherwise filter) the content already rendered behind
/// `bounds`, compositing the result into a rounded rectangle — the frosted-glass effect.
/// Emitted by [`crate::Window::paint_backdrop_filter`]; produces the CSS `backdrop-filter` effect.
#[derive(Default, Debug, Clone)]
#[expect(missing_docs)]
pub struct BackdropFilter {
    pub order: DrawOrder,
    pub bounds: Bounds<ScaledPixels>,
    pub content_mask: ContentMask<ScaledPixels>,
    pub corner_radii: Corners<ScaledPixels>,
    pub corner_smoothing: f32,
    /// The shape is the clip's, which a corner would reach past: only what the
    /// mask leaves of it is blurred.
    pub takes_clip: bool,
    /// The filter chain applied to the backdrop, in scene (device-pixel) space. Identity filters
    /// are dropped at paint time, so a `BackdropFilter` is only emitted when this is non-empty.
    ///
    /// Inline capacity is 4: a `SmallVec<[ScaledFilter; 4]>` is the same size as capacity 1 here
    /// (the heap repr already occupies that space), so chains up to 4 filters avoid allocating
    /// at no extra struct size.
    pub filters: SmallVec<[ScaledFilter; 4]>,
    /// Element opacity captured at paint time, multiplied into the composited result.
    pub opacity: f32,
}

impl BackdropFilter {
    /// What has to be blurred for it.
    pub fn blurred_bounds(&self) -> Bounds<ScaledPixels> {
        if self.takes_clip { self.bounds.intersect(&self.content_mask.bounds) } else { self.bounds }
    }

    /// Largest gaussian blur radius in this filter chain, in device pixels.
    pub fn max_blur_radius(&self) -> f32 {
        max_blur_radius(&self.filters)
    }
}

impl From<BackdropFilter> for Primitive {
    fn from(filter: BackdropFilter) -> Self {
        Primitive::BackdropFilter(filter)
    }
}

/// The start or end marker of a content-filter or opacity isolation group. The element's
/// subtree is painted between a matched start/end pair; the renderer redirects that span into
/// an offscreen target, filters it, and composites it back at `bounds`. Produces the CSS
/// `filter` effect (e.g. blurring the element and its children as a single group).
#[derive(Debug, Clone)]
#[expect(missing_docs)]
pub struct FilterBoundary {
    pub order: DrawOrder,
    pub bounds: Bounds<ScaledPixels>,
    pub content_mask: ContentMask<ScaledPixels>,
    pub corner_radii: Corners<ScaledPixels>,
    pub corner_smoothing: f32,
    /// The filter chain applied to the isolated group, in scene (device-pixel) space. Identity
    /// filters are dropped at paint time. An empty chain represents an opacity-only group.
    /// Inline capacity 4 (same struct size as 1 here — see [`BackdropFilter::filters`]).
    pub filters: SmallVec<[ScaledFilter; 4]>,
    /// Opacity applied once when compositing the completed group into its parent.
    pub opacity: f32,
    /// `true` for the start marker (opens the group), `false` for the end marker (closes it).
    pub is_start: bool,
}

impl FilterBoundary {
    /// Largest gaussian blur radius in this filter chain, in device pixels.
    pub fn max_blur_radius(&self) -> f32 {
        max_blur_radius(&self.filters)
    }
}

/// Returns the largest blur radius in a scene-space filter chain.
///
/// This match is deliberately exhaustive so adding a filter requires one shared scheduling
/// decision instead of three backend-specific implementations that can drift.
fn max_blur_radius(filters: &[ScaledFilter]) -> f32 {
    filters.iter().fold(0.0, |radius, filter| match filter {
        ScaledFilter::Blur(filter_radius) => radius.max(filter_radius.0),
        ScaledFilter::DotMatrix { .. } | ScaledFilter::DotAurora { .. } => radius,
    })
}

impl From<FilterBoundary> for Primitive {
    fn from(boundary: FilterBoundary) -> Self {
        Primitive::FilterBoundary(boundary)
    }
}

/// The style of a border.
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[repr(u32)]
pub enum BorderStyle {
    /// A solid border.
    #[default]
    Solid = 0,
    /// A dashed border.
    Dashed = 1,
}

/// A data type representing a 2 dimensional transformation that can be applied to an element.
#[derive(Debug, Clone, Copy, PartialEq)]
#[repr(C)]
pub struct TransformationMatrix {
    /// 2x2 matrix containing rotation and scale,
    /// stored row-major
    pub rotation_scale: [[f32; 2]; 2],
    /// translation vector
    pub translation: [f32; 2],
}

impl Eq for TransformationMatrix {}

impl TransformationMatrix {
    /// The unit matrix, has no effect.
    pub fn unit() -> Self {
        Self {
            rotation_scale: [[1.0, 0.0], [0.0, 1.0]],
            translation: [0.0, 0.0],
        }
    }

    /// Move the origin by a given point
    pub fn translate(mut self, point: Point<ScaledPixels>) -> Self {
        self.compose(Self {
            rotation_scale: [[1.0, 0.0], [0.0, 1.0]],
            translation: [point.x.0, point.y.0],
        })
    }

    /// Clockwise rotation in radians around the origin
    pub fn rotate(self, angle: Radians) -> Self {
        self.compose(Self {
            rotation_scale: [
                [angle.0.cos(), -angle.0.sin()],
                [angle.0.sin(), angle.0.cos()],
            ],
            translation: [0.0, 0.0],
        })
    }

    /// Scale around the origin
    pub fn scale(self, size: Size<f32>) -> Self {
        self.compose(Self {
            rotation_scale: [[size.width, 0.0], [0.0, size.height]],
            translation: [0.0, 0.0],
        })
    }

    /// Perform matrix multiplication with another transformation
    /// to produce a new transformation that is the result of
    /// applying both transformations: first, `other`, then `self`.
    #[inline]
    pub fn compose(self, other: TransformationMatrix) -> TransformationMatrix {
        if other == Self::unit() {
            return self;
        }
        // Perform matrix multiplication
        TransformationMatrix {
            rotation_scale: [
                [
                    self.rotation_scale[0][0] * other.rotation_scale[0][0]
                        + self.rotation_scale[0][1] * other.rotation_scale[1][0],
                    self.rotation_scale[0][0] * other.rotation_scale[0][1]
                        + self.rotation_scale[0][1] * other.rotation_scale[1][1],
                ],
                [
                    self.rotation_scale[1][0] * other.rotation_scale[0][0]
                        + self.rotation_scale[1][1] * other.rotation_scale[1][0],
                    self.rotation_scale[1][0] * other.rotation_scale[0][1]
                        + self.rotation_scale[1][1] * other.rotation_scale[1][1],
                ],
            ],
            translation: [
                self.translation[0]
                    + self.rotation_scale[0][0] * other.translation[0]
                    + self.rotation_scale[0][1] * other.translation[1],
                self.translation[1]
                    + self.rotation_scale[1][0] * other.translation[0]
                    + self.rotation_scale[1][1] * other.translation[1],
            ],
        }
    }

    /// Apply transformation to a point, mainly useful for debugging
    pub fn apply(&self, point: Point<Pixels>) -> Point<Pixels> {
        let input = [point.x.0, point.y.0];
        let mut output = self.translation;
        for (i, output_cell) in output.iter_mut().enumerate() {
            for (k, input_cell) in input.iter().enumerate() {
                *output_cell += self.rotation_scale[i][k] * *input_cell;
            }
        }
        Point::new(output[0].into(), output[1].into())
    }
}

impl Default for TransformationMatrix {
    fn default() -> Self {
        Self::unit()
    }
}

#[derive(Copy, Clone, Debug)]
#[repr(C)]
#[expect(missing_docs)]
pub struct MonochromeSprite {
    pub order: DrawOrder,
    pub padding: u32,
    pub bounds: Bounds<ScaledPixels>,
    pub content_mask: ContentMask<ScaledPixels>,
    pub color: SceneHsla,
    pub tile: AtlasTile,
    pub transformation: TransformationMatrix,
}

impl From<MonochromeSprite> for Primitive {
    fn from(sprite: MonochromeSprite) -> Self {
        Primitive::MonochromeSprite(sprite)
    }
}

#[derive(Copy, Clone, Debug)]
#[repr(C)]
#[expect(missing_docs)]
pub struct SubpixelSprite {
    pub order: DrawOrder,
    pub padding: u32,
    pub bounds: Bounds<ScaledPixels>,
    pub content_mask: ContentMask<ScaledPixels>,
    pub color: SceneHsla,
    pub tile: AtlasTile,
    pub transformation: TransformationMatrix,
}

impl From<SubpixelSprite> for Primitive {
    fn from(sprite: SubpixelSprite) -> Self {
        Primitive::SubpixelSprite(sprite)
    }
}

#[derive(Copy, Clone, Debug)]
#[repr(C)]
#[expect(missing_docs)]
pub struct PolychromeSprite {
    pub order: DrawOrder,
    pub grayscale: ShaderBool,
    pub opacity: f32,
    pub corner_smoothing: f32,
    pub bounds: Bounds<ScaledPixels>,
    pub content_mask: ContentMask<ScaledPixels>,
    pub corner_radii: Corners<ScaledPixels>,
    pub tile: AtlasTile,
}

impl From<PolychromeSprite> for Primitive {
    fn from(sprite: PolychromeSprite) -> Self {
        Primitive::PolychromeSprite(sprite)
    }
}

#[derive(Clone, Debug)]
#[allow(missing_docs)]
pub struct PaintSurface {
    pub order: DrawOrder,
    pub bounds: Bounds<ScaledPixels>,
    pub content_mask: ContentMask<ScaledPixels>,
    pub source: crate::SurfaceSource,
}

impl From<PaintSurface> for Primitive {
    fn from(surface: PaintSurface) -> Self {
        Primitive::Surface(surface)
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
#[expect(missing_docs)]
pub struct PathId(pub usize);

/// A line made up of a series of vertices and control points.
#[derive(Clone, Debug)]
#[expect(missing_docs)]
pub struct Path<P: Clone + Debug + Default + PartialEq> {
    pub id: PathId,
    pub order: DrawOrder,
    pub bounds: Bounds<P>,
    pub content_mask: ContentMask<P>,
    pub vertices: Vec<PathVertex<P>>,
    pub color: Background,
    start: Point<P>,
    current: Point<P>,
    contour_count: usize,
}

impl Path<Pixels> {
    /// Create a new path with the given starting point.
    pub fn new(start: Point<Pixels>) -> Self {
        Self {
            id: PathId(0),
            order: DrawOrder::default(),
            vertices: Vec::new(),
            start,
            current: start,
            bounds: Bounds {
                origin: start,
                size: Default::default(),
            },
            content_mask: Default::default(),
            color: Default::default(),
            contour_count: 0,
        }
    }

    /// Scale this path by the given factor.
    pub fn scale(&self, factor: f32) -> Path<ScaledPixels> {
        Path {
            id: self.id,
            order: self.order,
            bounds: self.bounds.scale(factor),
            content_mask: self.content_mask.scale(factor),
            vertices: self
                .vertices
                .iter()
                .map(|vertex| vertex.scale(factor))
                .collect(),
            start: self.start.map(|start| start.scale(factor)),
            current: self.current.scale(factor),
            contour_count: self.contour_count,
            color: self.color,
        }
    }

    /// Move the start, current point to the given point.
    pub fn move_to(&mut self, to: Point<Pixels>) {
        self.contour_count += 1;
        self.start = to;
        self.current = to;
    }

    /// Draw a straight line from the current point to the given point.
    pub fn line_to(&mut self, to: Point<Pixels>) {
        self.contour_count += 1;
        if self.contour_count > 1 {
            self.push_triangle(
                (self.start, self.current, to),
                (point(0., 1.), point(0., 1.), point(0., 1.)),
            );
        }
        self.current = to;
    }

    /// Draw a curve from the current point to the given point, using the given control point.
    pub fn curve_to(&mut self, to: Point<Pixels>, ctrl: Point<Pixels>) {
        self.contour_count += 1;
        if self.contour_count > 1 {
            self.push_triangle(
                (self.start, self.current, to),
                (point(0., 1.), point(0., 1.), point(0., 1.)),
            );
        }

        self.push_triangle(
            (self.current, ctrl, to),
            (point(0., 0.), point(0.5, 0.), point(1., 1.)),
        );
        self.current = to;
    }

    /// Push a triangle to the Path.
    pub fn push_triangle(
        &mut self,
        xy: (Point<Pixels>, Point<Pixels>, Point<Pixels>),
        st: (Point<f32>, Point<f32>, Point<f32>),
    ) {
        self.bounds = self
            .bounds
            .union(&Bounds {
                origin: xy.0,
                size: Default::default(),
            })
            .union(&Bounds {
                origin: xy.1,
                size: Default::default(),
            })
            .union(&Bounds {
                origin: xy.2,
                size: Default::default(),
            });

        self.vertices.push(PathVertex {
            xy_position: xy.0,
            st_position: st.0,
            content_mask: Default::default(),
        });
        self.vertices.push(PathVertex {
            xy_position: xy.1,
            st_position: st.1,
            content_mask: Default::default(),
        });
        self.vertices.push(PathVertex {
            xy_position: xy.2,
            st_position: st.2,
            content_mask: Default::default(),
        });
    }
}

impl<T> Path<T>
where
    T: Clone + Debug + Default + PartialEq + PartialOrd + Add<T, Output = T> + Sub<Output = T>,
{
    #[allow(unused)]
    #[expect(missing_docs)]
    pub fn clipped_bounds(&self) -> Bounds<T> {
        self.bounds.intersect(&self.content_mask.bounds)
    }
}

impl From<Path<ScaledPixels>> for Primitive {
    fn from(path: Path<ScaledPixels>) -> Self {
        Primitive::Path(path)
    }
}

#[derive(Clone, Debug)]
#[repr(C)]
#[expect(missing_docs)]
pub struct PathVertex<P: Clone + Debug + Default + PartialEq> {
    pub xy_position: Point<P>,
    pub st_position: Point<f32>,
    pub content_mask: ContentMask<P>,
}

#[expect(missing_docs)]
impl PathVertex<Pixels> {
    pub fn scale(&self, factor: f32) -> PathVertex<ScaledPixels> {
        PathVertex {
            xy_position: self.xy_position.scale(factor),
            st_position: self.st_position,
            content_mask: self.content_mask.scale(factor),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AtlasTextureKind, DevicePixels, Point, ShaderBool, Size, SurfaceSource, TileId};

    fn scaled(value: f32) -> ScaledPixels {
        ScaledPixels(value)
    }

    /// Default primitives overlap so their draw orders follow insertion order.
    fn full_bounds() -> Bounds<ScaledPixels> {
        Bounds::new(Point::default(), Size::new(scaled(100.0), scaled(100.0)))
    }

    fn mask() -> ContentMask<ScaledPixels> {
        ContentMask {
            bounds: full_bounds(),
            ..Default::default()
        }
    }

    fn quad() -> Quad {
        Quad {
            bounds: full_bounds(),
            content_mask: mask(),
            ..Default::default()
        }
    }

    fn shadow() -> Shadow {
        Shadow {
            order: 0,
            blur_radius: scaled(0.0),
            bounds: full_bounds(),
            corner_radii: Corners::default(),
            content_mask: mask(),
            color: Default::default(),
            element_bounds: full_bounds(),
            element_corner_radii: Corners::default(),
            inset: ShaderBool::Disabled,
            corner_smoothing: 0.0,
        }
    }

    fn polychrome_sprite(texture_index: u32) -> PolychromeSprite {
        PolychromeSprite {
            order: 0,
            grayscale: ShaderBool::Disabled,
            opacity: 1.0,
            corner_smoothing: 0.0,
            bounds: full_bounds(),
            content_mask: mask(),
            corner_radii: Corners::default(),
            tile: AtlasTile {
                texture_id: AtlasTextureId {
                    index: texture_index,
                    kind: AtlasTextureKind::Polychrome,
                },
                tile_id: TileId(0),
                padding: 0,
                bounds: Bounds::<DevicePixels>::default(),
            },
        }
    }

    fn batches(scene: &mut Scene) -> Vec<PrimitiveBatch> {
        scene.finish();
        scene.batches().collect()
    }

    #[test]
    fn a_window_past_its_margin_moves_only_what_is_drawn() {
        let mut scene = Scene::default();
        scene.origin = point(scaled(24.0), scaled(12.0));
        scene.insert_primitive(quad());
        let turn = TransformationMatrix {
            rotation_scale: [[0.0, -1.0], [1.0, 0.0]],
            translation: [50.0, 7.0],
        };
        let polychrome = polychrome_sprite(0);
        scene.insert_primitive(MonochromeSprite {
            order: 0,
            padding: 0,
            bounds: polychrome.bounds,
            content_mask: polychrome.content_mask,
            color: Default::default(),
            tile: polychrome.tile,
            transformation: turn,
        });
        scene.finish();

        assert_eq!(scene.quads[0].bounds.origin, point(scaled(24.0), scaled(12.0)));
        assert_eq!(scene.quads[0].content_mask.bounds.origin, scene.quads[0].bounds.origin);
        // A corner of the turned sprite, moved as far as the window is.
        let place = |t: &TransformationMatrix, x: f32, y: f32| {
            let [[a, b], [c, d]] = t.rotation_scale;
            (a * x + b * y + t.translation[0], c * x + d * y + t.translation[1])
        };
        let (x, y) = place(&turn, 10.0, 20.0);
        let moved = &scene.monochrome_sprites[0].transformation;
        assert_eq!(place(moved, 34.0, 32.0), (x + 24.0, y + 12.0));

        // The recording stays in the window, for the next frame to copy.
        let mut next = Scene::default();
        next.origin = point(scaled(24.0), scaled(12.0));
        next.replay(0..scene.len(), &scene);
        next.finish();
        assert_eq!(next.quads[0].bounds, scene.quads[0].bounds);
    }

    #[test]
    fn smoothing_and_texture_changes_define_batches() {
        let mut scene = Scene::default();
        for smoothing in [0.0, 0.0, 0.5, 1.0, 0.0] {
            let mut quad = quad();
            quad.corner_smoothing = smoothing;
            scene.insert_primitive(quad);
        }

        for smoothing in [0.0, 0.0, 0.5, 1.0, 0.0] {
            let mut shadow = shadow();
            shadow.corner_smoothing = smoothing;
            scene.insert_primitive(shadow);
        }

        for (texture, smoothing) in [
            (0, 0.0),
            (0, 0.0),
            (0, 0.5),
            (0, 1.0),
            (1, 1.0),
            (1, 0.5),
            (1, 0.0),
        ] {
            let mut sprite = polychrome_sprite(texture);
            sprite.corner_smoothing = smoothing;
            scene.insert_primitive(sprite);
        }

        let batch_signatures = batches(&mut scene)
            .into_iter()
            .map(|batch| match batch {
                PrimitiveBatch::Quads { range, smoothed, .. } => ("quad", None, range, smoothed),
                PrimitiveBatch::Shadows { range, smoothed } => ("shadow", None, range, smoothed),
                PrimitiveBatch::PolychromeSprites {
                    texture_id,
                    range,
                    smoothed,
                } => ("polychrome", Some(texture_id.index), range, smoothed),
                other => panic!("unexpected batch: {other:?}"),
            })
            .collect::<Vec<_>>();
        assert_eq!(
            batch_signatures,
            vec![
                ("quad", None, 0..2, false),
                ("quad", None, 2..4, true),
                ("quad", None, 4..5, false),
                ("shadow", None, 0..2, false),
                ("shadow", None, 2..4, true),
                ("shadow", None, 4..5, false),
                ("polychrome", Some(0), 0..2, false),
                ("polychrome", Some(0), 2..4, true),
                ("polychrome", Some(1), 4..6, true),
                ("polychrome", Some(1), 6..7, false),
            ]
        );
    }

    /// A 100x100 quad whose bounds don't overlap `full_bounds()` (used to exercise the
    /// order-reuse path: non-overlapping content reuses low draw-orders).
    fn detached_quad() -> Quad {
        let bounds = Bounds::new(point(scaled(200.0), scaled(200.0)), full_bounds().size);

        Quad {
            bounds,
            content_mask: ContentMask {
                bounds,
                ..Default::default()
            },
            ..Default::default()
        }
    }

    fn boundary(is_start: bool) -> FilterBoundary {
        FilterBoundary {
            order: 0,
            bounds: full_bounds(),
            content_mask: mask(),
            corner_radii: Corners::default(),
            corner_smoothing: 0.0,
            filters: smallvec::smallvec![ScaledFilter::Blur(scaled(8.0))],
            opacity: 1.0,
            is_start,
        }
    }

    fn backdrop() -> BackdropFilter {
        BackdropFilter {
            bounds: full_bounds(),
            content_mask: mask(),
            corner_radii: Corners::default(),
            filters: smallvec::smallvec![ScaledFilter::Blur(scaled(20.0))],
            opacity: 1.0,
            ..Default::default()
        }
    }

    fn surface() -> PaintSurface {
        PaintSurface {
            order: 0,
            bounds: full_bounds(),
            content_mask: mask(),
            source: SurfaceSource::Unsupported(Size::default()),
        }
    }

    #[test]
    fn backdrop_filter_sorts_before_a_later_overlapping_quad() {
        let mut scene = Scene::default();
        scene.insert_primitive(quad());
        scene.insert_primitive(backdrop());
        scene.insert_primitive(quad());

        assert!(matches!(
            batches(&mut scene).as_slice(),
            [
                PrimitiveBatch::Quads { .. },
                PrimitiveBatch::BackdropFilters(_),
                PrimitiveBatch::Quads { .. }
            ]
        ));
    }

    #[test]
    fn isolation_commands_preserve_order_pairing_and_replay() {
        for active_layer in [false, true] {
            let mut scene = Scene::default();

            if active_layer {
                scene.push_layer(full_bounds());
            }

            scene.insert_primitive(quad());
            scene.insert_primitive(boundary(true));
            scene.insert_primitive(detached_quad());
            scene.insert_primitive(boundary(true));
            scene.insert_primitive(quad());
            scene.insert_primitive(boundary(true));
            scene.insert_primitive(surface());
            scene.insert_primitive(boundary(false));
            scene.insert_primitive(boundary(false));
            scene.insert_primitive(detached_quad());
            scene.insert_primitive(boundary(false));
            scene.insert_primitive(detached_quad());

            if active_layer {
                scene.pop_layer();
            }

            scene.finish();
            assert_eq!(scene.render_plan().requirements().isolated_target_count, 3);

            let commands: Vec<_> = scene
                .render_commands()
                .iter()
                .map(|command| match command {
                    RenderCommand::BeginFilter {
                        boundary_index,
                        target: FilterRenderTarget::Isolated(target),
                    } => ("start", Some((*boundary_index, target.as_usize()))),
                    RenderCommand::EndFilter {
                        boundary_index,
                        target: FilterRenderTarget::Isolated(target),
                        ..
                    } => ("end", Some((*boundary_index, target.as_usize()))),
                    RenderCommand::Batch(PrimitiveBatch::Quads { .. }) => ("quad", None),
                    RenderCommand::Batch(PrimitiveBatch::Surfaces(_)) => ("surface", None),
                    other => panic!("unexpected command: {other:?}"),
                })
                .collect();
            assert_eq!(
                commands,
                [
                    ("quad", None),
                    ("start", Some((0, 0))),
                    ("quad", None),
                    ("start", Some((1, 1))),
                    ("quad", None),
                    ("start", Some((2, 2))),
                    ("surface", None),
                    ("end", Some((2, 2))),
                    ("end", Some((1, 1))),
                    ("quad", None),
                    ("end", Some((0, 0))),
                    ("quad", None),
                ]
            );

            let mut replay = Scene::default();
            replay.replay(0..scene.len(), &scene);
            replay.finish();
            assert_eq!(replay.render_commands(), scene.render_commands());
            assert_eq!(replay.surface_opacities(), &[1.0]);
            assert!(replay.layer_stack.is_empty());
            assert!(!replay.is_in_filter_group());
        }
    }

    #[test]
    fn unmatched_filter_start_renders_inline() {
        let mut scene = Scene::default();
        scene.insert_primitive(boundary(true));
        scene.insert_primitive(quad());
        scene.finish();

        let mut commands = scene.render_commands().iter();
        assert!(matches!(
            commands.next(),
            Some(RenderCommand::BeginFilter {
                target: FilterRenderTarget::Inline,
                ..
            })
        ));
        assert!(matches!(
            commands.next(),
            Some(RenderCommand::Batch(PrimitiveBatch::Quads { .. }))
        ));
        assert!(commands.next().is_none());
        assert!(!scene.requires_offscreen_rendering());
    }

    fn opacity_group(scene: &mut Scene, opacity: f32, content: impl FnOnce(&mut Scene)) {
        // As `Window::with_element_opacity` marks it: the whole window.
        let window = Bounds::new(Point::default(), Size::new(scaled(900.0), scaled(900.0)));
        let marker = |is_start| FilterBoundary {
            bounds: window,
            content_mask: ContentMask { bounds: window, ..Default::default() },
            filters: Default::default(),
            opacity,
            ..boundary(is_start)
        };
        scene.insert_primitive(marker(true));
        content(scene);
        scene.insert_primitive(marker(false));
    }

    fn red(quad: Quad) -> Quad {
        Quad {
            background: crate::hsla(0., 1., 0.5, 0.8).into(),
            ..quad
        }
    }

    fn alphas(scene: &Scene) -> Vec<f32> {
        scene.quads.iter().map(|q| q.background.colors[0].color.a).collect()
    }

    #[test]
    fn an_opacity_group_of_separate_primitives_needs_no_target() {
        let mut scene = Scene::default();
        scene.insert_primitive(red(quad()));
        opacity_group(&mut scene, 0.5, |scene| {
            scene.insert_primitive(red(quad()));
            opacity_group(scene, 0.5, |scene| scene.insert_primitive(red(detached_quad())));
        });
        scene.insert_primitive(red(quad()));
        scene.finish();
        assert!(!scene.requires_offscreen_rendering());
        assert!(
            scene
                .render_commands()
                .iter()
                .all(|command| matches!(command, RenderCommand::Batch(PrimitiveBatch::Quads { .. })))
        );
        assert_eq!(alphas(&scene), [0.8, 0.4, 0.2, 0.8]);

        // Finished again, or replayed into the next frame, it looks the same.
        scene.finish();
        assert_eq!(alphas(&scene), [0.8, 0.4, 0.2, 0.8]);
        let mut replay = Scene::default();
        replay.replay(0..scene.len(), &scene);
        replay.finish();
        assert_eq!(alphas(&replay), [0.8, 0.4, 0.2, 0.8]);
        assert!(!replay.requires_offscreen_rendering());
    }

    #[test]
    fn an_opacity_group_at_zero_is_not_drawn() {
        let mut scene = Scene::default();
        scene.insert_primitive(red(quad()));
        opacity_group(&mut scene, 0., |scene| {
            scene.insert_primitive(red(quad()));
            scene.insert_primitive(red(quad()));
        });
        scene.insert_primitive(red(quad()));
        scene.finish();
        assert!(!scene.requires_offscreen_rendering());
        assert_eq!(scene.quads.len(), 2);
        // Shown in the next frame, it is there to replay.
        let mut replay = Scene::default();
        replay.replay(0..scene.len(), &scene);
        assert_eq!(replay.quads.len(), 4);
    }

    #[test]
    fn a_group_clipped_by_its_scroller_is_drawn_in_place_only_inside_the_clip() {
        for (clip, isolated) in [(100., 0), (50., 1)] {
            let mut scene = Scene::default();
            let marker = |is_start| FilterBoundary {
                filters: Default::default(),
                opacity: 0.5,
                bounds: Bounds::new(Point::default(), Size::new(scaled(900.), scaled(900.))),
                content_mask: ContentMask {
                    bounds: Bounds::new(Point::default(), Size::new(scaled(clip), scaled(clip))),
                    ..Default::default()
                },
                ..boundary(is_start)
            };
            scene.insert_primitive(marker(true));
            scene.insert_primitive(red(quad()));
            scene.insert_primitive(marker(false));
            scene.finish();
            assert_eq!(scene.render_plan().requirements().isolated_filter_count, isolated);
        }
    }

    #[test]
    fn an_opacity_group_keeps_its_target_when_fading_each_primitive_would_show() {
        let bordered = Quad {
            border_color: crate::hsla(0., 0., 1., 1.).into(),
            border_widths: Edges::all(scaled(1.)),
            ..red(quad())
        };
        let contents: [&dyn Fn(&mut Scene); 4] = [
            // One over the other: the lower would show through.
            &|scene| {
                scene.insert_primitive(red(quad()));
                scene.insert_primitive(red(quad()));
            },
            // A border is drawn over the background.
            &|scene| scene.insert_primitive(bordered),
            // Video takes no opacity of its own.
            &|scene| scene.insert_primitive(surface()),
            &|scene| scene.insert_primitive(backdrop()),
        ];
        for content in contents {
            let mut scene = Scene::default();
            opacity_group(&mut scene, 0.5, content);
            scene.finish();
            assert_eq!(scene.render_plan().requirements().isolated_filter_count, 1);
            assert!(alphas(&scene).iter().all(|alpha| *alpha == 0.8));
        }
        // Nor does a group fade what a target inside it composites.
        let mut scene = Scene::default();
        opacity_group(&mut scene, 0.5, |scene| {
            scene.insert_primitive(red(detached_quad()));
            scene.insert_primitive(boundary(true));
            scene.insert_primitive(red(quad()));
            scene.insert_primitive(boundary(false));
        });
        scene.finish();
        assert_eq!(scene.render_plan().requirements().isolated_filter_count, 2);
    }

    #[test]
    fn finish_rebuilds_the_plan_after_direct_primitive_mutation() {
        let mut scene = Scene::default();
        scene.insert_primitive(quad());
        scene.finish();
        let commands = scene.render_commands().to_vec();

        // Primitive storage is public, so direct mutation must change the compiled plan.
        scene.quads.push(quad());
        scene.finish();
        assert_ne!(scene.render_commands(), commands);
        assert_eq!(scene.render_plan().requirements().instance_batch_count, 1);
    }

    #[test]
    fn render_plan_reuses_its_command_allocation_across_frames() {
        let mut scene = Scene::default();
        for _ in 0..32 {
            scene.insert_primitive(quad());
        }
        scene.finish();
        let capacity = scene.render_plan.commands.capacity();
        assert!(capacity >= 32);

        scene.clear();
        assert_eq!(scene.render_plan.commands.capacity(), capacity);
        scene.insert_primitive(quad());
        scene.finish();
        assert_eq!(scene.render_plan.commands.capacity(), capacity);
    }

    #[test]
    fn an_erasing_quad_is_a_batch_of_its_own() {
        let mut scene = Scene::default();
        for padding in [0, 0, Quad::ERASES, 0] {
            scene.insert_primitive(Quad { padding, ..quad() });
        }
        let erases = batches(&mut scene)
            .into_iter()
            .map(|batch| match batch {
                PrimitiveBatch::Quads { range, erases, .. } => (range, erases),
                other => panic!("unexpected batch: {other:?}"),
            })
            .collect::<Vec<_>>();
        assert_eq!(erases, vec![(0..2, false), (2..3, true), (3..4, false)]);
    }

    #[test]
    fn maximum_draw_order_is_not_treated_as_an_empty_batch_cursor() {
        let mut scene = Scene::default();
        let mut quad = quad();
        quad.order = DrawOrder::MAX;
        scene.quads.push(quad);
        scene.finish();

        assert!(matches!(
            scene.render_commands(),
            [RenderCommand::Batch(PrimitiveBatch::Quads { range, smoothed: false, erases: false })]
                if range == &(0..1)
        ));
    }

    #[test]
    fn filter_requirements_distinguish_opacity_from_blur() {
        for (name, group, content_blur, backdrop_blur) in [
            ("ordinary quad", false, false, false),
            ("opacity", true, false, false),
            ("content blur", true, true, false),
            ("backdrop blur", false, false, true),
            ("backdrop inside opacity", true, false, true),
        ] {
            let mut scene = Scene::default();
            let mut start = boundary(true);

            if !content_blur {
                start.filters.clear();
                start.opacity = 0.5;
            }

            if group {
                scene.insert_primitive(start.clone());
            }

            if backdrop_blur {
                scene.insert_primitive(backdrop());
            }

            // Two quads, one over the other: a group of them keeps its target.
            scene.insert_primitive(quad());
            scene.insert_primitive(quad());

            if group {
                scene.insert_primitive(FilterBoundary {
                    is_start: false,
                    ..start
                });
            }

            scene.finish();

            let requirements = scene.render_plan().requirements();
            assert_eq!(
                (
                    requirements.uses_offscreen_target,
                    requirements.uses_blur_target
                ),
                (group || backdrop_blur, content_blur || backdrop_blur),
                "{name}"
            );
        }
    }

    #[test]
    fn fast_replay_preserves_order_and_filter_isolation() {
        let rect = |x: f32, y: f32, w: f32, h: f32| Bounds {
            origin: point(ScaledPixels(x), ScaledPixels(y)),
            size: Size {
                width: ScaledPixels(w),
                height: ScaledPixels(h),
            },
        };
        let make_quad = |x: f32, y: f32, w: f32, h: f32, alpha: f32| Quad {
            bounds: rect(x, y, w, h),
            content_mask: ContentMask {
                bounds: rect(0., 0., 400., 400.),
                ..Default::default()
            },
            background: Background::from(crate::hsla(0.2, 0.5, 0.5, alpha)).into(),
            ..Default::default()
        };

        // Build a cached panel slice with overlapping quads AND an isolated opacity group.
        let mut prev = Scene::default();
        prev.insert_primitive(make_quad(0., 0., 100., 100., 1.0));
        let slice_start = prev.len();
        prev.insert_primitive(make_quad(120., 10., 80., 80., 1.0));
        prev.insert_primitive(make_quad(130., 20., 40., 40., 0.8));
        let group = FilterBoundary {
            order: 0,
            bounds: rect(120., 100., 80., 80.),
            content_mask: ContentMask {
                bounds: rect(0., 0., 400., 400.),
                ..Default::default()
            },
            corner_radii: Corners::default(),
            corner_smoothing: 0.,
            filters: SmallVec::new(),
            opacity: 0.5,
            is_start: true,
        };
        prev.insert_primitive(group.clone());
        prev.insert_primitive(make_quad(125., 105., 50., 50., 1.0));
        prev.insert_primitive(make_quad(130., 110., 50., 50., 1.0));
        prev.insert_primitive(FilterBoundary {
            is_start: false,
            ..group
        });
        prev.insert_primitive(make_quad(120., 200., 60., 30., 1.0));
        let slice_end = prev.len();
        prev.finish();

        // Replay into a new scene after a prior panel and before a later panel.
        let mut next = Scene::default();
        next.insert_primitive(make_quad(0., 0., 100., 100., 1.0));
        next.insert_primitive(make_quad(10., 10., 80., 80., 1.0));
        next.replay(slice_start..slice_end, &prev);
        next.insert_primitive(make_quad(250., 10., 60., 60., 1.0));
        next.finish();

        // Every primitive in the replayed slice preserves relative order and
        // stays strictly separated from the earlier and later panels around the group.
        assert_eq!(next.filter_boundaries.len(), 2);
        let start_ord = next.filter_boundaries[0].order;
        let end_ord = next.filter_boundaries[1].order;
        assert!(start_ord < end_ord);
        // The two quads inside the group are strictly between start_ord and end_ord.
        let inside = next
            .quads
            .iter()
            .filter(|q| q.order > start_ord && q.order < end_ord)
            .count();
        assert_eq!(inside, 2, "exactly the two overlapping group quads fall inside the group");
        // The trailing quad from the later panel sorts strictly after the group.
        let trailing = next
            .quads
            .iter()
            .find(|q| q.bounds.origin.x == ScaledPixels(250.))
            .unwrap();
        assert!(trailing.order > end_ord);
        // The earlier panel's quads stay strictly before the group.
        for q in next
            .quads
            .iter()
            .filter(|q| q.bounds.origin.x < ScaledPixels(100.))
        {
            assert!(q.order < start_ord);
        }
    }

    /// A cached view replayed in one pass stacks as it does when each
    /// primitive is inserted again, for random overlapping content.
    #[test]
    fn fast_replay_stacks_like_inserting_each_primitive() {
        use crate::size;
        let mut seed = 7u64;
        let mut random = move |n: u64| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) % n
        };
        let mut compared = 0;
        for _ in 0..300 {
            let mut quad = |scene: &mut Scene, id: usize| {
                let at = |v: u64| ScaledPixels(v as f32);
                scene.insert_primitive(Quad {
                    bounds: Bounds::new(
                        point(at(random(300)), at(random(300))),
                        size(at(10 + random(120)), at(10 + random(120))),
                    ),
                    content_mask: ContentMask {
                        bounds: Bounds::new(
                            point(at(random(100)), at(random(100))),
                            size(at(250), at(250)),
                        ),
                        ..Default::default()
                    },
                    // Names the quad in the finished, sorted scene.
                    corner_smoothing: id as f32,
                    ..Default::default()
                });
                random(6)
            };
            let boundary = |is_start| FilterBoundary {
                order: 0,
                bounds: Bounds::new(Point::default(), size(ScaledPixels(400.), ScaledPixels(400.))),
                content_mask: ContentMask {
                    bounds: Bounds::new(Point::default(), size(ScaledPixels(400.), ScaledPixels(400.))),
                    ..Default::default()
                },
                corner_radii: Corners::default(),
                corner_smoothing: 0.,
                filters: SmallVec::new(),
                opacity: 0.5,
                is_start,
            };
            let mut prev = Scene::default();
            for id in 1000..1006 {
                quad(&mut prev, id);
            }
            let start = prev.len();
            let (mut layer, mut group) = (false, false);
            for id in 0..16 {
                match quad(&mut prev, id) {
                    0 if !layer => {
                        // A layer's bounds cover what it draws.
                        prev.push_layer(boundary(true).bounds);
                        layer = true;
                    }
                    1 if layer => {
                        prev.pop_layer();
                        layer = false;
                    }
                    2 if !layer => {
                        group = !group;
                        prev.insert_primitive(boundary(group));
                    }
                    _ => {}
                }
            }
            if layer {
                prev.pop_layer();
            }
            if group {
                prev.insert_primitive(boundary(false));
            }
            let range = start..prev.len();

            // The same scene around it, replayed in one pass and one by one.
            let mut fast = Scene::default();
            for id in 2000..2008 {
                quad(&mut fast, id);
            }
            let before = fast.paint_operations.clone();
            let mut slow = Scene::default();
            for op in before {
                slow.insert_operation(op);
            }
            assert!(fast.try_fast_replay(&prev.paint_operations[range.clone()], &mut |_, _| false));
            for op in &prev.paint_operations[range] {
                slow.insert_operation(op.clone());
            }
            let replayed = fast.len();
            for id in 3000..3008 {
                quad(&mut fast, id);
            }
            for op in fast.paint_operations[replayed..].to_vec() {
                slow.insert_operation(op);
            }

            let drawn = |scene: &Scene| -> Vec<(u32, Bounds<ScaledPixels>, DrawOrder)> {
                let mut all: Vec<_> = scene
                    .quads
                    .iter()
                    .map(|q| {
                        let shown = q.bounds.intersect(&q.content_mask.bounds);
                        (q.corner_smoothing as u32, shown, q.order)
                    })
                    .chain(scene.filter_boundaries.iter().enumerate().map(|(i, b)| {
                        (10_000 + i as u32, b.bounds, b.order)
                    }))
                    .collect();
                all.sort_by_key(|(id, ..)| *id);
                all
            };
            let (fast, slow) = (drawn(&fast), drawn(&slow));
            assert_eq!(fast.len(), slow.len());
            for (i, a) in slow.iter().enumerate() {
                assert_eq!((a.0, a.1), (fast[i].0, fast[i].1));
                for (j, b) in slow.iter().enumerate().skip(i + 1) {
                    if a.1.intersects(&b.1) {
                        assert_eq!(a.2.cmp(&b.2), fast[i].2.cmp(&fast[j].2), "{} and {}", a.0, b.0);
                        compared += 1;
                    }
                }
            }
        }
        assert!(compared > 10_000, "{compared}");
    }
}
