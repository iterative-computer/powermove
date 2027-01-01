//! Finding a property channel on a layer: `property(layer, path)` of
//! `legacy/core/editing.ts` over `PM.findProp` and `PM.allProps` of
//! `legacy/core/anim.ts`.
//!
//! A channel is addressed by the old key (`opacity`, `c.size`,
//! `<fxId>.<param>`, …). [`materialize`] first turns a plain value into a
//! channel where the old code did (`c.<key>` for animatable content,
//! `l.blend`/`l.mblur`/`l.matteMode`, `<fxId>.$enabled`, a mask's `shape`,
//! `mode` and `on`), then returns the path of the channel object inside the
//! layer.

use pm_model::Value;

use super::values::{is_property, property};

/// One step into a layer value.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Step {
    Key(String),
    Index(usize),
}

pub(crate) fn key(k: &str) -> Step {
    Step::Key(k.to_owned())
}

/// `contentFields[layer.type]` (`content-properties.ts`).
pub(crate) fn content_fields(layer_type: &str) -> &'static [&'static str] {
    match layer_type {
        "text" => &[
            "text",
            "font",
            "weight",
            "size",
            "tracking",
            "leading",
            "align",
            "color",
            "italic",
            "boxWidth",
            "boxHeight",
            "stroke",
            "strokeColor",
        ],
        "solid" => &["color", "w", "h", "radius"],
        "shape" => &[
            "color",
            "shape",
            "w",
            "h",
            "radius",
            "radiusTL",
            "radiusTR",
            "radiusBR",
            "radiusBL",
            "smoothing",
            "stroke",
            "strokeColor",
            "fillEnabled",
            "points",
        ],
        "image" => &["fit", "w", "h"],
        "video" => &[
            "fit",
            "w",
            "h",
            "trim",
            "speed",
            "timeRemap",
            "sourceTime",
            "audioGain",
        ],
        "audio" => &["trim", "gain", "fadeIn", "fadeOut"],
        "shader" | "extension" => &["w", "h"],
        "precomp" => &["w", "h", "trim", "sourceTime", "timeRemap", "audioGain"],
        _ => &[],
    }
}

/// `canAnimateContent(layer, key)`.
pub(crate) fn can_animate_content(layer: &Value, key: &str) -> bool {
    let t = layer
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default();
    content_fields(t).contains(&key)
        || (t == "text"
            && key.strip_prefix("fontAxis.").is_some_and(|tag| {
                tag.len() == 4 && tag.bytes().all(|b| (0x20..=0x7e).contains(&b))
            }))
}

pub(crate) fn get<'v>(layer: &'v Value, path: &[Step]) -> Option<&'v Value> {
    let mut at = layer;
    for step in path {
        at = match step {
            Step::Key(k) => at.get(k)?,
            Step::Index(i) => at.as_array()?.get(*i)?,
        };
    }
    Some(at)
}

pub(crate) fn get_mut<'v>(layer: &'v mut Value, path: &[Step]) -> Option<&'v mut Value> {
    let mut at = layer;
    for step in path {
        at = match step {
            Step::Key(k) => at.as_object_mut()?.get_mut(k)?,
            Step::Index(i) => at.as_array_mut()?.get_mut(*i)?,
        };
    }
    Some(at)
}

fn index_by_id(list: Option<&Value>, id: &str) -> Option<usize> {
    list?
        .as_array()?
        .iter()
        .position(|item| item.get("id").and_then(Value::as_str) == Some(id))
}

/// Wraps `layer[path]` into `PM.P(value)` unless it already is a channel.
fn wrap(layer: &mut Value, path: &[Step]) {
    if let Some(slot) = get_mut(layer, path)
        && !is_property(slot)
    {
        let v = std::mem::take(slot);
        *slot = property(v);
    }
}

