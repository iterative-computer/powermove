//! Undoable edits for shape and mask paths, shape styles, and animators.

use super::keyframes::EaseSpec;
use pm_model::schema::{
    FollowPath, PathGeometry, PathMorph, PathPoint, ShapeAnimator, VectorFillRule, VectorPaint,
    VectorStroke,
};

#[derive(Clone, Debug, PartialEq)]
pub struct PointEdit {
    pub contour: usize,
    pub point_id: String,
    pub patch: PathPoint,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PathEdit {
    Append {
        contour: usize,
        point: PathPoint,
        prepend: bool,
    },
    EditPoints(Vec<PointEdit>),
    Insert {
        contour: usize,
        segment: usize,
        t: f64,
        point_id: String,
    },
    Delete {
        points: Vec<(usize, String)>,
    },
    Bend {
        contour: usize,
        segment: usize,
        t: f64,
        dx: f64,
        dy: f64,
    },
    Cut {
        contour: usize,
        point_id: String,
        duplicate_id: String,
    },
    SetClosed {
        contour: usize,
        closed: bool,
    },
    Reverse,
    OutlineStroke,
    Key,
    /// How the pair starting at this key morphs, and its ease.
    SetMorph {
        morph: PathMorph,
        ease: Option<EaseSpec>,
    },
    SetMorphGeometry {
        geometry: PathGeometry,
    },
    SetMorphTarget {
        source_layer_id: String,
        source_path_id: Option<String>,
    },
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct VectorStylePatch {
    pub stroke_style: Option<VectorStroke>,
    pub fill_paint: Option<VectorPaint>,
    pub stroke_paint: Option<VectorPaint>,
    pub fill_rule: Option<VectorFillRule>,
    pub fill_enabled: Option<bool>,
    pub stroke_width: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum StaggerOrder {
    Layer,
    FromCenter,
    Random { seed: u64 },
}

#[derive(Clone, Debug, PartialEq)]
pub enum VectorCommand {
    ConvertShape {
        layer_id: String,
        path_id: String,
        time: f64,
    },
    EditPath {
        layer_id: String,
        path_id: String,
        time: f64,
        edit: PathEdit,
    },
    SetStyle {
        layer_id: String,
        path_id: Option<String>,
        time: f64,
        patch: VectorStylePatch,
    },
    AddAnimator {
        layer_id: String,
        animator: ShapeAnimator,
    },
    SetAnimator {
        layer_id: String,
        animator_id: String,
        patch: ShapeAnimator,
    },
    RemoveAnimator {
        layer_id: String,
        animator_id: String,
    },
    ReorderAnimator {
        layer_id: String,
        animator_id: String,
        index: usize,
    },
    SetFollow {
        layer_id: String,
        binding: Option<FollowPath>,
    },
    StaggerChildren {
        layer_id: String,
        frames: i32,
        order: StaggerOrder,
    },
}

use pm_eval::{Comp, Evaluator, Scope, node};
use pm_model::{
    JsString, Map, Node, Value,
    schema::{Codec, PathContour, PointMirroring, ShapeAnimatorKind},
};
use pm_vector::{edit as geometry, kurbo::Vec2};

use super::{
    Cx,
    channels::{self, Step, key},
    new_id,
    properties::{self, SetProperty},
    track, values,
};
use crate::{
    error::CommandError,
    model::{self, LayerLoc},
};

impl VectorCommand {
    pub fn label(&self) -> String {
        match self {
            Self::ConvertShape { .. } => "Convert shape to path",
            Self::EditPath { edit, .. } => match edit {
                PathEdit::Append { .. } => "Draw path point",
                PathEdit::EditPoints(_) => "Edit path points",
                PathEdit::Insert { .. } => "Insert path point",
                PathEdit::Delete { .. } => "Delete path points",
                PathEdit::Bend { .. } => "Bend path segment",
                PathEdit::Cut { .. } => "Cut path",
                PathEdit::SetClosed { closed: true, .. } => "Close path",
                PathEdit::SetClosed { closed: false, .. } => "Open path",
                PathEdit::Reverse => "Reverse path",
                PathEdit::OutlineStroke => "Outline stroke",
                PathEdit::Key => "Key path",
                PathEdit::SetMorph { .. } => "Edit path morph",
                PathEdit::SetMorphGeometry { .. } | PathEdit::SetMorphTarget { .. } => {
                    "Set morph target"
                }
            },
            Self::SetStyle { .. } => "Edit vector style",
            Self::AddAnimator { .. } => "Add shape animator",
            Self::SetAnimator { .. } => "Edit shape animator",
            Self::RemoveAnimator { .. } => "Remove shape animator",
            Self::ReorderAnimator { .. } => "Reorder shape animator",
            Self::SetFollow { .. } => "Set follow path",
            Self::StaggerChildren { .. } => "Stagger children",
        }
        .to_owned()
    }

    pub(super) fn plan(&self, cx: &mut Cx<'_>) -> Result<(), CommandError> {
        let layer_id = match self {
            Self::ConvertShape { layer_id, .. }
            | Self::EditPath { layer_id, .. }
            | Self::SetStyle { layer_id, .. }
            | Self::AddAnimator { layer_id, .. }
            | Self::SetAnimator { layer_id, .. }
            | Self::RemoveAnimator { layer_id, .. }
            | Self::ReorderAnimator { layer_id, .. }
            | Self::SetFollow { layer_id, .. }
            | Self::StaggerChildren { layer_id, .. } => layer_id,
        };
        let (loc, mut layer) = cx.layer_mut_checked(layer_id)?;
        match self {
            Self::ConvertShape { path_id, time, .. } => {
                convert_shape(cx, &loc, &mut layer, path_id, *time)?;
            }
            Self::EditPath {
                path_id,
                time,
                edit,
                ..
            } => {
                edit_path(cx, &loc, &mut layer, path_id, *time, edit)?;
            }
            Self::SetStyle {
                path_id,
                time,
                patch,
                ..
            } => {
                return set_style(cx, &loc, layer, layer_id, path_id.as_deref(), *time, patch);
            }
            Self::SetFollow { binding, .. } => {
                if let Some(binding) = binding {
                    let target = binding
                        .layer_id
                        .as_ref()
                        .and_then(JsString::as_str)
                        .filter(|target| *target != layer_id)
                        .ok_or_else(|| invalid("Choose another layer containing a path."))?;
                    let target_loc = model::find_layer(cx.root(), target)
                        .ok_or_else(|| CommandError::LayerNotFound(target.to_owned()))?;
                    if target_loc.comp_id != loc.comp_id {
                        return Err(invalid(
                            "The follow target must be in the same composition.",
                        ));
                    }
                    let target_value = model::layer_at(cx.root(), &target_loc)
                        .ok_or_else(|| invalid("Follow target not found."))?;
                    let target_d = target_value.get("d");
                    let paths = node::array(node::member(target_d, "paths")).unwrap_or_default();
                    let id = binding.path_id.as_ref().and_then(JsString::as_str);
                    let parametric =
                        node::is_str(node::member(Some(target_value), "type"), "shape")
                            && paths.is_empty()
                            && id.is_none_or(|id| id == "shape");
                    if !parametric
                        && !paths.iter().any(|path| {
                            id.is_none_or(|id| node::is_str(node::member(Some(path), "id"), id))
                        })
                    {
                        return Err(invalid("Follow target path not found."));
                    }
                    let mut next = Some(target_value);
                    let mut visited = std::collections::HashSet::new();
                    while let Some(candidate) = next {
                        let candidate_id = node::string(node::member(Some(candidate), "id"))
                            .and_then(JsString::as_str)
                            .unwrap_or_default();
                        if candidate_id == layer_id || !visited.insert(candidate_id) {
                            return Err(invalid("Follow path would create a cycle."));
                        }
                        next = node::string(node::member(
                            node::member(Some(candidate), "followPath"),
                            "layerId",
                        ))
                        .and_then(JsString::as_str)
                        .and_then(|id| model::find_layer(cx.root(), id))
                        .and_then(|loc| model::layer_at(cx.root(), &loc));
                    }
                    let mut binding = binding.clone();
                    binding
                        .progress
                        .get_or_insert(pm_model::schema::Prop::Static(0.0));
                    binding
                        .orient
                        .get_or_insert(pm_model::schema::Prop::Static(false));
                    values::obj(&mut layer).insert("followPath", binding.encode());
                } else {
                    values::obj(&mut layer).remove("followPath");
                }
            }
            Self::StaggerChildren { frames, order, .. } => {
                return stagger(cx, &loc, &layer, layer_id, *frames, order);
            }
            _ => edit_animators(&mut layer, self)?,
        }
        cx.put_layer(&loc, layer)
    }
}

fn invalid(message: &str) -> CommandError {
    CommandError::Invalid(message.to_owned())
}

fn shape_content(layer: &mut Value) -> Result<&mut Map, CommandError> {
    if values::text(layer, "type") != Some("shape") {
        return Err(invalid("Choose a shape layer."));
    }
    Ok(object_member(values::obj(layer), "d"))
}

fn object_member<'a>(map: &'a mut Map, field: &str) -> &'a mut Map {
    if !map.get(field).is_some_and(|v| v.as_object().is_some()) {
        map.insert(field, Value::Object(Map::new()));
    }
    map.get_mut(field)
        .and_then(Value::as_object_mut)
        .expect("object")
}

fn path_location(layer: &Value, path_id: &str) -> Option<(Vec<Step>, String)> {
    if let Some(i) = layer
        .get("d")
        .and_then(|d| d.get("paths"))
        .and_then(Value::as_array)?
        .iter()
        .position(|path| values::text(path, "id") == Some(path_id))
    {
        return Some((
            vec![key("d"), key("paths"), Step::Index(i)],
            format!("g.{path_id}"),
        ));
    }
    mask_path_location(layer, path_id)
}

fn mask_path_location(layer: &Value, path_id: &str) -> Option<(Vec<Step>, String)> {
    let (i, mask) = layer
        .get("masks")?
        .as_array()?
        .iter()
        .enumerate()
        .find(|(_, m)| m.get("path").and_then(|path| values::text(path, "id")) == Some(path_id))?;
    Some((
        vec![key("masks"), Step::Index(i), key("path")],
        format!("mp.{}", values::text(mask, "id")?),
    ))
}

fn locate_path(layer: &Value, path_id: &str) -> Result<(Vec<Step>, String), CommandError> {
    path_location(layer, path_id)
        .or_else(|| mask_path_location(layer, path_id))
        .ok_or_else(|| invalid("Path not found."))
}

fn source_scope<'d>(
    root: &'d Node,
    loc: &LayerLoc,
) -> Result<(Comp<'d>, Comp<'d>, &'d Node), CommandError> {
    let open = model::open_comp_id(root).ok_or_else(|| invalid("Composition not found."))?;
    let cid = loc.comp_id.as_deref().unwrap_or(&open);
    let comp = Comp::in_root(root, cid, 0).map_err(|e| invalid(&e.to_string()))?;
    let project = Comp::in_root(root, &open, 0).map_err(|e| invalid(&e.to_string()))?;
    let node = model::layer_at(root, loc).ok_or_else(|| invalid("Layer not found."))?;
    Ok((comp, project, node))
}

