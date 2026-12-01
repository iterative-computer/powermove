//! Source-aware v1.2.0 clip gestures, planned before the single kernel write.
use crate::{Error, Result, commands, json_value, media, model};
use pm_kernel::{
    CompCommand, DocumentStore, LayerCommand, Origin, TimingCommand, WriteBody,
    commands::comps::CompPatch,
};
use serde_json::{Value, json};
use std::collections::HashSet;

pub struct Plan {
    pub body: WriteBody,
    pub clip: Value,
}
/// One line for the reply's `applied` list, as `apply_commands` describes a
/// command (`Edit audio · clip · gain, fadeIn`). v1 listed the call's
/// `commands`, which `edit_video` has none of, so it always replied `[]`.
pub fn describe(a: &Value) -> String {
    let op = a["operation"].as_str().unwrap_or("");
    let action = match op {
        "insert" => "Insert clip",
        "move" => "Move clip",
        "trim" => "Trim clip",
        "slip" => "Slip clip",
        "split" => "Split clip",
        "speed" => "Change speed",
        "separate_audio" => "Separate audio",
        "audio" => "Edit audio",
        "remove" => "Remove clip",
        "cut" => "Cut ranges",
        other => other,
    };
    let target = a["layerId"]
        .as_str()
        .or(a["assetId"].as_str())
        .unwrap_or("");
    let detail = match op {
        "audio" => ["gain", "fadeIn", "fadeOut"]
            .into_iter()
            .filter(|k| a.get(*k).is_some())
            .collect::<Vec<_>>()
            .join(", "),
        _ => String::new(),
    };
    [action, target, &detail]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}
fn n(v: &Value, key: &str, min: f64) -> Result<f64> {
    v[key]
        .as_f64()
        .filter(|v| *v >= min)
        .ok_or_else(|| Error::invalid(format!("{key} must be a finite number >= {min}.")))
}
fn value(v: &Value) -> &Value {
    if v.get("kf").is_some() { &v["v"] } else { v }
}
fn scalar(v: &Value, fallback: f64) -> f64 {
    value(v).as_f64().unwrap_or(fallback)
}
fn animated(v: &Value) -> bool {
    v["kf"].as_array().is_some_and(|a| !a.is_empty())
        || v["expr"].as_str().is_some_and(|s| !s.is_empty())
}
fn prop(v: f64) -> Value {
    json!({"v":v,"kf":[],"expr":null})
}
fn props_map(v: &mut Value, f: &mut impl FnMut(&mut Value)) {
    if let Some(o) = v.as_object_mut() {
        for p in o.values_mut() {
            f(p)
        }
    }
}
/// The allProps closure for video/audio: transforms, content, effects, masks,
/// transitions and layer channels. Arbitrary unknown metadata is untouched.
fn properties(l: &mut Value, mut f: impl FnMut(&mut Value)) {
    if let Some(p) = l.get_mut("p") {
        props_map(p, &mut f);
    }
    let kind = l["type"].as_str().unwrap_or("").to_owned();
    if let Some(d) = l.get_mut("d").and_then(Value::as_object_mut) {
        for (key, p) in d {
            if (kind == "video"
                && [
                    "fit",
                    "w",
                    "h",
                    "trim",
                    "speed",
                    "timeRemap",
                    "sourceTime",
                    "audioGain",
                ]
                .contains(&key.as_str()))
                || (kind == "audio"
                    && ["trim", "gain", "fadeIn", "fadeOut"].contains(&key.as_str()))
            {
                f(p);
            }
        }
    }
    for key in ["blend", "mblur", "matteMode"] {
        if let Some(p) = l.get_mut(key) {
            f(p);
        }
    }
    if let Some(fx) = l.get_mut("fx").and_then(Value::as_array_mut) {
        for fx in fx {
            if let Some(on) = fx.get_mut("on") {
                f(on);
            }
            if let Some(p) = fx.get_mut("p") {
                props_map(p, &mut f);
            }
        }
    }
    if let Some(masks) = l.get_mut("masks").and_then(Value::as_array_mut) {
        for m in masks {
            for key in ["shape", "mode", "on"] {
                if let Some(p) = m.get_mut(key) {
                    f(p);
                }
            }
            if let Some(p) = m.get_mut("p") {
                props_map(p, &mut f);
            }
        }
    }
    for key in ["transitionIn", "transitionOut"] {
        if let Some(p) = l.get_mut(key).and_then(|v| v.get_mut("p")) {
            props_map(p, &mut f);
        }
    }
}

