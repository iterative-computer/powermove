//! Reference frames of documents for the quality gates
//! (docs/engine/gate-policy.md).
//!
//! Authored values (keyframes, world matrices, anchors, opacity, blend
//! names, colors, fills) are evaluated by `pm-eval`, whose own gates keep
//! them exact. Coverage, compositing and color math come from
//! `pm-reference`, never from the engine's renderer. The reading of the
//! document is shared with the engine (`plan::derived_scale`,
//! `normalize_fill`, `project_color`, `blend_mode`, `has_masks`,
//! `vector::level2`): a bug there would be in both, which the interior
//! check against today's capture still catches.
//!
//! Modelled so far: the composition background (solid, linear and radial
//! gradients, none), 2D solid layers (world matrix, size anchor, opacity,
//! blend mode, radius) and 2D shape layers (shapes and editable paths:
//! fills and strokes) in projects that composite in E, with their built-in
//! effects (`pm_reference::effects`, from the kernel's GLSL; Grain and
//! Displace excepted).
//! SVG paths, gradients, normal groups and clips use independent f64 paint
//! on a 16× grid. Unsupported SVG constructs use separate resvg 32× samples;
//! their RGBA8 paint quantization remains a reference limitation. Other image
//! layers and unmodelled content leave their affected footprint unreferenced
//! (NaN), or the whole frame when that footprint cannot be bounded. The comparator judges unreferenced
//! pixels against today's capture until the lane that owns that content
//! models it here (gate-policy.md, "Who converts what").

use pm_eval::node;
use pm_eval::{Comp, Evaluator, Scope};
use pm_model::{Document, Node};
use pm_protocol::color::{Precision, WorkingEncoding};
use pm_reference::compare::{Class, classify};
use pm_reference::composite::{Blend, Rgba, blend, scale};
use pm_reference::effects::Open;
use pm_render::AssetResolver;

use super::reference::{
    content_pixels, footprint, gradient, hex, isolated_own_layer, reference_blend, svg_pixels,
    svg_source, unreference,
};

/// A proof variant for one layer's effects (L6): only the layer at `index`
/// draws, at full opacity, normal blend, without motion blur, transitions
/// or matte, at float depth; with its effects or (`effects` false)
/// without them. Content, masks and transforms stay authored.
pub fn isolated_effect_layer(document: &Document, index: usize, effects: bool) -> Document {
    use pm_model::Value;
    let mut root = isolated_own_layer(document, index)
        .to_value()
        .expect("isolated project");
    let original = document.to_value().expect("project root");
    let fx = match &original {
        Value::Object(fields) => match fields.get("layers") {
            Some(Value::Array(layers)) => match &layers[index] {
                Value::Object(layer) => layer.get("fx").cloned(),
                _ => None,
            },
            _ => None,
        },
        _ => None,
    };
    let Value::Object(fields) = &mut root else {
        panic!("project root is not an object");
    };
    let Some(Value::Array(layers)) = fields.get_mut("layers") else {
        panic!("open composition layers are not an array");
    };
    let Value::Object(layer) = &mut layers[index] else {
        panic!("layer is not an object");
    };
    if effects && let Some(fx) = fx {
        layer.insert("fx", fx);
    }
    layer.insert("mblur", Value::Bool(false));
    if let Some(Value::Object(properties)) = layer.get_mut("p")
        && let Some(Value::Object(channel)) = properties.get_mut("opacity")
    {
        channel.insert("v", Value::Number(100.0));
        channel.insert("kf", Value::Array(Vec::new()));
        channel.insert("expr", Value::Null);
    }
    Document::new(Some(root), document.revision())
}