fn node_at<'d>(mut node: &'d Node, steps: &[Step]) -> Option<&'d Node> {
    for step in steps {
        node = match step {
            Step::Key(field) => node::member(Some(node), field)?,
            Step::Index(i) => node::array(Some(node))?.get(*i)?,
        };
    }
    Some(node)
}

fn convert_shape(
    cx: &Cx<'_>,
    loc: &LayerLoc,
    layer: &mut Value,
    path_id: &str,
    time: f64,
) -> Result<(), CommandError> {
    values::finite(time, "time")?;
    if path_id.is_empty() || path_id.contains('.') {
        return Err(invalid("Choose a path ID without a period."));
    }
    let d = shape_content(layer)?;
    if d.get("paths")
        .and_then(Value::as_array)
        .is_some_and(|paths| !paths.is_empty())
    {
        return Err(invalid("The shape already contains editable paths."));
    }
    let geometry_fields = [
        "shape",
        "w",
        "h",
        "radius",
        "independentCorners",
        "radiusTL",
        "radiusTR",
        "radiusBR",
        "radiusBL",
        "smoothing",
        "points",
    ];
    // Copy the independent paint channels so adding a path also keeps
    // the existing preset's animated colors and stroke width.
    let line = d.get("shape").and_then(Value::as_str) == Some("line");
    let paint_channels: Vec<_> = [
        ("strokeWidth", "stroke"),
        ("fillEnabled", "fillEnabled"),
        ("fill", "color"),
        ("stroke", if line { "color" } else { "strokeColor" }),
    ]
    .into_iter()
    .filter_map(|(prop, field)| {
        d.get(field)
            .filter(|value| !track::keys_of(value).is_empty())
            .map(|value| (prop, value.clone()))
    })
    .collect();
    let mut times: Vec<_> = geometry_fields
        .iter()
        .filter_map(|field| d.get(field))
        .flat_map(track::keys_of)
        .filter_map(|key| {
            key.get("t")
                .and_then(Value::as_f64)
                .filter(|t| t.is_finite())
        })
        .collect();
    times.sort_by(f64::total_cmp);
    times.dedup_by(|a, b| *a == *b);

    let (comp, project, source_layer) = source_scope(cx.root(), loc)?;
    let mut ev =
        Evaluator::new().with_expressions(std::sync::Arc::new(pm_wasm::expr::PmExpressions));
    let mut scope = Scope::new(&mut ev, &comp, &project);
    let outline = scope
        .parametric_path_values(source_layer, time, true)
        .map_err(|e| invalid(&e.message))?
        .ok_or_else(|| invalid("This shape has no editable outline."))?;
    let mut path = super::masks::make_vector_path(path_id, "Path");
    let path = values::obj(&mut path);
    let props = object_member(path, "p");
    for name in ["strokeWidth", "fillEnabled", "fill", "stroke"] {
        if let Some(value) = outline
            .values
            .get(&JsString::from(name))
            .and_then(pm_eval::JsValue::to_json)
        {
            props.insert(name, values::property(value));
        }
    }
    for (name, mut channel) in paint_channels {
        for key in track::keys_mut(&mut channel) {
            values::obj(key).insert("i", values::s(&new_id("k")));
        }
        props.insert(name, channel);
    }
    let geometry = outline
        .geometry
        .as_ref()
        .ok_or_else(|| invalid("This shape has no editable outline."))?;
    let from = layer
        .get("from")
        .and_then(Value::as_f64)
        .unwrap_or_default();
    let mut channel = values::property(geometry.encode());
    for t in times {
        if let Some(sample) = scope
            .parametric_path_geometry(source_layer, from + t)
            .map_err(|e| invalid(&e.message))?
        {
            track::keys_mut(&mut channel).push(track::legacy_key(
                t,
                sample.encode(),
                "linear",
                new_id("k"),
            ));
        }
    }
    values::obj(&mut channel).insert("legacyShape", Value::Bool(true));
    props.insert("path", channel);
    shape_content(layer)?.insert("paths", Value::Array(vec![Value::Object(path.clone())]));
    Ok(())
}