/// `property(layer, path)`: makes the channel exist where the old code did
/// and returns its path, or `None` (`Property “x” was not found`).
pub(crate) fn materialize(layer: &mut Value, channel: &str) -> Option<Vec<Step>> {
    if let Some(path) = vector_nested(layer, channel)
        && get(layer, &path).is_some()
    {
        wrap(layer, &path);
        if channel.starts_with("sa.")
            && let Some(d) = layer
                .as_object_mut()
                .and_then(|l| l.get_mut("d"))
                .and_then(Value::as_object_mut)
        {
            d.insert("shapeStackEdited", Value::Bool(true));
        }
    }
    if channel.ends_with(".path")
        && let Some(path) = structured(layer, channel)
        && let Some(prop) = get_mut(layer, &path).and_then(Value::as_object_mut)
    {
        prop.remove("legacyVertices");
        prop.remove("legacyShape");
    }
    if let Some(k) = channel.strip_prefix("c.")
        && can_animate_content(layer, k)
    {
        let d = layer.get("d");
        let present = d.and_then(|d| d.get(k)).is_some_and(|v| !v.is_null());
        if !present
            && let Some(default) = super::layers::content_default(k)
            && let Some(m) = layer
                .as_object_mut()
                .and_then(|l| l.get_mut("d"))
                .and_then(Value::as_object_mut)
        {
            m.insert(k, default);
        }
        let present = layer
            .get("d")
            .and_then(|d| d.get(k))
            .is_some_and(|v| !v.is_null());
        if present {
            wrap(layer, &[key("d"), key(k)]);
        }
    }
    if let Some(k @ ("blend" | "mblur" | "matteMode")) = channel.strip_prefix("l.") {
        if layer.get(k).is_none() {
            super::values::obj(layer).insert(k, Value::Null);
        }
        wrap(layer, &[key(k)]);
    }
    if let Some(fx_id) = channel.strip_suffix(".$enabled") {
        for chain in ["fx", "audioFx"] {
            if let Some(i) = index_by_id(layer.get(chain), fx_id) {
                wrap(layer, &[key(chain), Step::Index(i), key("on")]);
                break;
            }
        }
    }
    if let Some(rest) = channel.strip_prefix("m.")
        && let Some((mask_id, field @ ("shape" | "mode" | "on"))) = rest.split_once('.')
        && let Some(i) = index_by_id(layer.get("masks"), mask_id)
    {
        let path = [key("masks"), Step::Index(i), key(field)];
        if get(layer, &path).is_some() {
            wrap(layer, &path);
        }
    }
    // Older stagger animators can omit zero-valued timing controls.
    // Create those channels only when the timing strip first edits them.
    if let Some((id, field @ ("delay" | "stagger"))) =
        channel.strip_prefix("ta.").and_then(|s| s.split_once('.'))
        && let Some(i) = index_by_id(layer.get("d").and_then(|d| d.get("animators")), id)
        && let Some(animator) = get_mut(layer, &[key("d"), key("animators"), Step::Index(i)])
        && super::values::text(animator, "mode") == Some("stagger")
        && let Some(p) = animator.as_object_mut().and_then(|a| a.get_mut("p")).and_then(Value::as_object_mut)
        && p.get(field).is_none()
    {
        p.insert(field, property(Value::Number(0.)));
    }
    if matches!(channel, "dofBlur" | "dofFocus")
        && super::values::flag(layer, "threeD")
        && let Some(p) = layer
            .as_object_mut()
            .and_then(|l| l.get_mut("p"))
            .and_then(Value::as_object_mut)
        && p.get(channel).is_none()
    {
        let mut prop = pm_model::Map::new();
        prop.insert("v", Value::Number(0.0));
        prop.insert("kf", Value::Array(Vec::new()));
        p.insert(channel, Value::Object(prop));
    }
    if channel == "camera.blur"
        && let Some(p) = layer
            .as_object_mut()
            .and_then(|l| l.get_mut("d"))
            .and_then(Value::as_object_mut)
            .and_then(|d| d.get_mut("data"))
            .and_then(Value::as_object_mut)
            .and_then(|data| data.get_mut("camera"))
            .and_then(Value::as_object_mut)
            .and_then(|cam| cam.get_mut("p"))
            .and_then(Value::as_object_mut)
        && p.get("blur").is_none()
    {
        let mut prop = pm_model::Map::new();
        prop.insert("v", Value::Number(0.0));
        prop.insert("kf", Value::Array(Vec::new()));
        prop.insert("expr", Value::Null);
        p.insert("blur", Value::Object(prop));
    }
    find(layer, channel)
}

const PAINT_RECORDS: [&str; 3] = ["strokeStyle", "fillPaint", "strokePaint"];