fn keys(l: &mut Value, mut f: impl FnMut(&mut Value)) {
    properties(l, |p| {
        if let Some(keys) = p.get_mut("kf").and_then(Value::as_array_mut) {
            for k in keys {
                f(k)
            }
        }
    });
}
fn new_layer(
    p: &Value,
    kind: &str,
    name: &Value,
    from: f64,
    duration: f64,
    content: Value,
) -> Result<Value> {
    let id = pm_kernel::new_id("L");
    let batch = commands::plan(
        p,
        &[],
        &[
            json!({"type":"add_layer","id":id,"layerType":kind,"name":name,"from":from,"duration":duration,"content":content}),
        ],
        0.,
    )?;
    let mut scratch = DocumentStore::new_untitled(model(p));
    for c in batch.commands {
        scratch.execute(c, Origin::Mcp).map_err(Error::kernel)?;
    }
    let realized = json_value(&pm_model::canonical::realize_project(
        scratch.snapshot().document.to_value().unwrap(),
    ));
    Ok(realized["layers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["id"] == id)
        .unwrap()
        .clone())
}
fn protected(l: &Value, layers: &[Value], seen: &mut HashSet<String>) -> bool {
    if l["lock"] == true {
        return true;
    }
    let Some(group) = l["group"].as_str() else {
        return false;
    };
    if !seen.insert(group.into()) {
        return true;
    }
    layers
        .iter()
        .find(|l| l["id"] == group)
        .is_some_and(|g| protected(g, layers, seen))
}
/// `project`: the kernel's id for the open project.
pub fn plan(
    p: &Value,
    project: &str,
    a: &Value,
    registry: Option<&dyn media::MediaRegistry>,
) -> Result<Plan> {
    let op = a["operation"].as_str().unwrap_or("");
    let layers = p["layers"]
        .as_array()
        .ok_or_else(|| Error::invalid("Missing layers"))?;
    let fps = p["fps"].as_f64().unwrap_or(30.);
    let comp_dur = p["dur"].as_f64().unwrap_or(0.);
    let runtime = |asset: &str| {
        registry
            .map(|r| r.state(project, asset))
            .unwrap_or_default()
    };
    let source_dur = |asset: &str| {
        runtime(asset)
            .duration
            .or_else(|| p["assets"][asset]["dur"].as_f64())
    };
    let mut next = p.clone();
    let mut clip = json!({});
    if op == "insert" {
        let asset = a["assetId"].as_str().ok_or_else(|| {
            Error::invalid("Choose an imported video/audio asset from get_project_state.")
        })?;
        let meta = &p["assets"][asset];
        let kind = meta["kind"]
            .as_str()
            .filter(|k| ["video", "audio"].contains(k))
            .ok_or_else(|| {
                Error::invalid("Choose an imported video/audio asset from get_project_state.")
            })?;
        let from = n(a, "from", 0.)?;
        let trim = if a.get("sourceIn").is_some() {
            n(a, "sourceIn", 0.)?
        } else {
            0.
        };
        let dur = n(a, "duration", 1. / fps)?;
        if source_dur(asset).is_none_or(|d| trim + dur > d + 1e-6) {
            return Err(Error::invalid(
                "The requested clip exceeds the available source duration.",
            ));
        }
        if from + dur > comp_dur + 1e-6 {
            return Err(Error::invalid(
                "Extend the composition before inserting beyond its end.",
            ));
        }
        let mut d = json!({"asset":asset,"trim":prop(trim)});
        if kind == "video" {
            d["speed"] = prop(1.);
            d["embeddedAudio"] = json!(runtime(asset).has_audio);
        }
        let l = new_layer(p, kind, &meta["name"], from, dur, d)?;
        clip["layerId"] = l["id"].clone();
        next["layers"].as_array_mut().unwrap().insert(0, l);
    } else {
        let index = layers
            .iter()
            .position(|l| l["id"] == a["layerId"] && a["layerId"].is_string())
            .ok_or_else(|| {
                Error::invalid("Choose a video or audio layer from get_project_state.")
            })?;
        let mut l = layers[index].clone();
        let kind = l["type"].as_str().unwrap_or("").to_owned();
        if !["video", "audio"].contains(&kind.as_str()) {
            return Err(Error::invalid(
                "Choose a video or audio layer from get_project_state.",
            ));
        }
        if protected(&l, layers, &mut HashSet::new()) {
            return Err(Error::invalid("The clip is locked."));
        }
        if l["locked_intent"]
            .as_object()
            .is_some_and(|o| o.values().any(|v| v != &json!(false) && !v.is_null()))
        {
            return Err(Error::invalid(
                "The clip contains protected hand edits. Edit unprotected channels explicitly with apply_commands.",
            ));
        }
        let from = l["from"].as_f64().unwrap_or(0.);
        let dur = l["dur"].as_f64().unwrap_or(0.);
        let end = from + dur;
        let d = l["d"].clone();
        let rate = if kind == "video" {
            scalar(&d["speed"], 1.)
        } else {
            1.
        };
        let trim = scalar(&d["trim"], 0.);
        if ["split", "trim", "speed", "separate_audio", "slip", "cut"].contains(&op) {
            for key in ["trim", "speed", "sourceTime", "timeRemap"] {
                if animated(&d[key])
                    || key == "timeRemap"
                        && value(&d[key]) != &Value::Null
                        && value(&d[key]) != &json!(false)
                        && value(&d[key]) != &json!(0)
                {
                    return Err(Error::invalid(
                        "This clip has animated timing or time remapping. Use property/keyframe commands to edit its timing explicitly.",
                    ));
                }
            }
            if rate <= 0. {
                return Err(Error::invalid(
                    "This clip needs explicit time-remapping edits.",
                ));
            }
        }
        clip["layerId"] = l["id"].clone();
        match op {
            "cut" => return cut(p, index, a, fps, comp_dur, rate, trim),
            "move" => {
                let at = n(a, "from", 0.)?;
                if at + dur > comp_dur + 1e-6 {
                    return Err(Error::invalid(
                        "Extend the composition before moving beyond its end.",
                    ));
                }
                l["from"] = json!(at);
            }
            "trim" => {
                let start = n(a, "start", 0.)?;
                let stop = n(a, "end", 0.)?;
                if stop > comp_dur || stop - start < 1. / fps - 1e-6 {
                    return Err(Error::invalid(
                        "Trim must retain at least one frame inside the composition.",
                    ));
                }
                let offset = start - from;
                let source_in = trim + offset * rate;
                let asset = d["asset"].as_str().unwrap_or("");
                if source_in < -1e-6
                    || (start < from || stop > end)
                        && source_dur(asset)
                            .is_none_or(|d| source_in + (stop - start) * rate > d + 1e-6)
                {
                    return Err(Error::invalid("Trim exceeds available source handles."));
                }
                keys(&mut l, |k| {
                    k["t"] = json!(k["t"].as_f64().unwrap_or(0.) - offset)
                });
                l["d"]["trim"] = prop(source_in);
                l["from"] = json!(start);
                l["dur"] = json!(stop - start);
            }
            "slip" => {
                let at = n(a, "sourceIn", 0.)?;
                if source_dur(d["asset"].as_str().unwrap_or(""))
                    .is_none_or(|d| at + dur * rate > d + 1e-6)
                {
                    return Err(Error::invalid("Slip exceeds available source handles."));
                }
                l["d"]["trim"] = prop(at);
            }
            "split" => {
                let at = n(a, "at", 0.)?;
                if at - from < 1. / fps - 1e-6 || end - at < 1. / fps - 1e-6 {
                    return Err(Error::invalid(
                        "Split must leave at least one frame on each side.",
                    ));
                }
                let offset = at - from;
                let mut tail = l.clone();
                tail["id"] = json!(pm_kernel::new_id("L"));
                let old = l["name"].as_str().unwrap_or("");
                let base = regex::Regex::new(r" \d+$")
                    .unwrap()
                    .replace(old, "")
                    .into_owned();
                let count = layers
                    .iter()
                    .filter(|l| l["name"].as_str().unwrap_or("").starts_with(&base))
                    .count();
                tail["name"] = json!(format!("{base} {}", count + 1));
                keys(&mut tail, |k| {
                    k["i"] = json!(pm_kernel::new_id("k"));
                    k["t"] = json!(k["t"].as_f64().unwrap_or(0.) - offset);
                });
                tail["from"] = json!(at);
                tail["dur"] = json!(end - at);
                tail["d"]["trim"] = prop(trim + offset * rate);
                l["dur"] = json!(offset);
                l["transitionOut"] = Value::Null;
                tail["transitionIn"] = Value::Null;
                if kind == "audio" {
                    l["d"]["fadeOut"] = prop(0.);
                    tail["d"]["fadeIn"] = prop(0.);
                }
                clip["tailId"] = tail["id"].clone();
                next["layers"][index] = l;
                next["layers"].as_array_mut().unwrap().insert(index, tail);
                return Ok(Plan {
                    body: media::body(p, &next)?,
                    clip,
                });
            }
            "speed" => {
                if kind != "video" {
                    return Err(Error::invalid(
                        "Playback speed is supported for video clips.",
                    ));
                }
                if value(&d["embeddedAudio"]) == &json!(true) {
                    return Err(Error::invalid(
                        "Separate embedded audio first; retimed embedded soundtracks are not supported.",
                    ));
                }
                let speed = n(a, "speed", 0.01)?;
                let duration = dur * rate / speed;
                if duration < 1. / fps || from + duration > comp_dur + 1e-6 {
                    return Err(Error::invalid(
                        "The retimed clip must fit the composition and retain at least one frame.",
                    ));
                }
                keys(&mut l, |k| {
                    k["t"] = json!(k["t"].as_f64().unwrap_or(0.) * rate / speed)
                });
                l["d"]["speed"] = prop(speed);
                l["dur"] = json!(duration);
            }
            "separate_audio" => {
                if kind != "video" || value(&d["embeddedAudio"]) != &json!(true) {
                    return Err(Error::invalid("This video has no enabled embedded audio."));
                }
                if rate != 1. {
                    return Err(Error::invalid(
                        "Separate audio before retiming; audio layers do not support playback speed.",
                    ));
                }
                let audio = new_layer(
                    p,
                    "audio",
                    &json!(format!("{} Audio", l["name"].as_str().unwrap_or(""))),
                    from,
                    dur,
                    json!({"asset":d["asset"],"trim":prop(trim)}),
                )?;
                l["d"]["embeddedAudio"] = json!(false);
                clip["audioId"] = audio["id"].clone();
                next["layers"][index] = l;
                next["layers"].as_array_mut().unwrap().insert(index, audio);
                return Ok(Plan {
                    body: media::body(p, &next)?,
                    clip,
                });
            }
            "audio" => {
                if kind != "audio" {
                    return Err(Error::invalid(
                        "Separate embedded audio before adjusting gain or fades.",
                    ));
                }
                let mut count = 0;
                for key in ["gain", "fadeIn", "fadeOut"] {
                    if a.get(key).is_some() {
                        let v = n(a, key, 0.)?;
                        if key == "gain" && v > 4. {
                            return Err(Error::invalid("Audio gain must be between 0 and 4."));
                        }
                        if key != "gain" && v > dur {
                            return Err(Error::invalid("Audio fades cannot exceed clip duration."));
                        }
                        if animated(&d[key]) {
                            return Err(Error::invalid(
                                "Use property/keyframe commands to edit animated audio controls.",
                            ));
                        }
                        l["d"][key] = prop(v);
                        count += 1;
                    }
                }
                if count == 0 {
                    return Err(Error::invalid("Supply gain, fadeIn, or fadeOut."));
                }
            }
            "remove" => {
                let mut scratch = DocumentStore::new_untitled(model(p));
                scratch
                    .execute(
                        LayerCommand::Delete {
                            layer_ids: vec![l["id"].as_str().unwrap().into()],
                        }
                        .into(),
                        Origin::Mcp,
                    )
                    .map_err(Error::kernel)?;
                next = json_value(&pm_model::canonical::realize_project(
                    scratch.snapshot().document.to_value().unwrap(),
                ));
                return Ok(Plan {
                    body: media::body(p, &next)?,
                    clip,
                });
            }
            _ => return Err(Error::invalid("Unknown video editing operation.")),
        }
        next["layers"][index] = l;
    }
    Ok(Plan {
        body: media::body(p, &next)?,
        clip,
    })
}

/// `ranges` (composition seconds) as the spans a cut of the clip
/// `[from, end]` removes, and how many range edges moved off a word. Every
/// range must lie inside the clip. An edge inside a word moves to that
/// word's nearer edge (a tie takes the word); edges then move to whole
/// frames of the clip, inward unless that lands inside the word the cut
/// takes, so no edge falls mid-word; ranges closer than a frame merge, and
/// a sliver under a frame left at the clip's end goes too.
pub fn cut_spans(
    ranges: &[(f64, f64)],
    words: &[(f64, f64)],
    from: f64,
    end: f64,
    fps: f64,
) -> Result<(Vec<(f64, f64)>, usize)> {
    const EPS: f64 = 1e-6;
    let frame = 1. / fps;
    let mut moved = 0;
    let mut spans = vec![];
    for &(a, b) in ranges {
        if !(a.is_finite() && b.is_finite() && b > a) {
            return Err(Error::invalid(format!(
                "Each range needs start < end; got [{a}, {b}]."
            )));
        }
        if a < from - EPS || b > end + EPS {
            return Err(Error::invalid(format!(
                "Range [{a}, {b}] is outside the clip, which plays from {from} to {end} s in the composition. Give composition-time ranges inside it."
            )));
        }
        let mut edge = |t: f64| {
            let Some(&(w0, w1)) = words.iter().find(|(w0, w1)| t > w0 + 1e-3 && t < w1 - 1e-3)
            else {
                return t;
            };
            moved += 1;
            if t - w0 <= w1 - t { w0 } else { w1 }
        };
        spans.push((edge(a.max(from)), edge(b.min(end))));
    }
    // Ranges under a frame apart are one cut.
    spans.sort_by(|x, y| x.0.total_cmp(&y.0));
    let mut near: Vec<(f64, f64)> = vec![];
    for (a, b) in spans {
        match near.last_mut() {
            Some(last) if a < last.1 + frame - EPS => last.1 = last.1.max(b),
            _ => near.push((a, b)),
        }
    }
    // To whole frames: inward, unless that lands inside a word (the word
    // the cut takes), then outward.
    let inside = |t: f64| words.iter().any(|(w0, w1)| t > w0 + 1e-3 && t < w1 - 1e-3);
    let up = |t: f64| (from + ((t - from) * fps - EPS).ceil() / fps).min(end);
    let down = |t: f64| (from + ((t - from) * fps + EPS).floor() / fps).max(from);
    let mut spans = vec![];
    for (a, b) in near {
        let a = if a <= from + EPS {
            from
        } else if inside(up(a)) && !inside(down(a)) {
            down(a)
        } else {
            up(a)
        };
        let b = if b >= end - EPS {
            end
        } else if inside(down(b)) && !inside(up(b)) {
            up(b)
        } else {
            down(b)
        };
        if b - a >= frame - EPS {
            spans.push((a, b));
        }
    }
    spans.sort_by(|x, y| x.0.total_cmp(&y.0));
    let mut merged: Vec<(f64, f64)> = vec![];
    for (a, b) in spans {
        match merged.last_mut() {
            Some(last) if a < last.1 + frame - EPS => last.1 = last.1.max(b),
            _ => merged.push((a, b)),
        }
    }
    if let Some(last) = merged.last_mut()
        && end - last.1 < frame - EPS
    {
        last.1 = end;
    }
    Ok((merged, moved))
}

/// `edit_video` cut: removes `ranges` of the clip at `index` and closes
/// every gap in one write. The clip's kept pieces stay on its place in the
/// stack (the first keeps its id); every later layer closes up by the time
/// cut before its start, as Shift-Delete does (a layer that overlaps a cut
/// stays, so do locked ones, and a group carries its members). A clip that
/// ran to the composition's end leaves it shorter by what was cut.
fn cut(
    p: &Value,
    index: usize,
    a: &Value,
    fps: f64,
    comp_dur: f64,
    rate: f64,
    trim: f64,
) -> Result<Plan> {
    let pairs = |v: &Value| -> Option<Vec<(f64, f64)>> {
        v.as_array()?
            .iter()
            .map(|r| {
                let r = r.as_array()?;
                // [start, end] or a transcript word [text, start, end].
                let at = r.len().checked_sub(2)?;
                Some((r.get(at)?.as_f64()?, r.get(at + 1)?.as_f64()?))
            })
            .collect()
    };
    let ranges = pairs(&a["ranges"])
        .filter(|r| !r.is_empty() && r.len() <= 2000)
        .ok_or_else(|| {
            Error::invalid("cut needs ranges: 1 to 2000 [start, end] pairs in composition seconds.")
        })?;
    let words = pairs(&a["words"]).unwrap_or_default();
    let layers = p["layers"].as_array().unwrap();
    let l = &layers[index];
    let id = l["id"].as_str().unwrap_or("").to_owned();
    let from = l["from"].as_f64().unwrap_or(0.);
    let end = from + l["dur"].as_f64().unwrap_or(0.);
    let (spans, moved) = cut_spans(&ranges, &words, from, end, fps)?;
    if spans.is_empty() {
        return Err(Error::invalid(
            "Every range is shorter than one frame once kept off the words around it, so nothing was cut.",
        ));
    }
    let removed: f64 = spans.iter().map(|(a, b)| b - a).sum();
    let shift = |t: f64| -> f64 {
        spans
            .iter()
            .filter(|(_, b)| t >= b - 1e-6)
            .map(|(a, b)| b - a)
            .sum()
    };
    // What stays of the clip, in its own time before the ripple.
    let mut kept = vec![];
    let mut at = from;
    for &(a, b) in &spans {
        if a > at + 1e-6 {
            kept.push((at, a));
        }
        at = b;
    }
    if end > at + 1e-6 {
        kept.push((at, end));
    }
    let mut next = p.clone();
    let mut piece_ids = vec![];
    if kept.is_empty() {
        let mut scratch = DocumentStore::new_untitled(model(p));
        scratch
            .execute(
                LayerCommand::Delete {
                    layer_ids: vec![id.clone()],
                }
                .into(),
                Origin::Mcp,
            )
            .map_err(Error::kernel)?;
        next = json_value(&pm_model::canonical::realize_project(
            scratch.snapshot().document.to_value().unwrap(),
        ));
    } else {
        let base = regex::Regex::new(r" \d+$")
            .unwrap()
            .replace(l["name"].as_str().unwrap_or(""), "")
            .into_owned();
        let count = layers
            .iter()
            .filter(|l| l["name"].as_str().unwrap_or("").starts_with(&base))
            .count();
        let kind = l["type"].as_str().unwrap_or("");
        for (i, &(start, stop)) in kept.iter().enumerate() {
            let offset = start - from;
            let mut piece = l.clone();
            if i > 0 {
                piece["id"] = json!(pm_kernel::new_id("L"));
                piece["name"] = json!(format!("{base} {}", count + i));
                keys(&mut piece, |k| k["i"] = json!(pm_kernel::new_id("k")));
            }
            keys(&mut piece, |k| {
                k["t"] = json!(k["t"].as_f64().unwrap_or(0.) - offset)
            });
            piece["from"] = json!(start - shift(start));
            piece["dur"] = json!(stop - start);
            piece["d"]["trim"] = prop(trim + offset * rate);
            if start > from + 1e-6 {
                piece["transitionIn"] = Value::Null;
                if kind == "audio" {
                    piece["d"]["fadeIn"] = prop(0.);
                }
            }
            if stop < end - 1e-6 {
                piece["transitionOut"] = Value::Null;
                if kind == "audio" {
                    piece["d"]["fadeOut"] = prop(0.);
                }
            }
            piece_ids.push(piece["id"].clone());
            if i == 0 {
                next["layers"][index] = piece;
            } else {
                next["layers"].as_array_mut().unwrap().insert(index, piece);
            }
        }
    }
    // The ripple, by the kernel's own layer move: the clip's groups hold it,
    // so they stay; a moving group carries its members.
    let mut holding = HashSet::new();
    let mut group = l["group"].as_str();
    while let Some(g) = group.filter(|g| holding.insert(g.to_string())) {
        group = layers
            .iter()
            .find(|l| l["id"] == g)
            .and_then(|l| l["group"].as_str());
    }
    let moves = |l: &Value| {
        let lid = l["id"].as_str().unwrap_or("");
        lid != id
            && !holding.contains(lid)
            && !protected(l, layers, &mut HashSet::new())
            && shift(l["from"].as_f64().unwrap_or(0.)) > 0.
    };
    let carried = |l: &Value| {
        let mut seen = HashSet::new();
        let mut group = l["group"].as_str();
        while let Some(g) = group.filter(|g| seen.insert(g.to_string())) {
            let Some(parent) = layers.iter().find(|l| l["id"] == g) else {
                return false;
            };
            if moves(parent) {
                return true;
            }
            group = parent["group"].as_str();
        }
        false
    };
    let mut by_delta: Vec<(f64, Vec<String>)> = vec![];
    for layer in layers.iter().filter(|l| moves(l) && !carried(l)) {
        let delta = -shift(layer["from"].as_f64().unwrap_or(0.));
        let lid = layer["id"].as_str().unwrap().to_owned();
        match by_delta.iter_mut().find(|(d, _)| (*d - delta).abs() < 1e-9) {
            Some((_, ids)) => ids.push(lid),
            None => by_delta.push((delta, vec![lid])),
        }
    }
    let shorter = end >= comp_dur - 1. / fps + 1e-6;
    if !by_delta.is_empty() || shorter {
        let mut scratch = DocumentStore::new_untitled(model(&next));
        for (delta, layer_ids) in by_delta {
            scratch
                .execute(TimingCommand::Move { layer_ids, delta }.into(), Origin::Mcp)
                .map_err(Error::kernel)?;
        }
        if shorter {
            let dur = comp_dur - removed;
            let work = p["work"]
                .as_array()
                .and_then(|w| Some((w.first()?.as_f64()?, w.get(1)?.as_f64()?)))
                .map(|(a, b)| (a.min(dur - 1. / fps).max(0.), b.min(dur)))
                .filter(|(a, b)| b > a)
                .unwrap_or((0., dur));
            scratch
                .execute(
                    CompCommand::Set {
                        patch: Box::new(CompPatch {
                            duration: Some(dur),
                            work_area: Some(work),
                            ..Default::default()
                        }),
                    }
                    .into(),
                    Origin::Mcp,
                )
                .map_err(Error::kernel)?;
        }
        next = json_value(&pm_model::canonical::realize_project(
            scratch.snapshot().document.to_value().unwrap(),
        ));
    }
    let clip = json!({
        "layerId": if kept.is_empty() { Value::Null } else { json!(id) },
        "pieceIds": piece_ids,
        "cut": spans.iter().map(|(a, b)| [round3(*a), round3(*b)]).collect::<Vec<_>>(),
        "removedSeconds": round3(removed),
        "wordsChecked": words.len(),
        "movedOffWords": moved,
        "compositionDuration": round3(if shorter { comp_dur - removed } else { comp_dur }),
    });
    Ok(Plan {
        body: media::body(p, &next)?,
        clip,
    })
}
fn round3(v: f64) -> f64 {
    (v * 1000.).round() / 1000.
}

#[cfg(test)]
mod cut_tests {
    use super::*;

    fn spans(ranges: &[(f64, f64)], words: &[(f64, f64)]) -> Vec<(f64, f64)> {
        let (spans, _) = cut_spans(ranges, words, 0., 10., 30.).unwrap();
        spans
            .into_iter()
            .map(|(a, b)| (round3(a), round3(b)))
            .collect()
    }

    /// Ranges under a frame apart merge; overlapping ones merge; edges land
    /// on whole frames of the clip, always inward.
    #[test]
    fn neighbouring_ranges_merge_on_whole_frames() {
        assert_eq!(
            spans(&[(2., 3.), (3.02, 4.), (3.5, 3.9), (7., 7.5)], &[]),
            vec![(2., 4.), (7., 7.5)]
        );
        // 1.01 rounds in to 1.033, 1.99 in to 1.967.
        assert_eq!(spans(&[(1.01, 1.99)], &[]), vec![(1.033, 1.967)]);
        // Whole frames of the clip are kept, even one.
        assert_eq!(spans(&[(0.02, 1.)], &[]), vec![(0.033, 1.)]);
        // A clip that ends between frames: a sliver under a frame left at
        // its end goes with the cut.
        let (cut, _) = cut_spans(&[(9., 9.98)], &[], 0., 9.99, 30.).unwrap();
        assert_eq!(cut, vec![(9., 9.99)]);
        // Under a frame once aligned: nothing to cut.
        assert_eq!(spans(&[(5.001, 5.03)], &[]), vec![]);
    }

    /// An edge inside a word moves to its nearer edge, so a cut keeps or
    /// takes the whole word, never part of it.
    #[test]
    fn a_cut_never_falls_mid_word() {
        let words = [(1.9, 2.3), (3.2, 3.6), (5.0, 5.4)];
        let (cut, moved) = cut_spans(&[(2.0, 3.3), (5.3, 6.)], &words, 0., 10., 30.).unwrap();
        // 2.0 inside 1.9–2.3 goes to 1.9; 3.3 inside 3.2–3.6 to 3.2; 5.3
        // inside 5.0–5.4 to 5.4.
        assert_eq!(moved, 3);
        let cut: Vec<_> = cut
            .into_iter()
            .map(|(a, b)| (round3(a), round3(b)))
            .collect();
        assert_eq!(cut, vec![(1.9, 3.2), (5.4, 6.)]);
        for (a, b) in cut {
            for (w0, w1) in words {
                assert!(!(a > w0 + 1e-3 && a < w1 - 1e-3), "{a} inside {w0}–{w1}");
                assert!(!(b > w0 + 1e-3 && b < w1 - 1e-3), "{b} inside {w0}–{w1}");
            }
        }
    }

    /// Aligning to frames never pulls an edge back into the word a cut
    /// takes: a filler at 0.45–0.6 s goes whole.
    #[test]
    fn frame_alignment_keeps_off_the_word_it_cuts() {
        let (cut, _) = cut_spans(&[(0.45, 0.6)], &[(0.45, 0.6)], 0., 10., 30.).unwrap();
        let cut: Vec<_> = cut
            .into_iter()
            .map(|(a, b)| (round3(a), round3(b)))
            .collect();
        assert_eq!(cut, vec![(0.433, 0.6)]);
    }

    #[test]
    fn a_range_outside_the_clip_is_refused() {
        for range in [(9., 11.), (-1., 1.), (4., 4.), (f64::NAN, 1.)] {
            let error = cut_spans(&[range], &[], 0., 10., 30.).unwrap_err();
            assert!(
                error.message.contains("outside the clip") || error.message.contains("start < end"),
                "{range:?}: {}",
                error.message
            );
        }
    }
}