fn edit_path(
    cx: &Cx<'_>,
    loc: &LayerLoc,
    layer: &mut Value,
    path_id: &str,
    time: f64,
    edit: &PathEdit,
) -> Result<(), CommandError> {
    let time = values::finite(time, "time")?;
    let fps = cx.fps(loc.comp_id.as_deref());
    let frame = track::playhead_key_time(layer, time, fps);
    let (steps, prefix) = locate_path(layer, path_id)?;
    if cx.origin().preserves_hand_edits(false) && properties::locked_intent(layer, &format!("{prefix}.path")) {
        return Err(invalid("This Path has protected hand edits."));
    }
    let (comp, project, source_layer) = source_scope(cx.root(), loc)?;
    let source_path = node_at(source_layer, &steps).ok_or_else(|| invalid("Path not found."))?;
    let mut ev =
        Evaluator::new().with_expressions(std::sync::Arc::new(pm_wasm::expr::PmExpressions));
    let mut scope = Scope::new(&mut ev, &comp, &project);
    let mut at_time = scope
        .editable_path(source_layer, source_path, time, &prefix)
        .map_err(|e| invalid(&e.message))?;
    let mut channel = channels::get(layer, &steps)
        .and_then(|p| p.get("p"))
        .and_then(|p| p.get("path"))
        .cloned();
    if channel.is_none() {
        channel = pm_eval::vector::migrate_path(&mut scope, source_layer, source_path, &prefix)
            .map_err(|e| invalid(&e.message))?;
    }
    let mut channel = channel.unwrap_or_else(|| values::property(at_time.encode()));
    let channel_fields = values::obj(&mut channel);
    let was_legacy = channel_fields.remove("legacyVertices").is_some()
        | channel_fields.remove("legacyShape").is_some();
    let selected_key = || {
        track::keys_of(&channel).iter().position(|key| {
            key.get("t")
                .and_then(Value::as_f64)
                .is_some_and(|t| (t - frame).abs() < 0.5 / fps)
        })
    };
    let key_index = selected_key();
    if matches!(edit, PathEdit::Key) && key_index.is_some() && !was_legacy {
        return Ok(());
    }
    let keyed = !track::keys_of(&channel).is_empty();
    let topology_edit = matches!(
        edit,
        PathEdit::Insert { .. }
            | PathEdit::Delete { .. }
            | PathEdit::Cut { .. }
            | PathEdit::Reverse
    );
    match edit {
        PathEdit::SetMorph { morph, ease } => {
            let i = key_index
                .filter(|i| i + 1 < track::keys_of(&channel).len())
                .ok_or_else(|| invalid("Choose the earlier key of a pair."))?;
            let keyframe = &mut track::keys_mut(&mut channel)[i];
            let mut settings = keyframe
                .get("morph")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            for (k, v) in morph.encode().as_object().expect("typed record").iter() {
                settings.insert(k.clone(), v.clone());
            }
            values::obj(keyframe).insert("morph", Value::Object(settings));
            if let Some(ease) = ease {
                let id = track::key_id(keyframe);
                track::apply_easing(track::keys_mut(&mut channel), &[(id, ease.clone(), None)])?;
            }
        }
        PathEdit::SetMorphTarget {
            source_layer_id,
            source_path_id,
        } => {
            let target = morph_source(cx, loc, source_layer_id, source_path_id.as_deref(), time)?;
            set_key(&mut channel, frame, target, fps);
        }
        PathEdit::SetMorphGeometry { geometry } => {
            let mut target = geometry.clone();
            validate_geometry(&target)?;
            ensure_ids(&mut target, "morph");
            set_key(&mut channel, frame, target, fps);
        }
        PathEdit::OutlineStroke => {
            let mut style_at = |t: f64| {
                // The outline uses the same evaluated style and width as the renderer.
                scope
                    .path_values(source_layer, source_path, t, &prefix)
                    .map(|evaluated| evaluated.path_values())
                    .map_err(|e| invalid(&e.message))
            };
            let at = style_at(time)?;
            if !at.stroke_width.is_finite() || at.stroke_width <= 0.0 {
                return Err(invalid("The path has no stroke to outline."));
            }
            let from = layer
                .get("from")
                .and_then(Value::as_f64)
                .unwrap_or_default();
            let fallback = at_time.clone();
            let convert = |geometry: PathGeometry, style: pm_vector::PathValues| {
                let stroke = style.stroke_style.unwrap_or_else(|| {
                    pm_vector::kurbo::Stroke::new(style.stroke_width.max(0.0))
                        .with_caps(pm_vector::kurbo::Cap::Butt)
                        .with_join(pm_vector::kurbo::Join::Miter)
                        .with_miter_limit(pm_vector::shape::CANVAS_MITER_LIMIT)
                });
                let outline = pm_vector::render::outline::stroke_outline(
                    &geometry::trace(&geometry),
                    &stroke,
                    style.stroke_align.as_ref(),
                    style.fill_rule.unwrap_or_default(),
                    0.01,
                );
                let mut geometry = geometry::from_bez_path(&outline);
                ensure_ids(&mut geometry, "outline");
                geometry.encode()
            };
            let original_v = channel
                .get("v")
                .and_then(|v| PathGeometry::decode(v.clone()).ok())
                .unwrap_or(fallback);
            let outlined_v = convert(original_v, style_at(from)?);
            values::obj(&mut channel).insert("v", outlined_v);
            for key in track::keys_mut(&mut channel) {
                let t = key.get("t").and_then(Value::as_f64).unwrap_or_default();
                if let Some(geometry) = key
                    .get("v")
                    .and_then(|v| PathGeometry::decode(v.clone()).ok())
                {
                    let outlined = convert(geometry, style_at(from + t)?);
                    let key = values::obj(key);
                    key.insert("v", outlined);
                    key.remove("morph");
                }
            }
            return store_outline(layer, &steps, channel, &at);
        }
        _ if topology_edit => {
            let snapshot = at_time.clone();
            change_geometry(&mut at_time, edit, None)?;
            if let Some(mut base) = channel
                .get("v")
                .and_then(|v| PathGeometry::decode(v.clone()).ok())
            {
                change_geometry(&mut base, edit, Some(&snapshot))?;
                values::obj(&mut channel).insert("v", base.encode());
            }
            for key in track::keys_mut(&mut channel) {
                if let Some(mut geometry) = key
                    .get("v")
                    .and_then(|v| PathGeometry::decode(v.clone()).ok())
                {
                    change_geometry(&mut geometry, edit, Some(&snapshot))?;
                    values::obj(key).insert("v", geometry.encode());
                }
            }
        }
        _ => {
            change_geometry(&mut at_time, edit, None)?;
            if keyed || matches!(edit, PathEdit::Key) {
                set_key(&mut channel, frame, at_time, fps);
            } else {
                values::obj(&mut channel).insert("v", at_time.encode());
            }
        }
    }
    let path = channels::get_mut(layer, &steps).expect("resolved path");
    object_member(values::obj(path), "p").insert("path", channel);
    Ok(())
}