/// A reference frame.
#[derive(Clone)]
pub struct Reference {
    pub width: usize,
    pub height: usize,
    /// Premultiplied RGBA in the working encoding; NaN where not modelled.
    pub rgba: Vec<f64>,
    /// Pixels where modelled content is partially covered.
    pub edge: Vec<bool>,
    /// Pixels an effect took from fractional texture positions.
    pub resampled: Vec<bool>,
    /// Pixels whose value the formula leaves open (a Posterize level at a
    /// storage boundary, Gradient's hash dither), composited like `rgba`.
    pub open: Vec<Option<Open>>,
    /// What the frame holds that is not modelled (empty when nothing).
    pub unmodelled: Vec<String>,
    /// An unmodelled layer's footprint could not be bounded: the whole
    /// frame is unreferenced.
    pub whole_frame: bool,
}

impl Reference {
    /// Pixel classes: edges and resampled pixels grown by 2 pixels;
    /// interior elsewhere.
    pub fn classes(&self) -> Vec<Class> {
        classify(&self.edge, &self.resampled, self.width, self.height, 2)
    }

    /// The reference with each open pixel at the value its formula allows
    /// nearest to `engine` (E-R3: the nearest level of the reference).
    pub fn resolved(&self, engine: &[f64]) -> Reference {
        let mut out = self.clone();
        for (i, open) in self.open.iter().enumerate() {
            // An unreferenced pixel stays unreferenced.
            if self.rgba[i * 4 + 3].is_nan() {
                continue;
            }
            if let Some(open) = open {
                let e = [
                    engine[i * 4],
                    engine[i * 4 + 1],
                    engine[i * 4 + 2],
                    engine[i * 4 + 3],
                ];
                out.rgba[i * 4..][..4].copy_from_slice(&open.nearest(e));
            }
        }
        out
    }

    /// [`Reference::opaque`] of the frame resolved against an opaque
    /// engine frame.
    pub fn opaque_resolved(&self, engine: &[f64]) -> Reference {
        let mut opaque = Reference {
            rgba: self.opaque(),
            ..self.clone()
        };
        let over_black = |c: Rgba| -> Rgba {
            [
                c[0].clamp(0.0, 1.0),
                c[1].clamp(0.0, 1.0),
                c[2].clamp(0.0, 1.0),
                1.0,
            ]
        };
        opaque.open = self
            .open
            .iter()
            .map(|o| {
                o.as_ref().map(|o| match o {
                    Open::Points(p) => Open::Points(p.iter().map(|c| over_black(*c)).collect()),
                    Open::Range(lo, hi) => Open::Range(over_black(*lo), over_black(*hi)),
                })
            })
            .collect();
        opaque.resolved(engine)
    }

    /// The capture's opaque view: color over black clamped to 0…1, alpha 1.
    pub fn opaque(&self) -> Vec<f64> {
        self.rgba
            .chunks_exact(4)
            .flat_map(|p| {
                let a = if p[3].is_nan() { f64::NAN } else { 1.0 };
                [
                    p[0].clamp(0.0, 1.0),
                    p[1].clamp(0.0, 1.0),
                    p[2].clamp(0.0, 1.0),
                    a,
                ]
            })
            .collect()
    }

    /// The share of pixels the reference models.
    pub fn modelled(&self) -> f64 {
        let n = self.rgba.chunks_exact(4).filter(|p| !p[3].is_nan()).count();
        n as f64 / (self.width * self.height).max(1) as f64
    }

    pub fn alpha(&self) -> Vec<f64> {
        self.rgba.chunks_exact(4).map(|p| p[3]).collect()
    }
}