fn vector_nested(layer: &Value, channel: &str) -> Option<Vec<Step>> {
    if let Some(field @ ("progress" | "orient")) = channel.strip_prefix("followPath.") {
        return Some(vec![key("followPath"), key(field)]);
    }
    if let Some(rest) = channel.strip_prefix("sa.") {
        let (id, field) = rest.split_once('.')?;
        if matches!(field, "kind" | "id" | "pathId" | "legacyNative") {
            return None;
        }
        let i = index_by_id(layer.get("d")?.get("shapeAnimators"), id)?;
        return Some(vec![
            key("d"),
            key("shapeAnimators"),
            Step::Index(i),
            key(field),
        ]);
    }
    let (mut base, rest) = if let Some(rest) = channel.strip_prefix("g.") {
        let (id, rest) = rest.split_once('.')?;
        let i = index_by_id(layer.get("d")?.get("paths"), id)?;
        (vec![key("d"), key("paths"), Step::Index(i)], rest)
    } else {
        (vec![key("d")], channel.strip_prefix("c.")?)
    };
    let (record, field) = rest.split_once('.')?;
    if !PAINT_RECORDS.contains(&record)
        || matches!(field, "kind" | "stops" | "transform" | "dashArray")
    {
        return None;
    }
    base.extend([key(record), key(field)]);
    Some(base)
}

/// Vector path channels (`structuredProperties`): `g.<pathId>.<key>` and
/// `g.<pathId>.v.<vertexId>.<key>` on a shape layer's `d.paths`,
/// `mp.<maskId>…` on a mask's `path`.
fn structured(layer: &Value, channel: &str) -> Option<Vec<Step>> {
    let (base, rest) = if let Some(rest) = channel.strip_prefix("g.") {
        let (path_id, rest) = rest.split_once('.')?;
        let i = index_by_id(layer.get("d").and_then(|d| d.get("paths")), path_id)?;
        (vec![key("d"), key("paths"), Step::Index(i)], rest)
    } else if let Some(rest) = channel.strip_prefix("mp.") {
        let (mask_id, rest) = rest.split_once('.')?;
        let i = index_by_id(layer.get("masks"), mask_id)?;
        (vec![key("masks"), Step::Index(i), key("path")], rest)
    } else if let Some((prefix, field)) = [("ta.", "animators"), ("ts.", "styles")]
        .into_iter()
        .find(|(prefix, _)| channel.starts_with(prefix))
    {
        let (id, rest) = channel.strip_prefix(prefix)?.split_once('.')?;
        let i = index_by_id(layer.get("d").and_then(|d| d.get(field)), id)?;
        (vec![key("d"), key(field), Step::Index(i)], rest)
    } else {
        return None;
    };
    let path_node = get(layer, &base)?;
    let mut out = base.clone();
    if let Some(vrest) = rest.strip_prefix("v.") {
        let (vertex_id, k) = vrest.split_once('.')?;
        let j = index_by_id(path_node.get("vertices"), vertex_id)?;
        out.extend([key("vertices"), Step::Index(j), key("p"), key(k)]);
    } else {
        out.extend([key("p"), key(rest)]);
    }
    get(layer, &out).filter(|v| is_property(v)).map(|_| out)
}

/// `PM.findProp(layer, key) || layer.p[key]`, read only.
pub(crate) fn find(layer: &Value, channel: &str) -> Option<Vec<Step>> {
    let found = |path: Vec<Step>| get(layer, &path).filter(|v| is_property(v)).map(|_| path);
    if let Some(path) = vector_nested(layer, channel) {
        return found(path);
    }
    if ["g.", "mp.", "ta.", "ts."]
        .iter()
        .any(|prefix| channel.starts_with(prefix))
    {
        return structured(layer, channel);
    }
    for edge in ["transitionIn", "transitionOut"] {
        if let Some(param) = channel
            .strip_prefix(edge)
            .and_then(|r| r.strip_prefix(".p."))
        {
            let ok = param
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic())
                && param.chars().all(|c| c.is_ascii_alphanumeric());
            return ok
                .then(|| vec![key(edge), key("p"), key(param)])
                .and_then(|p| {
                    get(layer, &p)
                        .filter(|v| v.as_object().is_some())
                        .map(|_| p)
                });
        }
    }
    if layer
        .get("p")
        .and_then(|p| p.get(channel))
        .is_some_and(Value::is_truthy)
    {
        return found(vec![key("p"), key(channel)]);
    }
    if let Some(k @ ("blend" | "mblur" | "matteMode")) = channel.strip_prefix("l.") {
        return found(vec![key(k)]);
    }
    if let Some(k) = channel.strip_prefix("c.") {
        return found(vec![key("d"), key(k)]);
    }
    if let Some(k) = channel.strip_prefix("u.") {
        return found(vec![key("d"), key("uniforms"), key(k)]);
    }
    if let Some(k) = channel.strip_prefix("x.") {
        return found(vec![key("d"), key("params"), key(k)]);
    }
    if let Some(p) = super::scene3d::path(layer, channel) {
        return Some(p);
    }
    if let Some(rest) = channel.strip_prefix("m.") {
        let mut parts = rest.split('.');
        let (Some(mask_id), Some(field)) = (parts.next(), parts.next()) else {
            return None;
        };
        let i = index_by_id(layer.get("masks"), mask_id)?;
        return found(vec![key("masks"), Step::Index(i), key("p"), key(field)])
            .or_else(|| found(vec![key("masks"), Step::Index(i), key(field)]));
    }
    let mut parts = channel.split('.');
    let (fx_id, param) = (parts.next()?, parts.next()?);
    // A picture effect, else an audio effect (ids are unique across both).
    let (chain, i) = ["fx", "audioFx"]
        .into_iter()
        .find_map(|chain| index_by_id(layer.get(chain), fx_id).map(|i| (chain, i)))?;
    if param == "$enabled" {
        found(vec![key(chain), Step::Index(i), key("on")])
    } else {
        found(vec![key(chain), Step::Index(i), key("p"), key(param)])
    }
}