fn set_key(channel: &mut Value, time: f64, geometry: PathGeometry, fps: f64) {
    track::set_snapped_key(
        channel,
        time,
        geometry.encode(),
        "linear",
        fps,
        true,
        || new_id("k"),
    );
}

fn ensure_ids(geometry: &mut PathGeometry, prefix: &str) {
    for (c, contour) in geometry.contours.iter_mut().flatten().enumerate() {
        for (p, point) in contour.points.iter_mut().flatten().enumerate() {
            point
                .id
                .get_or_insert_with(|| JsString::from(format!("{prefix}-{c}-{p}").as_str()));
        }
    }
}

fn validate_point(point: &PathPoint) -> Result<(), CommandError> {
    if [
        point.x,
        point.y,
        point.in_x,
        point.in_y,
        point.out_x,
        point.out_y,
        point.corner_radius,
    ]
    .into_iter()
    .flatten()
    .any(|n| !n.is_finite())
        || point.corner_radius.is_some_and(|r| r < 0.0)
    {
        return Err(invalid(
            "Point coordinates and corner radius must be finite, and radius must be nonnegative.",
        ));
    }
    Ok(())
}

fn validate_geometry(geometry: &PathGeometry) -> Result<(), CommandError> {
    let contours = geometry
        .contours
        .as_ref()
        .ok_or_else(|| invalid("A path needs a contour list."))?;
    for contour in contours {
        for point in contour.points.iter().flatten() {
            validate_point(point)?;
        }
    }
    Ok(())
}

fn find_point(contour: &PathContour, point: &str) -> Option<usize> {
    contour
        .points
        .iter()
        .flatten()
        .position(|p| p.id.as_ref().and_then(JsString::as_str) == Some(point))
}

fn change_geometry(
    shape: &mut PathGeometry,
    edit: &PathEdit,
    other_key: Option<&PathGeometry>,
) -> Result<(), CommandError> {
    let missing = || {
        if other_key.is_some() {
            Ok(())
        } else {
            Err(invalid("Contour, point, or segment not found."))
        }
    };
    let contours = shape.contours.get_or_insert_default();
    match edit {
        PathEdit::Append {
            contour,
            point,
            prepend,
        } => {
            validate_point(point)?;
            let id = point
                .id
                .as_ref()
                .and_then(JsString::as_str)
                .filter(|id| !id.is_empty())
                .ok_or_else(|| invalid("Give the point an ID."))?;
            if *contour == contours.len() {
                contours.push(PathContour {
                    closed: Some(false),
                    ..PathContour::default()
                });
            }
            let Some(contour) = contours.get_mut(*contour) else {
                return missing();
            };
            if contour.closed == Some(true) || find_point(contour, id).is_some() {
                return Err(invalid("This path cannot be extended at that point."));
            }
            let points = contour.points.get_or_insert_default();
            if *prepend {
                points.insert(0, point.clone());
            } else {
                points.push(point.clone());
            }
        }
        PathEdit::EditPoints(edits) => {
            for e in edits {
                validate_point(&e.patch)?;
                let Some(point) = contours.get_mut(e.contour).and_then(|contour| {
                    let i = find_point(contour, &e.point_id)?;
                    contour.points.as_mut()?.get_mut(i)
                }) else {
                    return missing();
                };
                merge_point(point, &e.patch);
            }
        }
        PathEdit::Insert {
            contour,
            segment,
            t,
            point_id,
        } => {
            let Some(c) = contours.get_mut(*contour) else {
                return missing();
            };
            let old = other_key.and_then(|g| g.contours.as_ref()?.get(*contour));
            let segment = old
                .and_then(|old| {
                    let point_id = old.points.as_ref()?.get(*segment)?.id.as_ref()?.as_str()?;
                    find_point(c, point_id)
                })
                .unwrap_or(*segment);
            let count = geometry::segment_count(c);
            if count == 0 {
                return missing();
            }
            if point_id.is_empty() || find_point(c, point_id).is_some() {
                return Err(invalid("New point IDs must be unique within the contour."));
            }
            let segment = if other_key.is_some() {
                segment.min(count - 1)
            } else {
                segment
            };
            if !geometry::insert_point(c, segment, *t, Some(JsString::from(point_id.as_str()))) {
                return Err(invalid(
                    "Insert needs a segment and a curve parameter between 0 and 1.",
                ));
            }
        }
        PathEdit::Delete { points } => {
            for (contour, id) in points {
                let Some(c) = contours.get_mut(*contour) else {
                    missing()?;
                    continue;
                };
                let Some(i) = find_point(c, id) else {
                    missing()?;
                    continue;
                };
                geometry::delete_point(c, i);
            }
        }
        PathEdit::Bend {
            contour,
            segment,
            t,
            dx,
            dy,
        } => {
            let Some(c) = contours.get_mut(*contour) else {
                return missing();
            };
            if !geometry::bend(c, *segment, *t, Vec2::new(*dx, *dy)) {
                return Err(invalid("Bend needs a valid segment and movement."));
            }
        }
        PathEdit::Cut {
            contour,
            point_id,
            duplicate_id,
        } => {
            let Some(c) = contours.get_mut(*contour) else {
                return missing();
            };
            let Some(i) = find_point(c, point_id) else {
                return missing();
            };
            if duplicate_id.is_empty() || find_point(c, duplicate_id).is_some() {
                return Err(invalid("The new endpoint needs a unique ID."));
            }
            let Some(second) = geometry::cut(c, i, JsString::from(duplicate_id.as_str())) else {
                return missing();
            };
            if let Some(tail) = second {
                contours.insert(contour + 1, tail);
            }
        }
        PathEdit::SetClosed { contour, closed } => {
            let Some(c) = contours.get_mut(*contour) else {
                return missing();
            };
            if *closed && c.points.as_ref().map_or(0, Vec::len) < 2 {
                return Err(invalid("Add at least two points before closing a path."));
            }
            c.closed = Some(*closed);
        }
        PathEdit::Reverse => {
            for contour in contours {
                geometry::reverse(contour);
            }
        }
        PathEdit::Key => {}
        _ => unreachable!("handled by edit_path"),
    }
    Ok(())
}