/// The reference frame of `composition` at `time`, `width × height`
/// output pixels at the legacy derived scale, with or without the
/// background (transparent captures draw none), with `samples` motion-blur
/// samples per blurred layer (1: none). `effects`: the definitions the
/// engine draws with (for effect padding). `assets` resolves SVG source bytes.
#[allow(clippy::too_many_arguments)]
pub fn render(
    document: &Document,
    composition: &str,
    time: pm_protocol::common::Ticks,
    width: u32,
    height: u32,
    background: bool,
    samples: u32,
    effects: &pm_render::effects::Effects,
    assets: &dyn AssetResolver,
) -> Reference {
    let (w, h) = (width as usize, height as usize);
    let mut out = Reference {
        width: w,
        height: h,
        rgba: vec![0.0; w * h * 4],
        edge: vec![false; w * h],
        resampled: vec![false; w * h],
        open: vec![None; w * h],
        unmodelled: Vec::new(),
        whole_frame: false,
    };
    if let Err(why) = draw(
        document,
        composition,
        time,
        &mut out,
        background,
        samples,
        effects,
        assets,
    ) {
        out.unmodelled.push(why);
        out.rgba.fill(f64::NAN);
    }
    for (i, open) in out.open.iter_mut().enumerate() {
        if out.rgba[i * 4 + 3].is_nan() {
            *open = None;
        }
        // A value the formula leaves open is judged against the reference,
        // like a resampled one: today's is one value of it.
        out.resampled[i] |= open.is_some();
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn draw(
    document: &Document,
    composition: &str,
    time: pm_protocol::common::Ticks,
    out: &mut Reference,
    background: bool,
    samples: u32,
    effects: &pm_render::effects::Effects,
    assets: &dyn AssetResolver,
) -> Result<(), String> {
    let (w, h) = (out.width, out.height);
    let root = document.root().ok_or("no document")?;
    let color = pm_render::composite::color::project_color(root)?;
    if color.working() != WorkingEncoding::Standard {
        return Err("linear-light compositing".into());
    }
    // 8-bit storage holds 0…1 only.
    let clamp = |c: Rgba| -> Rgba {
        if color.precision == Precision::Unorm8 {
            c.map(|v| v.clamp(0.0, 1.0))
        } else {
            c
        }
    };
    let comp = Comp::resolve(document, composition).map_err(|e| format!("{e:?}"))?;
    let seconds = comp.seconds_at(time.get());
    if background {
        let fill =
            pm_render::plan::normalize_fill(comp.member("backgroundFill"), comp.member("bg"));
        for y in 0..h {
            for x in 0..w {
                let c: Rgba = match fill.kind.as_str() {
                    "none" => [0.0; 4],
                    "solid" => {
                        let c = hex(&fill.stops[0].0).ok_or("background color")?;
                        [c[0] * c[3], c[1] * c[3], c[2] * c[3], c[3]]
                    }
                    _ => {
                        let c = gradient(&fill, x, y, w, h).ok_or("background stops")?;
                        [c[0], c[1], c[2], 1.0]
                    }
                };
                out.rgba[(y * w + x) * 4..][..4].copy_from_slice(&clamp(c));
            }
        }
    }
    let (sx, sy) = pm_render::plan::derived_scale(&comp, w as u32, h as u32);
    // Expressions evaluate as the engine evaluates them (pm-eval with pm-expr).
    let mut ev =
        Evaluator::new().with_expressions(std::sync::Arc::new(pm_render::expr::PmExprEngine));
    let mut scope = Scope::new(&mut ev, &comp, &comp);
    let fail = |e: pm_eval::JsThrow| format!("evaluation: {e:?}");
    let layers: Vec<&Node> = comp.layers().iter().collect();
    let solo = layers
        .iter()
        .any(|l| node::truthy(node::member(Some(l), "solo")));
    // Motion blur (C-K4): a blurred layer is the average of its content at
    // `t + ((s + ½)/n − ½) · shutter / fps`, masked at the center time.
    let blur = (samples > 1).then(|| {
        let fps = pm_render::motion::level_fps(&comp);
        let shutter = pm_render::motion::shutter_frames(comp.node()) / fps;
        (0..samples)
            .map(|s| ((f64::from(s) + 0.5) / f64::from(samples) - 0.5) * shutter)
            .collect::<Vec<f64>>()
    });
    // Layers used as track mattes draw only through their targets.
    let matte_sources: Vec<pm_model::JsString> = layers
        .iter()
        .filter_map(|l| node::string(node::member(Some(l), "matteSource")).cloned())
        .collect();
    // Bottom (last) to top (first), with today's skip rules.
    for &layer in layers.iter().rev() {
        let ty = pm_render::js::member_string(layer, "type").unwrap_or_default();
        let flag = |k: &str| node::truthy(node::member(Some(layer), k));
        let group = flag("group") || ty == "group";
        if (solo && !flag("solo")) || matches!(ty.as_str(), "null" | "audio") {
            continue;
        }
        if node::string(node::member(Some(layer), "id"))
            .is_some_and(|id| matte_sources.contains(id))
        {
            continue;
        }
        if !group && !scope.active(layer, seconds).map_err(fail)? {
            continue;
        }
        let opacity = scope.num(layer, "opacity", seconds).map_err(fail)? / 100.0;
        let opacity = if opacity.is_nan() {
            opacity
        } else {
            opacity.clamp(0.0, 1.0)
        };
        if !group && opacity <= 0.001 {
            continue;
        }
        // What this reference does not model: the layer's footprint, grown
        // by its effects' padding, is unreferenced (and anything drawn over
        // it); the rest of the frame keeps its reference.
        let chain = if scope.has_renderable_effects(layer, seconds).map_err(fail)? {
            effect_chain(&mut scope, effects, layer, seconds)?
        } else {
            Some(Vec::new())
        };
        // A transition reads the whole stack below the layer and the stack
        // with it, so it is applied to the frame after the composite.
        let transition = layer_transition(&mut scope, effects, layer, seconds)?;
        let unmodelled = if group || ty == "precomp" {
            Some("groups and precomps")
        } else if !matches!(ty.as_str(), "solid" | "image" | "shape") {
            Some("other layer types")
        } else if flag("matteSource") {
            Some("mattes")
        } else if scope.is_3d_layer(layer).map_err(fail)? {
            Some("2.5D planes")
        } else if matches!(transition, Some(Err(_))) {
            Some("transitions")
        } else if chain.is_none() {
            Some("effects")
        } else {
            None
        };
        let chain = chain.unwrap_or_default();
        // A layer this reference does not draw under a transition leaves
        // the whole moved stack unreferenced.
        let transition = transition.map(|t| t.expect("unmodelled transitions are refused above"));
        macro_rules! skip_layer {
            () => {{
                if transition.is_some() {
                    out.rgba.fill(f64::NAN);
                    out.whole_frame = true;
                }
                continue;
            }};
        }
        let world = scope.world_matrix(layer, seconds).map_err(fail)?;
        let offset = scope.size_anchor_offset(layer, seconds).map_err(fail)?;
        let scaled = kurbo::Affine::new([
            world[0] * sx,
            world[1] * sy,
            world[2] * sx,
            world[3] * sy,
            world[4] * sx,
            world[5] * sy,
        ]);
        let device = scaled * kurbo::Affine::translate((offset.x, offset.y));
        if let Some(why) = unmodelled {
            if !out.unmodelled.iter().any(|u| u == why) {
                out.unmodelled.push(why.into());
            }
            let times: Vec<f64> = match &blur {
                Some(offsets) if flag("mblur") => offsets.iter().map(|o| seconds + o).collect(),
                _ => vec![seconds],
            };
            footprint(
                &mut scope,
                effects,
                layer,
                &ty,
                &times,
                seconds,
                (sx, sy),
                out,
            )?;
            skip_layer!();
        }
        let d = scope
            .ev
            .resolve_content(scope.comp, layer, seconds)
            .map_err(fail)?;
        let svg = if ty == "image" {
            svg_source(scope.comp.root(), &d, assets)?
        } else {
            None
        };
        if ty == "image" && svg.is_none() {
            // Resampled content no lane models yet: its box (centered on
            // the anchor), grown by a pixel, is unreferenced.
            if !out
                .unmodelled
                .iter()
                .any(|reason| reason == "resampled image content")
            {
                out.unmodelled.push("resampled image content".into());
            }
            if !chain.is_empty() {
                // Its effects reach as far as their padding.
                footprint(
                    &mut scope,
                    effects,
                    layer,
                    &ty,
                    &[seconds],
                    seconds,
                    (sx, sy),
                    out,
                )?;
                skip_layer!();
            }
            let sw = pm_render::js::or_number(pm_render::js::get(&d, "w"), w as f64);
            let sh = pm_render::js::or_number(pm_render::js::get(&d, "h"), h as f64);
            let rect = kurbo::Rect::new(-sw / 2.0, -sh / 2.0, sw / 2.0, sh / 2.0);
            unreference(out, &(device * kurbo::Shape::to_path(&rect, 1e-9)), 1);
            skip_layer!();
        }
        let mode = reference_blend(
            pm_render::composite::build::blend_mode(&mut scope, layer, seconds).map_err(fail)?,
        );
        let blurred = blur.as_ref().filter(|_| {
            scope
                .evaluated(
                    layer,
                    node::member(Some(layer), "mblur"),
                    seconds,
                    "l.mblur",
                )
                .is_ok_and(|v| v.truthy())
        });
        // The layer's own pixels: one draw, or the samples' average.
        let times: Vec<f64> = match blurred {
            Some(offsets) => offsets.iter().map(|o| seconds + o).collect(),
            None => vec![seconds],
        };
        let mut layer_px = vec![([0.0f64; 4], false); w * h];
        for &t in &times {
            let sample = if let Some(svg) = &svg {
                svg_pixels(&mut scope, layer, t, (sx, sy), w, h, svg)?
            } else {
                content_pixels(&mut scope, layer, &ty, t, (sx, sy), w, h)?
            };
            for (acc, (px, edge)) in layer_px.iter_mut().zip(sample) {
                for (sum, value) in acc.0.iter_mut().zip(px) {
                    *sum += value / times.len() as f64;
                }
                acc.1 |= edge;
            }
        }
        if blurred.is_some() {
            // Averaged edges are partial coverage wherever samples differ.
            for p in &mut layer_px {
                p.1 |= p.0[3] > 0.0 && p.0[3] < 1.0 - 1e-12;
            }
        }
        // Masks (at the center time), from the mask reference.
        if let Some((mask, band)) =
            super::mask_reference::layer_mask(&mut scope, layer, seconds, scaled, w, h)?
        {
            for (i, p) in layer_px.iter_mut().enumerate() {
                p.0 = scale(p.0, mask[i]);
                p.1 |= band[i];
            }
        }
        // Effects (after masks, before the composite), on the frame-sized
        // effect buffer the compositor gives a full-frame pass; a blurred
        // layer's accumulated samples are its input, at the center time
        // (docs/engine/motion.md).
        let mut layer_open: Vec<Option<Open>> = vec![None; w * h];
        if !chain.is_empty() {
            let applied = apply_effects(&chain, &layer_px, w, h, seconds, color.precision);
            let Some((image, open, resampled)) = applied else {
                if !out.unmodelled.iter().any(|u| u == "effects") {
                    out.unmodelled.push("effects".into());
                }
                footprint(
                    &mut scope,
                    effects,
                    layer,
                    &ty,
                    &[seconds],
                    seconds,
                    (sx, sy),
                    out,
                )?;
                skip_layer!();
            };
            for (i, p) in layer_px.iter_mut().enumerate() {
                let was = p.0;
                p.0 = image.at(i % w, i / w);
                if resampled && (p.0.iter().any(|v| *v != 0.0) || was.iter().any(|v| *v != 0.0)) {
                    out.resampled[i] = true;
                }
            }
            layer_open = open;
        }
        let before = transition.as_ref().map(|_| out.rgba.clone());
        for (i, (px, edge)) in layer_px.iter().enumerate() {
            if px[3] <= 0.0 && !edge && layer_open[i].is_none() && px.iter().all(|v| *v == 0.0) {
                continue;
            }
            out.edge[i] |= *edge;
            let dst = [
                out.rgba[i * 4],
                out.rgba[i * 4 + 1],
                out.rgba[i * 4 + 2],
                out.rgba[i * 4 + 3],
            ];
            // Normal is source-over on premultiplied values, which also adds
            // the light an effect writes at zero alpha (Chroma's fringes);
            // the W3C form drops it there and is equal everywhere else.
            let over = |src: Rgba, dst: Rgba| {
                let src = scale(src, opacity);
                clamp(if mode == Blend::Normal {
                    pm_reference::composite::porter_duff(
                        pm_reference::composite::Operator::SourceOver,
                        src,
                        dst,
                    )
                } else {
                    blend(mode, src, dst)
                })
            };
            out.rgba[i * 4..][..4].copy_from_slice(&over(*px, dst));
            out.open[i] =
                composite_open(*px, layer_open[i].as_ref(), dst, out.open[i].as_ref(), over);
        }
        if let (Some((id, params, edge_in, progress)), Some(before)) = (transition, before) {
            apply_transition(out, before, &id, &params, edge_in, progress);
        }
    }
    Ok(())
}

/// What stays open after compositing `src` (open at `mine`) over `dst`
/// (open at `below`): every allowed source over every allowed destination.
/// A range's extremes after compositing lie at its corners, colour and
/// alpha each at either end (source-over is bilinear in them; the blend
/// modes are monotone per channel).
pub fn composite_open(
    src: Rgba,
    mine: Option<&Open>,
    dst: Rgba,
    below: Option<&Open>,
    over: impl Fn(Rgba, Rgba) -> Rgba,
) -> Option<Open> {
    let corners = |lo: &Rgba, hi: &Rgba| -> Vec<Rgba> {
        [lo, hi]
            .iter()
            .flat_map(|c| [lo[3], hi[3]].map(|a| [c[0], c[1], c[2], a]))
            .collect()
    };
    let values_of = |open: Option<&Open>, value: Rgba| match open {
        Some(Open::Points(points)) => points.clone(),
        Some(Open::Range(lo, hi)) => corners(lo, hi),
        None => vec![value],
    };
    let ranged = matches!(mine, Some(Open::Range(..))) || matches!(below, Some(Open::Range(..)));
    let (mine, below) = (values_of(mine, src), values_of(below, dst));
    let values: Vec<Rgba> = mine
        .iter()
        .flat_map(|m| below.iter().map(|b| over(*m, *b)))
        .collect();
    if values.len() < 2 {
        return None;
    }
    Some(if ranged {
        let fold = |f: fn(f64, f64) -> f64, from: f64| -> Rgba {
            std::array::from_fn(|k| values.iter().map(|v| v[k]).fold(from, f))
        };
        Open::Range(
            fold(f64::min, f64::INFINITY),
            fold(f64::max, f64::NEG_INFINITY),
        )
    } else {
        Open::Points(values)
    })
}

/// A built-in transition step: definition, parameters, `edge === 'in'`,
/// progress.
pub type Transition = (String, Vec<pm_reference::effects::Param>, bool, f64);

/// The layer's active transition (`runTransition`): `None` when none runs,
/// `Some(Err)` when it is not a built-in the reference models.
pub fn layer_transition<'d>(
    scope: &mut Scope<'_, 'd>,
    effects: &pm_render::effects::Effects,
    layer: &'d Node,
    seconds: f64,
) -> Result<Option<Result<Transition, String>>, String> {
    use pm_protocol::definitions::DefinitionKind;
    use pm_reference::effects::Param;
    use pm_render::effects::plan::{Binding, transition_at};
    let step =
        transition_at(scope, effects, layer, seconds).map_err(|e| format!("evaluation: {e:?}"))?;
    let step = match step {
        Ok(Some(step)) => step,
        Ok(None) => return Ok(None),
        Err(feature) => return Ok(Some(Err(format!("transition: {feature}")))),
    };
    // A fork or an override by id is a user program, not the built-in.
    let builtin = pm_render::builtin_definitions()
        .definitions
        .iter()
        .any(|d| {
            d.id.as_str() == step.definition
                && d.kind == DefinitionKind::Transition
                && effects
                    .get(DefinitionKind::Transition, &step.definition)
                    .and_then(|drawn| drawn.glsl.as_ref().map(|g| &g.source))
                    == d.glsl.as_ref().map(|g| &g.source)
        });
    if !builtin || !pm_reference::effects::models_transition(&step.definition) {
        return Ok(Some(Err(format!("transition {}", step.definition))));
    }
    let params = step
        .params
        .iter()
        .map(|p| match &p.value {
            Binding::Float(v) => Some(Param::Float(*v)),
            Binding::Color(c) => Some(Param::Color(*c)),
            // The independent scalar/RGB reference has no collection formula.
            // Leave this case explicitly unreferenced; GPU pixel assertions
            // for stop collections live in effect_versions.rs.
            Binding::Stops(_) => None,
        })
        .collect::<Option<Vec<_>>>();
    let Some(params) = params else {
        return Ok(Some(Err(
            "gradient-stop transition is not reference-modeled".into(),
        )));
    };
    Ok(Some(Ok((
        step.definition,
        params,
        step.edge_in,
        step.progress,
    ))))
}

/// Runs a transition on the frame: `before` the stack below the layer,
/// `out` the stack with it. Moved pixels are resampled where the
/// transition samples away from the pixel; an open value below makes the
/// frame unreferenced where it is moved (the transition would mix it).
/// Returns the pixels the transition moved.
pub fn apply_transition(
    out: &mut Reference,
    before: Vec<f64>,
    id: &str,
    params: &[pm_reference::effects::Param],
    edge_in: bool,
    progress: f64,
) -> Vec<bool> {
    use pm_reference::effects::Image;
    let (w, h) = (out.width, out.height);
    let with_layer = out.rgba.clone();
    let (from, to) = if edge_in {
        (before, with_layer)
    } else {
        (with_layer, before)
    };
    let image = |rgba: Vec<f64>| Image {
        width: w,
        height: h,
        rgba,
    };
    let (from, to) = (image(from), image(to));
    let result = pm_reference::effects::transition(id, params, &from, &to, progress)
        .expect("a modelled transition");
    let open_below = out.open.iter().any(Option::is_some);
    fn px(img: &Image, i: usize) -> &[f64] {
        &img.rgba[i * 4..][..4]
    }
    let moved: Vec<bool> = (0..w * h)
        .map(|i| px(&from, i) != px(&to, i) || px(&result.image, i) != px(&to, i))
        .collect();
    for i in (0..w * h).filter(|&i| moved[i]) {
        if open_below {
            out.rgba[i * 4..][..4].fill(f64::NAN);
            out.open[i] = None;
            continue;
        }
        out.rgba[i * 4..][..4].copy_from_slice(px(&result.image, i));
        out.resampled[i] |= result.resampled;
        if let Some(open) = &result.open[i] {
            out.open[i] = Some(open.clone());
        }
    }
    moved
}

/// A built-in effect chain: each step's definition and parameters.
pub type Chain = Vec<(String, Vec<pm_reference::effects::Param>)>;

/// A layer's built-in effect chain as `(definition, parameters)`, when the
/// reference models every step (`pm_reference::effects::model`) and each is
/// the kernel's own definition; `None` otherwise.
pub fn effect_chain<'d>(
    scope: &mut Scope<'_, 'd>,
    effects: &pm_render::effects::Effects,
    layer: &'d Node,
    seconds: f64,
) -> Result<Option<Chain>, String> {
    use pm_reference::effects::Param;
    use pm_render::effects::plan::Binding;
    let steps = pm_render::effects::plan::effect_steps(scope, effects, layer, seconds)
        .map_err(|e| format!("evaluation: {e:?}"))?;
    let Ok(steps) = steps else {
        return Ok(None);
    };
    let builtins = pm_render::builtin_definitions();
    let mut chain = Vec::new();
    for step in steps {
        let kernel = builtins.definitions.iter().find(|d| {
            d.id.as_str() == step.definition
                && d.kind == pm_protocol::definitions::DefinitionKind::Effect
        });
        let drawn = effects.get(
            pm_protocol::definitions::DefinitionKind::Effect,
            &step.definition,
        );
        // A fork or an override by id is a user program: its formula is
        // its own GLSL, not the built-in's.
        let builtin = match (kernel, drawn) {
            (Some(k), Some(d)) => {
                k.glsl.as_ref().map(|g| &g.source) == d.glsl.as_ref().map(|g| &g.source)
            }
            _ => false,
        };
        if !builtin || step.clamp || pm_reference::effects::model(&step.definition).is_none() {
            return Ok(None);
        }
        let params = step
            .params
            .iter()
            .map(|p| match &p.value {
                Binding::Float(v) => Some(Param::Float(*v)),
                Binding::Color(c) => Some(Param::Color(*c)),
                // This reference models scalar/RGB built-ins, not stop arrays.
                Binding::Stops(_) => None,
            })
            .collect::<Option<Vec<_>>>();
        let Some(params) = params else {
            return Ok(None);
        };
        chain.push((step.definition, params));
    }
    Ok(Some(chain))
}