/// Every channel of a layer that can hold keys: [`all`] and the vector path
/// channels (`g.<path>…` on a shape layer's `d.paths`, `mp.<mask>…` on a
/// mask's `path`), named as the timeline names them. v1's `PM.allProps`
/// with its `structuredProperties`.
pub(crate) fn keyed(layer: &Value) -> Vec<(String, Vec<Step>)> {
    let mut out = all(layer);
    let paths = layer
        .get("d")
        .and_then(|d| d.get("paths"))
        .and_then(Value::as_array);
    for (i, item) in paths.into_iter().flatten().enumerate() {
        if let Some(id) = item.get("id").and_then(Value::as_str) {
            path_channels(
                item,
                vec![key("d"), key("paths"), Step::Index(i)],
                &format!("g.{id}"),
                &mut out,
            );
        }
    }
    let masks = layer.get("masks").and_then(Value::as_array);
    for (i, mask) in masks.into_iter().flatten().enumerate() {
        if let (Some(id), Some(path)) = (mask.get("id").and_then(Value::as_str), mask.get("path")) {
            path_channels(
                path,
                vec![key("masks"), Step::Index(i), key("path")],
                &format!("mp.{id}"),
                &mut out,
            );
        }
    }
    out
}

/// A vector path's own channels (`<prefix>.<key>`) and its vertices'
/// (`<prefix>.v.<vertex>.<key>`).
fn path_channels(path: &Value, at: Vec<Step>, prefix: &str, out: &mut Vec<(String, Vec<Step>)>) {
    direct_channels(
        path.get("p"),
        [at.clone(), vec![key("p")]].concat(),
        prefix,
        out,
    );
    for record in PAINT_RECORDS {
        direct_channels(
            path.get(record),
            [at.clone(), vec![key(record)]].concat(),
            &format!("{prefix}.{record}"),
            out,
        );
    }
    let vertices = path.get("vertices").and_then(Value::as_array);
    for (j, vertex) in vertices.into_iter().flatten().enumerate() {
        if let Some(id) = vertex.get("id").and_then(Value::as_str) {
            let steps = [at.clone(), vec![key("vertices"), Step::Index(j), key("p")]].concat();
            direct_channels(vertex.get("p"), steps, &format!("{prefix}.v.{id}"), out);
        }
    }
}

fn direct_channels(
    node: Option<&Value>,
    at: Vec<Step>,
    prefix: &str,
    out: &mut Vec<(String, Vec<Step>)>,
) {
    for (k, v) in node
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(|m| m.iter())
    {
        if is_property(v) {
            let k = k.to_string_lossy();
            out.push((
                format!("{prefix}.{k}"),
                [at.clone(), vec![Step::Key(k)]].concat(),
            ));
        }
    }
}