fn merge_point(point: &mut PathPoint, patch: &PathPoint) {
    let mut incoming = patch.in_x.is_some() || patch.in_y.is_some();
    let mut outgoing = patch.out_x.is_some() || patch.out_y.is_some();
    for (dst, src) in [
        (&mut point.x, patch.x),
        (&mut point.y, patch.y),
        (&mut point.in_x, patch.in_x),
        (&mut point.in_y, patch.in_y),
        (&mut point.out_x, patch.out_x),
        (&mut point.out_y, patch.out_y),
        (&mut point.corner_radius, patch.corner_radius),
    ] {
        if src.is_some() {
            *dst = src;
        }
    }
    if let Some(mode) = &patch.mirroring {
        point.mirroring = Some(mode.clone());
    }
    let Some(mode @ (PointMirroring::Angle | PointMirroring::AngleAndLength)) = &point.mirroring
    else {
        return;
    };
    if !incoming && !outgoing && patch.mirroring.is_some() {
        incoming = point.out_x.unwrap_or(0.0) == 0.0 && point.out_y.unwrap_or(0.0) == 0.0;
        outgoing = !incoming;
    }
    if incoming == outgoing {
        return;
    }
    let (moved, x, y) = if incoming {
        (
            Vec2::new(point.in_x.unwrap_or(0.0), point.in_y.unwrap_or(0.0)),
            &mut point.out_x,
            &mut point.out_y,
        )
    } else {
        (
            Vec2::new(point.out_x.unwrap_or(0.0), point.out_y.unwrap_or(0.0)),
            &mut point.in_x,
            &mut point.in_y,
        )
    };
    let other = Vec2::new(x.unwrap_or(0.0), y.unwrap_or(0.0));
    let opposite = if *mode == PointMirroring::Angle {
        if moved.hypot2() > 1e-16 {
            -moved.normalize() * other.hypot()
        } else {
            other
        }
    } else {
        -moved
    };
    *x = Some(opposite.x);
    *y = Some(opposite.y);
}

fn morph_source(
    cx: &Cx<'_>,
    loc: &LayerLoc,
    source_layer_id: &str,
    source_path_id: Option<&str>,
    time: f64,
) -> Result<PathGeometry, CommandError> {
    let target = model::find_layer(cx.root(), source_layer_id)
        .ok_or_else(|| CommandError::LayerNotFound(source_layer_id.to_owned()))?;
    if target.comp_id != loc.comp_id {
        return Err(invalid("Choose a morph target from the same composition."));
    }
    let (comp, project, layer) = source_scope(cx.root(), &target)?;
    let mut ev =
        Evaluator::new().with_expressions(std::sync::Arc::new(pm_wasm::expr::PmExpressions));
    let mut scope = Scope::new(&mut ev, &comp, &project);
    let d = node::member(Some(layer), "d");
    let paths = node::array(node::member(d, "paths")).unwrap_or_default();
    let mut geometry = PathGeometry::default();
    if paths.is_empty() {
        geometry = scope
            .parametric_path_geometry(layer, time)
            .map_err(|e| invalid(&e.message))?
            .ok_or_else(|| invalid("The target needs an editable shape."))?;
    } else {
        let (_, matrices, _) = scope
            .path_geometry(layer, time)
            .map_err(|e| invalid(&e.message))?;
        for (path, matrix) in paths.iter().zip(matrices) {
            let Some(id) = node::string(node::member(Some(path), "id")).and_then(JsString::as_str)
            else {
                continue;
            };
            if source_path_id.is_some_and(|p| p != id) {
                continue;
            }
            let mut from = scope
                .editable_path(layer, path, time, &format!("g.{id}"))
                .map_err(|e| invalid(&e.message))?;
            let transform = pm_vector::kurbo::Affine::new(matrix);
            for point in from
                .contours
                .iter_mut()
                .flatten()
                .flat_map(|c| c.points.iter_mut().flatten())
            {
                let p = geometry::position(point);
                let after = transform * p;
                let a = transform
                    * (p + Vec2::new(
                        point.in_x.unwrap_or_default(),
                        point.in_y.unwrap_or_default(),
                    ))
                    - after;
                let b = transform
                    * (p + Vec2::new(
                        point.out_x.unwrap_or_default(),
                        point.out_y.unwrap_or_default(),
                    ))
                    - after;
                point.x = Some(after.x);
                point.y = Some(after.y);
                point.in_x = Some(a.x);
                point.in_y = Some(a.y);
                point.out_x = Some(b.x);
                point.out_y = Some(b.y);
            }
            geometry
                .contours
                .get_or_insert_default()
                .extend(from.contours.into_iter().flatten());
        }
    }
    if geometry.contours.is_none() {
        return Err(invalid("Morph target path not found."));
    }
    ensure_ids(&mut geometry, "target");
    geometry.name = node::string(node::member(Some(layer), "name")).cloned();
    Ok(geometry)
}

fn store_outline(
    layer: &mut Value,
    steps: &[Step],
    channel: Value,
    style: &pm_vector::PathValues,
) -> Result<(), CommandError> {
    if matches!(steps.first(), Some(Step::Key(k)) if k == "masks") {
        return Err(invalid("Outline stroke is available for shape paths."));
    }
    let shared_paint = layer.get("d").and_then(|d| d.get("strokePaint")).cloned();
    let path = channels::get_mut(layer, steps).expect("resolved path");
    let mut outlined = path.clone();
    let record = values::obj(&mut outlined);
    let stroke_paint = record.get("strokePaint").cloned().or(shared_paint);
    if let Some(paint) = stroke_paint {
        record.insert("fillPaint", paint);
    } else {
        record.remove("fillPaint");
    }
    let props = object_member(record, "p");
    props.insert("path", channel);
    if let Some(stroke) = props.get("stroke").cloned() {
        props.insert("fill", stroke);
    }
    if let Some(opacity) = props.get("strokeOpacity").cloned() {
        props.insert("fillOpacity", opacity);
    }
    props.insert("fillRule", values::property(values::s("nonzero")));
    props.insert("fillEnabled", values::property(Value::Bool(true)));
    props.insert("strokeWidth", values::property(Value::Number(0.0)));
    if style.fill_enabled {
        object_member(values::obj(path), "p")
            .insert("strokeWidth", values::property(Value::Number(0.0)));
        let record = values::obj(&mut outlined);
        record.insert("id", values::s(&new_id("path")));
        record.insert("name", values::s("Stroke outline"));
        let [owner @ .., Step::Index(index)] = steps else {
            unreachable!("shape path index")
        };
        channels::get_mut(layer, owner)
            .and_then(Value::as_array_mut)
            .expect("paths")
            .insert(index + 1, outlined);
    } else {
        *path = outlined;
    }
    Ok(())
}