/// The chain over a `w × h` effect buffer holding the layer's pixels, as
/// the full-frame pass runs it: each effect's output stored at the
/// project's precision (8-bit storage holds 0…1). The image, what is open
/// at each pixel, and whether any step resampled; `None` when a step
/// leaves values open that a later step would transform.
#[allow(clippy::type_complexity)]
pub fn apply_effects(
    chain: &Chain,
    layer: &[(Rgba, bool)],
    w: usize,
    h: usize,
    seconds: f64,
    precision: Precision,
) -> Option<(pm_reference::effects::Image, Vec<Option<Open>>, bool)> {
    use pm_reference::effects::{Frame, Image, run};
    let mut image = Image {
        width: w,
        height: h,
        rgba: layer.iter().flat_map(|(p, _)| *p).collect(),
    };
    // The storage error of a value going into an effect.
    let storage = match precision {
        Precision::Unorm8 => 0.5 / 255.0,
        Precision::Float16 => 1.0 / 2048.0,
        _ => 1e-7,
    };
    let mut open = vec![None; w * h];
    let mut resampled = false;
    for (n, (id, params)) in chain.iter().enumerate() {
        if open.iter().any(Option::is_some) {
            return None;
        }
        let frame = Frame::full(&image, seconds);
        let out = run(id, params, &image, &frame, storage)?;
        resampled |= out.resampled;
        image = out.image;
        if precision == Precision::Unorm8 {
            for v in &mut image.rgba {
                *v = v.clamp(0.0, 1.0);
            }
        }
        open = out.open;
        if n + 1 == chain.len() && precision == Precision::Unorm8 {
            for o in open.iter_mut().flatten() {
                *o = match o {
                    Open::Points(p) => {
                        Open::Points(p.iter().map(|c| c.map(|v| v.clamp(0.0, 1.0))).collect())
                    }
                    Open::Range(lo, hi) => {
                        Open::Range(lo.map(|v| v.clamp(0.0, 1.0)), hi.map(|v| v.clamp(0.0, 1.0)))
                    }
                };
            }
        }
    }
    Some((image, open, resampled))
}