/// Every channel of a layer with its key (`PM.allProps`, without the
/// structured and 3D scene channels).
pub(crate) fn all(layer: &Value) -> Vec<(String, Vec<Step>)> {
    let mut out = super::scene3d::all(layer);
    if let Some(p) = layer.get("p").and_then(Value::as_object) {
        for (k, v) in p.iter() {
            if is_property(v) {
                let k = k.to_string_lossy();
                out.push((k.clone(), vec![key("p"), Step::Key(k)]));
            }
        }
    }
    if let Some(d) = layer.get("d").and_then(Value::as_object) {
        for (k, v) in d.iter() {
            let k = k.to_string_lossy();
            if can_animate_content(layer, &k) && is_property(v) {
                out.push((format!("c.{k}"), vec![key("d"), Step::Key(k)]));
            }
        }
        // Text animator/style channels keep their authored ids and key data.
        for (field, prefix) in [("animators", "ta"), ("styles", "ts")] {
            for (i, item) in d
                .get(field)
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .enumerate()
            {
                let Some(id) = item.get("id").and_then(Value::as_str) else {
                    continue;
                };
                if let Some(p) = item.get("p").and_then(Value::as_object) {
                    for (name, value) in p.iter() {
                        if is_property(value) {
                            let name = name.to_string_lossy();
                            out.push((
                                format!("{prefix}.{id}.{name}"),
                                vec![key("d"), key(field), Step::Index(i), key("p"), key(&name)],
                            ));
                        }
                    }
                }
            }
        }
        for (group, prefix) in [("uniforms", "u."), ("params", "x.")] {
            if let Some(m) = d.get(group).and_then(Value::as_object) {
                for (k, v) in m.iter() {
                    if is_property(v) {
                        let k = k.to_string_lossy();
                        out.push((
                            format!("{prefix}{k}"),
                            vec![key("d"), key(group), Step::Key(k)],
                        ));
                    }
                }
            }
        }
    }
    let d = layer.get("d");
    for record in PAINT_RECORDS {
        direct_channels(
            d.and_then(|d| d.get(record)),
            vec![key("d"), key(record)],
            &format!("c.{record}"),
            &mut out,
        );
    }
    for (i, animator) in d
        .and_then(|d| d.get("shapeAnimators"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .enumerate()
    {
        if let Some(id) = animator.get("id").and_then(Value::as_str) {
            direct_channels(
                Some(animator),
                vec![key("d"), key("shapeAnimators"), Step::Index(i)],
                &format!("sa.{id}"),
                &mut out,
            );
        }
    }
    direct_channels(
        layer.get("followPath"),
        vec![key("followPath")],
        "followPath",
        &mut out,
    );
    for k in ["blend", "mblur", "matteMode", "on"] {
        if layer.get(k).is_some_and(is_property) {
            out.push((format!("l.{k}"), vec![key(k)]));
        }
    }
    for chain in ["fx", "audioFx"] {
        let Some(fx) = layer.get(chain).and_then(Value::as_array) else {
            continue;
        };
        for (i, e) in fx.iter().enumerate() {
            let id = e.get("id").and_then(Value::as_str).unwrap_or_default();
            if e.get("on").is_some_and(is_property) {
                out.push((
                    format!("{id}.$enabled"),
                    vec![key(chain), Step::Index(i), key("on")],
                ));
            }
            if let Some(p) = e.get("p").and_then(Value::as_object) {
                for (k, v) in p.iter() {
                    if is_property(v) {
                        let k = k.to_string_lossy();
                        out.push((
                            format!("{id}.{k}"),
                            vec![key(chain), Step::Index(i), key("p"), Step::Key(k)],
                        ));
                    }
                }
            }
        }
    }
    if let Some(masks) = layer.get("masks").and_then(Value::as_array) {
        for (i, m) in masks.iter().enumerate() {
            let id = m.get("id").and_then(Value::as_str).unwrap_or_default();
            for f in ["shape", "mode", "on"] {
                if m.get(f).is_some_and(is_property) {
                    out.push((
                        format!("m.{id}.{f}"),
                        vec![key("masks"), Step::Index(i), key(f)],
                    ));
                }
            }
            if let Some(p) = m.get("p").and_then(Value::as_object) {
                for (k, v) in p.iter() {
                    if is_property(v) {
                        let k = k.to_string_lossy();
                        out.push((
                            format!("m.{id}.{k}"),
                            vec![key("masks"), Step::Index(i), key("p"), Step::Key(k)],
                        ));
                    }
                }
            }
        }
    }
    for edge in ["transitionIn", "transitionOut"] {
        if let Some(p) = layer
            .get(edge)
            .and_then(|t| t.get("p"))
            .and_then(Value::as_object)
        {
            for (k, v) in p.iter() {
                if is_property(v) {
                    let k = k.to_string_lossy();
                    out.push((
                        format!("{edge}.p.{k}"),
                        vec![key(edge), key("p"), Step::Key(k)],
                    ));
                }
            }
        }
    }
    out
}