fn set_style(
    cx: &mut Cx<'_>,
    loc: &LayerLoc,
    mut layer: Value,
    layer_id: &str,
    path_id: Option<&str>,
    time: f64,
    patch: &VectorStylePatch,
) -> Result<(), CommandError> {
    values::finite(time, "time")?;
    if let Some(width) = patch.stroke_width {
        values::finite(width, "stroke width")?;
        if width < 0.0 {
            return Err(invalid("Stroke width must be nonnegative."));
        }
    }
    let (steps, prefix, path_props) = match path_id {
        Some(path_id) => {
            let (steps, prefix) = locate_path(&layer, path_id)?;
            (steps, prefix, true)
        }
        None => {
            shape_content(&mut layer)?;
            (vec![key("d")], "c".to_owned(), false)
        }
    };
    // Masks use geometry but have no fill or stroke controls.
    if prefix.starts_with("mp.") {
        return Err(invalid("Set fill and stroke on a shape path."));
    }
    let owner = channels::get_mut(&mut layer, &steps).expect("resolved owner");
    let owner = values::obj(owner);
    let mut keyed = Vec::<(String, Value)>::new();
    for (field, encoded) in [
        (
            "strokeStyle",
            patch.stroke_style.as_ref().map(Codec::encode),
        ),
        ("fillPaint", patch.fill_paint.as_ref().map(Codec::encode)),
        (
            "strokePaint",
            patch.stroke_paint.as_ref().map(Codec::encode),
        ),
    ] {
        let Some(encoded) = encoded else { continue };
        let fields = encoded.as_object().expect("style map");
        let record = object_member(owner, field);
        for (k, value) in fields.iter() {
            let name = k.to_string_lossy();
            let current = record.get(&name);
            if current.is_some_and(|p| !track::keys_of(p).is_empty()) && !values::is_property(value)
            {
                keyed.push((format!("{prefix}.{field}.{name}"), value.clone()));
            } else {
                record.insert(k.clone(), value.clone());
            }
        }
    }
    if let Some(rule) = &patch.fill_rule {
        if path_props {
            object_member(owner, "p").insert("fillRule", values::property(rule.encode()));
        } else {
            owner.insert("fillRule", rule.encode());
        }
    }
    if let Some(enabled) = patch.fill_enabled {
        if path_props {
            let props = object_member(owner, "p");
            if props
                .get("fillEnabled")
                .is_some_and(|p| !track::keys_of(p).is_empty())
            {
                keyed.push((format!("{prefix}.fillEnabled"), Value::Bool(enabled)));
            } else {
                props.insert("fillEnabled", values::property(Value::Bool(enabled)));
            }
        } else {
            owner.insert("fillEnabled", Value::Bool(enabled));
        }
    }
    if let Some(width) = patch.stroke_width {
        let (record, field) = if path_props {
            (object_member(owner, "p"), "strokeWidth")
        } else {
            (owner, "stroke")
        };
        if record
            .get(field)
            .is_some_and(|p| !track::keys_of(p).is_empty())
        {
            keyed.push((format!("{prefix}.{field}"), Value::Number(width)));
        } else {
            record.insert(
                field,
                if path_props {
                    values::property(Value::Number(width))
                } else {
                    Value::Number(width)
                },
            );
        }
    }
    cx.put_layer(loc, layer)?;
    for (channel, value) in keyed {
        properties::set_property(cx, &SetProperty::new(layer_id, channel, value, time))?;
    }
    Ok(())
}

fn edit_animators(layer: &mut Value, command: &VectorCommand) -> Result<(), CommandError> {
    let content = shape_content(layer)?;
    if content.get("shapeAnimators").is_none() {
        content.insert("shapeAnimators", Value::Array(Vec::new()));
    }
    let list = content
        .get_mut("shapeAnimators")
        .and_then(Value::as_array_mut)
        .ok_or_else(|| invalid("Shape animators must be an ordered list."))?;
    let find = |list: &[Value], id: &str| {
        list.iter()
            .position(|e| values::text(e, "id") == Some(id))
            .ok_or_else(|| invalid("Shape animator not found."))
    };
    match command {
        VectorCommand::AddAnimator { animator, .. } => {
            let mut animator = animator.clone();
            let id = animator
                .id
                .get_or_insert_with(|| JsString::from(new_id("sa").as_str()));
            if id
                .as_str()
                .is_none_or(|id| id.is_empty() || id.contains('.') || find(list, id).is_ok())
            {
                return Err(invalid("Choose a unique animator ID without a period."));
            }
            let mut item = animator_defaults(
                animator
                    .kind
                    .as_ref()
                    .ok_or_else(|| invalid("Choose a shape animator kind."))?,
            )?;
            for (k, v) in animator
                .encode()
                .as_object()
                .expect("typed animator")
                .iter()
            {
                item.insert(k.clone(), v.clone());
            }
            list.push(Value::Object(item));
        }
        VectorCommand::SetAnimator {
            animator_id, patch, ..
        } => {
            let i = find(list, animator_id)?;
            let item = values::obj(&mut list[i]);
            for (k, v) in patch.encode().as_object().expect("typed animator").iter() {
                if !matches!(k.as_str(), Some("id" | "kind" | "legacyNative")) {
                    item.insert(k.clone(), v.clone());
                }
            }
        }
        VectorCommand::RemoveAnimator { animator_id, .. } => {
            let i = find(list, animator_id)?;
            list.remove(i);
        }
        VectorCommand::ReorderAnimator {
            animator_id, index, ..
        } => {
            let i = find(list, animator_id)?;
            let item = list.remove(i);
            list.insert((*index).min(list.len()), item);
        }
        _ => unreachable!("only animator edits"),
    }
    content.insert("shapeStackEdited", Value::Bool(true));
    Ok(())
}

fn animator_defaults(kind: &ShapeAnimatorKind) -> Result<Map, CommandError> {
    let defaults = match kind {
        ShapeAnimatorKind::Trim => r#"{"start":0,"end":100,"offset":0,"mode":"together"}"#,
        ShapeAnimatorKind::Offset => r#"{"amount":0,"join":"miter","miterLimit":4}"#,
        ShapeAnimatorKind::Wiggle => {
            r#"{"size":10,"detail":6,"speed":2,"correlation":50,"seed":0}"#
        }
        ShapeAnimatorKind::RoundCorners => r#"{"radius":10}"#,
        ShapeAnimatorKind::ZigZag => r#"{"size":10,"ridges":3,"smooth":false}"#,
        ShapeAnimatorKind::PuckerBloat => r#"{"amount":0}"#,
        ShapeAnimatorKind::Twist => r#"{"angle":0,"centerX":0,"centerY":0}"#,
        ShapeAnimatorKind::Repeater => {
            r#"{"copies":3,"x":30,"y":0,"rotation":0,"scale":100,"fadeStart":100,"fadeEnd":100,"delayFrames":0}"#
        }
        ShapeAnimatorKind::Other(_) => return Err(invalid("Unknown shape animator.")),
    };
    let Value::Object(mut result) = pm_model::json::parse(defaults).expect("animator defaults")
    else {
        unreachable!()
    };
    result.insert("enabled", Value::Bool(true));
    Ok(result)
}

fn stagger(
    cx: &mut Cx<'_>,
    loc: &LayerLoc,
    group: &Value,
    group_id: &str,
    frames: i32,
    order: &StaggerOrder,
) -> Result<(), CommandError> {
    if values::text(group, "type") != Some("group") {
        return Err(invalid("Choose a group to stagger its children."));
    }
    let comp = loc.comp_id.as_deref();
    let mut children: Vec<_> = cx
        .layer_stack(comp)
        .into_iter()
        .filter(|layer| values::text(layer, "group") == Some(group_id))
        .filter_map(|layer| values::text(&layer, "id").map(str::to_owned))
        .collect();
    match order {
        StaggerOrder::Layer => {}
        StaggerOrder::FromCenter => {
            let center = children.len().saturating_sub(1);
            let mut indexed: Vec<_> = children.into_iter().enumerate().collect();
            indexed.sort_by_key(|(i, _)| (i * 2).abs_diff(center));
            children = indexed.into_iter().map(|(_, id)| id).collect();
        }
        StaggerOrder::Random { seed } => {
            let mut state = *seed;
            for i in (1..children.len()).rev() {
                state = state.wrapping_add(0x9e3779b97f4a7c15);
                let mut n = state;
                n = (n ^ (n >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
                n = (n ^ (n >> 27)).wrapping_mul(0x94d049bb133111eb);
                let j = ((n ^ (n >> 31)) % (i + 1) as u64) as usize;
                children.swap(i, j);
            }
        }
    }
    let fps = cx.fps(comp);
    for (i, child) in children.iter().enumerate() {
        let seconds = f64::from(frames) * i as f64 / fps;
        if seconds == 0.0 {
            continue;
        }
        let (loc, mut layer) = cx.layer_mut_checked(child)?;
        shift_keys(&mut layer, seconds);
        cx.put_layer(&loc, layer)?;
    }
    Ok(())
}

fn shift_keys(value: &mut Value, seconds: f64) {
    match value {
        Value::Object(fields) => {
            if let Some(keys) = fields.get_mut("kf").and_then(Value::as_array_mut) {
                for key in keys {
                    if let Some(t) = key.as_object_mut().and_then(|k| k.get_mut("t"))
                        && let Value::Number(t) = t
                    {
                        *t += seconds;
                    }
                }
            }
            for (key, value) in fields.iter_mut() {
                if key.as_str() != Some("kf") {
                    shift_keys(value, seconds);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                shift_keys(item, seconds);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DocumentStore, Origin};

    fn store(layers: &str) -> DocumentStore {
        let project = pm_model::json::parse(&format!(r#"{{"id":"project","name":"Test","compId":"comp","fps":30,"w":200,"h":100,"dur":3,"layers":{layers}}}"#)).unwrap();
        DocumentStore::new_untitled(project)
    }

    fn path_store() -> DocumentStore {
        store(
            r#"[{"id":"l","type":"shape","from":0,"dur":3,"d":{"paths":[{"id":"p","p":{
            "strokeWidth":{"v":4,"kf":[]},"fillEnabled":{"v":false,"kf":[]},"stroke":{"v":"blue","kf":[]},
            "path":{"v":{"contours":[{"closed":false,"points":[{"id":"a","x":0,"y":0},{"id":"b","x":60,"y":0}]}]},"kf":[
                {"i":"k1","t":0,"v":{"contours":[{"closed":false,"points":[{"id":"a","x":0,"y":0},{"id":"b","x":60,"y":0}]}]}},
                {"i":"k2","t":1,"v":{"contours":[{"closed":false,"points":[{"id":"a","x":0,"y":30},{"id":"b","x":60,"y":30}]}]}}
            ]}
        }}]}}]"#,
        )
    }

    fn data(store: &DocumentStore, layer: &str) -> Value {
        let snapshot = store.snapshot();
        let root = snapshot.document.root().unwrap();
        let loc = model::find_layer(root, layer).unwrap();
        model::layer_at(root, &loc).unwrap().to_value()
    }

    fn path_properties(layer: &Value) -> &Value {
        layer
            .get("d")
            .unwrap()
            .get("paths")
            .unwrap()
            .as_array()
            .unwrap()[0]
            .get("p")
            .unwrap()
    }

    fn path_channel(layer: &Value) -> &Value {
        path_properties(layer).get("path").unwrap()
    }

    fn run(store: &mut DocumentStore, edit: PathEdit, time: f64) {
        store
            .execute(
                VectorCommand::EditPath {
                    layer_id: "l".into(),
                    path_id: "p".into(),
                    time,
                    edit,
                }
                .into(),
                Origin::Interface,
            )
            .unwrap();
    }

    #[test]
    fn converting_a_preset_and_adding_a_path_preserves_size_and_radius_animation() {
        let mut store = store(
            r#"[{"id":"l","type":"shape","from":0,"dur":3,"d":{
            "shape":"rect","h":80,
            "color":{"v":"blue","kf":[{"i":"color-start","t":0,"v":"blue"},{"i":"color-end","t":1,"v":"red"}]},
            "w":{"v":60,"kf":[{"t":0,"v":60,"hold":true},{"t":1,"v":140}]},
            "radius":{"v":0,"kf":[{"t":0.25,"v":0},{"t":1.25,"v":16}]}
        }}]"#,
        );
        let evaluate = |store: &DocumentStore, converted: bool, t| {
            let root = store.root().unwrap();
            let loc = model::find_layer(root, "l").unwrap();
            let (comp, project, layer) = source_scope(root, &loc).unwrap();
            let mut ev = Evaluator::new();
            let mut scope = Scope::new(&mut ev, &comp, &project);
            if converted {
                let path = pm_eval::node::member(pm_eval::node::member(Some(layer), "d"), "paths")
                    .unwrap();
                let path = &pm_eval::node::array(Some(path)).unwrap()[0];
                scope.editable_path(layer, path, t, "g.p").unwrap()
            } else {
                scope.parametric_path_geometry(layer, t).unwrap().unwrap()
            }
        };
        let original = data(&store, "l");
        let between = evaluate(&store, false, 0.5);
        store
            .transact(
                "Draw on shape",
                Origin::Interface,
                &[
                    VectorCommand::ConvertShape {
                        layer_id: "l".into(),
                        path_id: "p".into(),
                        time: 0.5,
                    }
                    .into(),
                    super::super::MaskCommand::AddPath {
                        layer_id: "l".into(),
                        path_id: "new".into(),
                        mask_id: None,
                    }
                    .into(),
                ],
            )
            .unwrap();
        let converted = data(&store, "l");
        let channel = path_channel(&converted);
        assert_eq!(
            track::keys_of(channel)
                .iter()
                .map(|k| k.get("t").unwrap().as_f64().unwrap())
                .collect::<Vec<_>>(),
            [0.0, 0.25, 1.0, 1.25]
        );
        assert_eq!(
            channel.get("legacyShape").and_then(Value::as_bool),
            Some(true)
        );
        assert_eq!(evaluate(&store, true, 0.5), between);
        let fill_keys = track::keys_of(path_properties(&converted).get("fill").unwrap());
        let source_keys = track::keys_of(original.get("d").unwrap().get("color").unwrap());
        assert_eq!(fill_keys.len(), 2);
        for (copy, source) in fill_keys.iter().zip(source_keys) {
            assert_ne!(copy.get("i"), source.get("i"));
            assert_eq!(copy.get("t"), source.get("t"));
            assert_eq!(copy.get("v"), source.get("v"));
        }
        store.undo().unwrap();
        assert_eq!(data(&store, "l"), original);
        store.redo().unwrap();
        run(
            &mut store,
            PathEdit::EditPoints(vec![PointEdit {
                contour: 0,
                point_id: "preset-0-0".into(),
                patch: PathPoint {
                    x: Some(13.0),
                    ..PathPoint::default()
                },
            }]),
            0.5,
        );
        let authored = data(&store, "l");
        assert!(path_channel(&authored).get("legacyShape").is_none());
        assert_eq!(track::keys_of(path_channel(&authored)).len(), 5);
    }

    #[test]
    fn insert_updates_every_key_and_round_trips_in_one_undo() {
        let mut store = path_store();
        let before = data(&store, "l");
        run(
            &mut store,
            PathEdit::Insert {
                contour: 0,
                segment: 0,
                t: 0.5,
                point_id: "new".into(),
            },
            0.5,
        );
        let after = data(&store, "l");
        let channel = path_channel(&after);
        let keys = channel.get("kf").unwrap().as_array().unwrap();
        assert_eq!(keys.len(), 2);
        for (i, key) in keys.iter().enumerate() {
            let geometry = PathGeometry::decode(key.get("v").unwrap().clone()).unwrap();
            let contours = geometry.contours.unwrap();
            let points = contours[0].points.as_ref().unwrap();
            assert_eq!(points.len(), 3);
            assert_eq!(points[1].id.as_ref().unwrap().as_str(), Some("new"));
            assert_eq!(points[1].x, Some(30.0));
            assert_eq!(points[1].y, Some(i as f64 * 30.0));
        }
        store.undo().unwrap();
        assert_eq!(data(&store, "l"), before);
        store.redo().unwrap();
        assert_eq!(data(&store, "l"), after);
    }

    #[test]
    fn point_position_diamond_keys_the_evaluated_path_once() {
        let mut store = path_store();
        let before = data(&store, "l");
        run(&mut store, PathEdit::Key, 0.5);
        let after = data(&store, "l");
        let channel = path_channel(&after);
        let keys = track::keys_of(channel);
        assert_eq!(keys.len(), 3);
        assert_eq!(keys[1].get("t").and_then(Value::as_f64), Some(0.5));
        let geometry = PathGeometry::decode(keys[1].get("v").unwrap().clone()).unwrap();
        let contours = geometry.contours.unwrap();
        let points = contours[0].points.as_ref().unwrap();
        assert_eq!((points[0].x, points[0].y), (Some(0.0), Some(15.0)));
        assert_eq!((points[1].x, points[1].y), (Some(60.0), Some(15.0)));
        let channels = channels::keyed(&after);
        assert!(channels.iter().any(|(name, _)| name == "g.p.path"));
        assert!(channels.iter().all(|(name, _)| !name.starts_with("g.p.v.")));
        run(&mut store, PathEdit::Key, 0.5);
        assert_eq!(after, data(&store, "l"));
        store.undo().unwrap();
        assert_eq!(before, data(&store, "l"));
    }

    #[test]
    fn moving_a_point_between_keys_creates_one_path_key() {
        let mut store = path_store();
        run(
            &mut store,
            PathEdit::EditPoints(vec![PointEdit {
                contour: 0,
                point_id: "a".into(),
                patch: PathPoint {
                    x: Some(7.0),
                    out_x: Some(5.0),
                    out_y: Some(6.0),
                    mirroring: Some(PointMirroring::AngleAndLength),
                    ..PathPoint::default()
                },
            }]),
            0.5,
        );
        let layer = data(&store, "l");
        let keys = path_channel(&layer).get("kf").unwrap().as_array().unwrap();
        assert_eq!(keys.len(), 3);
        let geometry = PathGeometry::decode(keys[1].get("v").unwrap().clone()).unwrap();
        let contours = geometry.contours.unwrap();
        let p = &contours[0].points.as_ref().unwrap()[0];
        assert_eq!((p.x, p.y), (Some(7.0), Some(15.0)));
        assert_eq!((p.in_x, p.in_y), (Some(-5.0), Some(-6.0)));
    }

    #[test]
    fn outline_inherits_the_stroke_color_and_is_undoable() {
        let mut store = path_store();
        let before = data(&store, "l");
        run(&mut store, PathEdit::OutlineStroke, 0.0);
        let after = data(&store, "l");
        let p = after
            .get("d")
            .unwrap()
            .get("paths")
            .unwrap()
            .as_array()
            .unwrap()[0]
            .get("p")
            .unwrap();
        assert_eq!(
            p.get("strokeWidth").unwrap().get("v").unwrap().as_f64(),
            Some(0.0)
        );
        assert_eq!(
            p.get("fill").unwrap().get("v").unwrap().as_str(),
            Some("blue")
        );
        store.undo().unwrap();
        assert_eq!(data(&store, "l"), before);
    }

    #[test]
    fn animator_defaults_and_property_keys_are_addressable() {
        let mut store = path_store();
        store
            .execute(
                VectorCommand::AddAnimator {
                    layer_id: "l".into(),
                    animator: ShapeAnimator {
                        id: Some(JsString::from("wiggle")),
                        kind: Some(ShapeAnimatorKind::Wiggle),
                        ..ShapeAnimator::default()
                    },
                }
                .into(),
                Origin::Interface,
            )
            .unwrap();
        let before = data(&store, "l");
        let mut command = SetProperty::new("l", "sa.wiggle.size", 20.0, 0.5);
        command.mode = properties::KeyMode::Keyframe;
        store
            .execute(
                super::super::PropertyCommand::Set(command).into(),
                Origin::Interface,
            )
            .unwrap();
        let after = data(&store, "l");
        let steps = channels::find(&after, "sa.wiggle.size").unwrap();
        let size = channels::get(&after, &steps).unwrap();
        assert_eq!(size.get("v").unwrap().as_f64(), Some(10.0));
        assert_eq!(
            track::keys_of(size)[0].get("v").unwrap().as_f64(),
            Some(20.0)
        );
        store.undo().unwrap();
        assert_eq!(data(&store, "l"), before);
    }

    #[test]
    fn stagger_offsets_child_key_times_in_one_undo() {
        let mut store = store(
            r#"[{"id":"g","type":"group","name":"Group","from":0,"dur":3},
            {"id":"first","type":"solid","group":"g","p":{"opacity":{"v":100,"kf":[{"t":0.5,"v":100}]}}},
            {"id":"second","type":"solid","group":"g","p":{"opacity":{"v":100,"kf":[{"t":0.5,"v":100}]}}},
            {"id":"third","type":"solid","group":"g","p":{"opacity":{"v":100,"kf":[{"t":0.5,"v":100}]}}}]"#,
        );
        let sample = |store: &DocumentStore, layer| {
            data(store, layer)
                .get("p")
                .unwrap()
                .get("opacity")
                .unwrap()
                .get("kf")
                .unwrap()
                .as_array()
                .unwrap()[0]
                .get("t")
                .unwrap()
                .as_f64()
                .unwrap()
        };
        store
            .execute(
                VectorCommand::StaggerChildren {
                    layer_id: "g".into(),
                    frames: 15,
                    order: StaggerOrder::FromCenter,
                }
                .into(),
                Origin::Interface,
            )
            .unwrap();
        assert_eq!(sample(&store, "second"), 0.5);
        assert_eq!(sample(&store, "first"), 1.0);
        assert_eq!(sample(&store, "third"), 1.5);
        store.undo().unwrap();
        for child in ["first", "second", "third"] {
            assert_eq!(sample(&store, child), 0.5);
        }
    }
}
