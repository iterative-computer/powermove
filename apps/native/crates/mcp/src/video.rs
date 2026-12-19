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
        "restore_cut" => "Restore cut",
        "keep_cuts" => "Keep cuts",
        "record_cut" => "Record cut",
        "hold" => "Hold cuts for review",
        "settle_held" => "Settle held cuts",
        "assign_speaker" => "Assign speaker",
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
pub(crate) fn protected(l: &Value, layers: &[Value], seen: &mut HashSet<String>) -> bool {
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
    if op == "restore_cut" || op == "keep_cuts" || op == "record_cut" || op == "hold" || op == "settle_held" || op == "assign_speaker" {
        let (after, clip) = if op == "restore_cut" {
            crate::cut_review::restore(p, a, fps, comp_dur)?
        } else if op == "hold" {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64);
            crate::cut_review::hold(p, a, now)?
        } else if op == "settle_held" {
            crate::cut_review::settle_held(p, a)?
        } else if op == "assign_speaker" {
            crate::cut_review::assign_speaker(p, a)?
        } else if op == "record_cut" {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64);
            crate::cut_review::record(p, a, fps, now)?
        } else {
            crate::cut_review::keep(p, a)?
        };
        return Ok(Plan {
            body: crate::cut_review::body(p, &after)?,
            clip,
        });
    }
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
            // Fitted: the clip's box is the frame and the picture is
            // contained in it, whatever the frame's size (the default box
            // is 1920×1080, so 4K in a 1080p frame was a 2× crop).
            for key in ["w", "h"] {
                if let Some(v) = p[key].as_f64().filter(|v| *v > 0.) {
                    d[key] = json!(v);
                }
            }
            d["fit"] = json!("contain");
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
        // Hand edits protect their values, not the clip: a split, a cut or
        // separating its sound keeps every value on each piece (w199).
        let refused = match op {
            "move" | "trim" | "slip" | "speed" => timing_hand_edited(&l),
            "remove" => l["locked_intent"]
                .as_object()
                .is_some_and(|o| o.values().any(marked)),
            "audio" if kind == "video" => hand_edited(&l, &["c.audioGain"]),
            "audio" => ["gain", "fadeIn", "fadeOut"]
                .iter()
                .any(|key| a.get(*key).is_some() && hand_edited(&l, &[&format!("c.{key}")])),
            _ => false,
        };
        if refused {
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
            "cut" => return cut(p, index, a, fps, comp_dur, &source_dur),
            "move" => {
                // Every edit lands on the composition's frames (w227).
                let at = (n(a, "from", 0.)? * fps).round() / fps;
                if at + dur > comp_dur + 1e-6 {
                    return Err(Error::invalid(
                        "Extend the composition before moving beyond its end.",
                    ));
                }
                l["from"] = json!(at);
            }
            "trim" => {
                let (asked_start, mut asked_stop) = (n(a, "start", 0.)?, n(a, "end", 0.)?);
                // A composition a sliver short of a whole frame holds that
                // frame (w262: a length read from a 29.97 container came to
                // 7173.99 frames, and every trim to the end lost frame 7174).
                let whole = (comp_dur * fps).round() / fps;
                let comp_dur = if (whole - comp_dur).abs() < 0.25 / fps { comp_dur.max(whole) } else { comp_dur };
                // Under a frame past the composition's end is its end
                // (a duration read from the media rounds differently, w221).
                if asked_stop > comp_dur && asked_stop - comp_dur < 1. / fps {
                    asked_stop = comp_dur;
                }
                // Past what the media holds (a container a frame or two
                // longer than its picture or sound, or a start before the
                // media's first frame): the edge stops at the media's end or
                // start, and the answer says so. A trim to the length the
                // media reports never fails.
                let asset = d["asset"].as_str().unwrap_or("");
                let first = from - trim / rate;
                let start = if asked_start < from {
                    asked_start.max(first)
                } else {
                    asked_start
                };
                let last = source_dur(asset).map(|dur| from + (dur - trim) / rate);
                let stop = match last {
                    Some(last) if asked_stop > end => asked_stop.min(last.max(end)),
                    None if asked_stop > end => {
                        return Err(Error::invalid("Trim exceeds available source handles."));
                    }
                    _ => asked_stop,
                };
                // On the composition's frames, as every edit (w227): the
                // nearest one, or the one inside the media or the
                // composition when the nearest would pass them.
                let on = |t: f64| (t * fps).round() / fps;
                // A frame that passes the media's edge by a sliver is inside
                // it (w262: 6444 frames at 30000/1001 end 0.2 ms before 6444
                // frames of a 29.97 composition, and the floor lost a frame
                // of every 29.97 and 59.94 export).
                let sliver = 0.25 / fps;
                let start = if on(start) < start.min(first.max(0.)) - sliver {
                    (start * fps - 1e-6).ceil() / fps
                } else {
                    on(start)
                };
                let limit = comp_dur.min(match last {
                    Some(last) if asked_stop > end => last.max(end),
                    _ => f64::INFINITY,
                });
                let stop = if on(stop) > comp_dur + 1e-6 || on(stop) > limit + sliver {
                    (stop * fps + 1e-6).floor() / fps
                } else {
                    on(stop)
                };
                if asked_stop > comp_dur + 1e-6 || stop - start < 1. / fps - 1e-6 {
                    return Err(Error::invalid(
                        "Trim must retain at least one frame inside the composition.",
                    ));
                }
                // An edit does what it was asked or says why not (w258): a
                // trim asked more than half a frame from where the clip is
                // that moves neither edge is refused with the reason.
                let half = 0.5 / fps;
                if (start - from).abs() < 1e-6
                    && (stop - end).abs() < 1e-6
                    && ((asked_start - from).abs() >= half || (asked_stop - end).abs() >= half)
                {
                    let why = if asked_stop > end || asked_start < from {
                        format!(
                            "the media holds {:.3}–{:.3} s here and the clip already plays all of it",
                            first.max(0.),
                            last.unwrap_or(end)
                        )
                    } else {
                        "on the composition's frames that is where it already is".to_owned()
                    };
                    return Err(Error::invalid(format!(
                        "Nothing changed: the clip plays {:.3}–{:.3} s, and {why} (asked {:.3}–{:.3} s).",
                        from, end, asked_start, asked_stop
                    )));
                }
                let offset = start - from;
                let source_in = (trim + offset * rate).max(0.);
                let held_by_media = (asked_start < from && asked_start < first - 1e-6)
                    || (asked_stop > end && last.is_some_and(|l| asked_stop > l.max(end) + sliver));
                if held_by_media {
                    clip["note"] = json!(format!(
                        "The media holds {:.3}–{:.3} s here, so the clip runs {:.3}–{:.3} s (asked {:.3}–{:.3} s).",
                        first.max(0.),
                        last.unwrap_or(end),
                        start,
                        stop,
                        asked_start,
                        asked_stop
                    ));
                    clip["clamped"] = json!(true);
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
                let at = (n(a, "at", 0.)? * fps).round() / fps;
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
                // Each join keeps its one cut record (w252: the tail was a
                // copy holding the head's records too, so pm.cuts listed the
                // earlier join at the split and restore/adjust refused it as
                // "cut again at this join"): the head keeps the join before
                // it, the tail the join after it; held cuts stay on the head.
                let keep = |l: &mut Value, edge_in: bool| {
                    if let Some(list) = l.get_mut("cuts").and_then(Value::as_array_mut) {
                        list.retain(|r| (r["edge"] == "in") == edge_in);
                        if list.is_empty()
                            && let Some(o) = l.as_object_mut()
                        {
                            o.remove("cuts");
                        }
                    }
                };
                keep(&mut l, true);
                keep(&mut tail, false);
                if let Some(o) = tail.as_object_mut() {
                    o.remove("held");
                }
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
                let mut content = json!({"asset":d["asset"],"trim":prop(trim)});
                if !d["audioGain"].is_null() {
                    content["gain"] = d["audioGain"].clone();
                }
                let mut audio = new_layer(
                    p,
                    "audio",
                    &json!(format!("{} Audio", l["name"].as_str().unwrap_or(""))),
                    from,
                    dur,
                    content,
                )?;
                // The sound keeps the level the person set on the clip.
                if marked(&l["locked_intent"]["c.audioGain"]) {
                    audio["locked_intent"]["c.gain"] = l["locked_intent"]["c.audioGain"].clone();
                }
                l["d"]["embeddedAudio"] = json!(false);
                clip["audioId"] = audio["id"].clone();
                next["layers"][index] = l;
                next["layers"].as_array_mut().unwrap().insert(index, audio);
                return Ok(Plan {
                    body: media::body(p, &next)?,
                    clip,
                });
            }
            "audio" if kind == "video" && d["embeddedAudio"] != false => {
                // A clip's own sound has a level (c.audioGain) and fades
                // (audioFadeIn/Out), which the mixer plays, so they are set
                // in place: separating the sound for each piece made a voice
                // cut into ten pieces take twenty calls (w188).
                if ["gain", "fadeIn", "fadeOut"]
                    .iter()
                    .all(|k| a.get(*k).is_none())
                {
                    return Err(Error::invalid("Supply gain, fadeIn, or fadeOut."));
                }
                for (key, path) in [
                    ("gain", "audioGain"),
                    ("fadeIn", "audioFadeIn"),
                    ("fadeOut", "audioFadeOut"),
                ] {
                    if a.get(key).is_none() {
                        continue;
                    }
                    let v = n(a, key, 0.)?;
                    if key == "gain" && v > 4. {
                        return Err(Error::invalid("Audio gain must be between 0 and 4."));
                    }
                    if key != "gain" && v > dur {
                        return Err(Error::invalid("Audio fades cannot exceed clip duration."));
                    }
                    if animated(&d[path]) {
                        return Err(Error::invalid(format!(
                            "Use property/keyframe commands (c.{path}) to edit animated audio controls."
                        )));
                    }
                    l["d"][path] = prop(v);
                }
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
                if let Some(end) = crate::strips::follow_content(p, &mut scratch)? {
                    clip["compositionDuration"] = json!(round3(end));
                }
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

/// A hand-edit marker that is set.
fn marked(v: &Value) -> bool {
    !v.is_null() && v != &json!(false)
}
/// Whether a hand edit marks one of `channels` (or all of the clip's
/// content, `c`).
fn hand_edited(l: &Value, channels: &[&str]) -> bool {
    let intent = &l["locked_intent"];
    marked(&intent["c"]) || channels.iter().any(|c| marked(&intent[*c]))
}
/// Whether the person set the clip's timing by hand: its timing as a whole,
/// or its trim, speed or time remap. Only these refuse a retime, trim, slip
/// or move; other hand-edited channels (position, scale, effects…) keep
/// their values through any of them.
pub(crate) fn timing_hand_edited(l: &Value) -> bool {
    marked(&l["locked_intent"]["timing"])
        || hand_edited(l, &["c.trim", "c.speed", "c.timeRemap", "c.sourceTime"])
}

/// `ranges` (composition seconds) as the spans a cut of the clip
/// `[from, end]` removes, and how many range edges fell inside a word.
/// Every range must lie inside the clip (less than a frame past an end is
/// clamped to it). Ranges under a frame apart merge.
/// `words` are kept, whole: a range loses every part of it a word covers
/// (an edge inside a word moves off it, a word inside a range splits it).
/// A cut never removes anything outside its range, and what it keeps
/// lands within a frame of what was asked: each kept piece is a whole
/// number of frames, so it starts exactly where a range ends (a source time
/// between frames is fine) and runs on to the first whole frame at or after
/// where the next range starts. The clip's last piece drops the part of a
/// frame left at its end (unless a word is there), so the pieces stay on
/// the composition's frames. `taken` are the words the cuts themselves take:
/// when running on to the next whole frame would play more of the first of
/// them than stopping a frame earlier clips off the kept words, and that
/// clip is under 15 ms (a word's tail, never its sound), the piece stops a
/// frame earlier (w232: a reel's cut started 35 ms into "Blood").
pub fn cut_spans(
    ranges: &[(f64, f64)],
    words: &[(f64, f64)],
    from: f64,
    end: f64,
    fps: f64,
) -> Result<(Vec<(f64, f64)>, usize)> {
    cut_spans_taking(ranges, words, &[], from, end, fps)
}
/// [`cut_spans`] knowing the words the cuts take.
pub fn cut_spans_taking(
    ranges: &[(f64, f64)],
    words: &[(f64, f64)],
    taken: &[(f64, f64)],
    from: f64,
    end: f64,
    fps: f64,
) -> Result<(Vec<(f64, f64)>, usize)> {
    cut_spans_rounding(ranges, words, taken, &[], from, end, fps)
}
/// [`cut_spans_taking`] where the edges are already placed (the cut gate's):
/// `beside` are the kept words, used only to choose which whole frame a
/// piece ends on, never to move an edge (w234: the gate's cuts reached the
/// frame rounding with no words, so a piece ran 5 ms into the "So" its cut
/// took, and its midpoint played).
pub fn cut_spans_rounding(
    ranges: &[(f64, f64)],
    words: &[(f64, f64)],
    taken: &[(f64, f64)],
    beside: &[(f64, f64)],
    from: f64,
    end: f64,
    fps: f64,
) -> Result<(Vec<(f64, f64)>, usize)> {
    const EPS: f64 = 1e-6;
    // Word edges within a millisecond count as touching, not overlapping.
    const TOUCH: f64 = 1e-3;
    let frame = 1. / fps;
    let mut words: Vec<(f64, f64)> = words.iter().copied().filter(|(a, b)| b > a).collect();
    words.sort_by(|x, y| x.0.total_cmp(&y.0));
    let inside = |t: f64| words.iter().any(|(w0, w1)| t > w0 + TOUCH && t < w1 - TOUCH);
    let speaks = |a: f64, b: f64| words.iter().any(|(w0, w1)| a < w1 - TOUCH && b > w0 + TOUCH);
    let mut asked = vec![];
    for &(a, b) in ranges {
        if !(a.is_finite() && b.is_finite() && b > a) {
            return Err(Error::invalid(format!(
                "Each range needs start < end; got [{a}, {b}]."
            )));
        }
        // Past the clip by under a frame (a range to the media's own end
        // when the clip ends on a frame) is the clip's edge.
        if a < from - frame - EPS || b > end + frame + EPS {
            return Err(Error::invalid(format!(
                "Range [{a}, {b}] is outside the clip, which plays from {from} to {end} s in the composition. Give composition-time ranges inside it."
            )));
        }
        asked.push((a.max(from), b.min(end)));
    }
    // A cut under two frames would stutter: ranges under two frames apart
    // are one cut. A kept piece of one or two frames is a flash, never a
    // shot (w258): below, one with nothing said goes with the cut, and one
    // holding a word keeps three frames.
    let least = 2. * frame;
    let piece = 3. * frame;
    asked.sort_by(|x, y| x.0.total_cmp(&y.0));
    let mut near: Vec<(f64, f64)> = vec![];
    for (a, b) in asked {
        match near.last_mut() {
            Some(last) if a < last.1 + least - EPS => last.1 = last.1.max(b),
            _ => near.push((a, b)),
        }
    }
    // The words come out of every range.
    let mut moved = 0;
    let mut quiet = vec![];
    for (a, b) in near {
        moved += usize::from(inside(a)) + usize::from(inside(b));
        let mut start = a;
        for &(w0, w1) in words.iter().filter(|(w0, w1)| *w1 > a + TOUCH && *w0 < b - TOUCH) {
            if w0 > start {
                quiet.push((start, w0));
            }
            start = start.max(w1);
        }
        if b > start {
            quiet.push((start, b));
        }
    }
    // Each kept piece a whole number of frames from where it starts and at
    // least two frames long; every cut at least two frames.
    let mut spans: Vec<(f64, f64)> = vec![];
    let mut kept = from;
    for (qa, qb) in quiet {
        let b = if qb >= end - EPS { end } else { qb };
        // A thousandth of a frame is rounding (a cut's source times are kept
        // to the microsecond), never a frame more (w230: re-cutting an edge
        // read back from its record moved it a whole frame, 0.034 s).
        let mut frames = ((qa - kept) * fps - 1e-3).ceil().max(0.);
        // Of a span, the seconds that words cover.
        let covered = |list: &[(f64, f64)], a: f64, b: f64| -> f64 {
            list.iter().map(|(w0, w1)| (b.min(*w1) - a.max(*w0)).max(0.)).sum()
        };
        if qa > from + EPS && frames > 2. {
            let up = kept + frames / fps;
            let down = kept + (frames - 1.) / fps;
            // What the piece plays of words its cut takes, the edge's own
            // overshoot included (w237: the gate put an edge 9 ms into the
            // "So" its cut took, on a frame, and the reel ended on it).
            let plays = covered(taken, (up - 2. * frame).max(kept), up);
            let clips = covered(&words, down, qa) + covered(beside, down, up);
            if plays > TOUCH && clips < plays && clips <= 0.015 {
                frames -= 1.;
            }
        }
        let sliver = qa > from + EPS && frames < 3.;
        if sliver && !speaks(kept, qa) {
            // Nothing is said in it: the sliver goes with the cut.
            match spans.last_mut() {
                Some(prev) => prev.1 = b,
                None if b - from >= frame - EPS => spans.push((from, b)),
                None => continue,
            }
            kept = b;
            continue;
        }
        let a = if qa <= from + EPS {
            from
        } else {
            kept + frames.max(if sliver { 3. } else { 0. }) / fps
        };
        // At the clip's start or end a cut is a trim and flashes nothing:
        // one frame is enough there (w258: trimming a stray first frame was
        // dropped and the call said nothing).
        let edge = a <= from + EPS || b >= end - EPS;
        if b - a < if edge { frame } else { least } - EPS {
            continue;
        }
        match spans.last_mut() {
            Some(prev) if a <= prev.1 + EPS => prev.1 = b,
            _ => spans.push((a, b)),
        }
        kept = b;
    }
    // Under three frames left at the clip's end with nothing said goes with
    // the last cut (never a fragment of its own).
    if let Some(last) = spans.last_mut()
        && last.1 < end - EPS
        && end - last.1 < piece - EPS
        && !speaks(last.1, end)
    {
        last.1 = end;
    }
    Ok((spans, moved))
}

/// A clip a cut can retime: constant speed, no remapping. Its rate and
/// source In.
fn plain_timing(l: &Value) -> Result<(f64, f64)> {
    let d = &l["d"];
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
    let rate = if l["type"] == "video" {
        scalar(&d["speed"], 1.)
    } else {
        1.
    };
    if rate <= 0. {
        return Err(Error::invalid(
            "This clip needs explicit time-remapping edits.",
        ));
    }
    Ok((rate, scalar(&d["trim"], 0.)))
}

/// A kept piece of a cut clip: the layer, and the composition time it
/// played before the ripple.
type Piece = (Value, f64, f64);

fn end_of_layer(l: &Value) -> f64 {
    l["from"].as_f64().unwrap_or(0.) + l["dur"].as_f64().unwrap_or(0.)
}
/// Every kept piece on the composition's frames: each starts on a frame
/// (the ripple places them end to end from the clip's start) and the last
/// one, which runs to the clip's old end, is a whole number of frames too:
/// to the nearest frame, or the frame before when the media has nothing
/// after it. A clip that started between frames starts on the nearest one.
fn on_frames(
    clip: &Value,
    kept: &mut [Piece],
    fps: f64,
    source_dur: &dyn Fn(&str) -> Option<f64>,
) {
    const EPS: f64 = 1e-6;
    let frame = 1. / fps;
    let rate = if clip["type"] == "video" {
        scalar(&clip["d"]["speed"], 1.)
    } else {
        1.
    };
    let media = source_dur(clip["d"]["asset"].as_str().unwrap_or(""));
    // Counted in whole frames (w261: placed by adding seconds, and rewritten
    // only when off by over a microsecond, pieces drifted 0.2 µs apart and
    // a frame fell between them, black): each piece starts at its frame
    // number over the rate, the same number the next one's start is.
    let mut at: Option<f64> = None;
    let n = kept.len();
    for (i, (piece, _, _)) in kept.iter_mut().enumerate() {
        let from = piece["from"].as_f64().unwrap_or(0.);
        let dur = piece["dur"].as_f64().unwrap_or(0.);
        // End to end from the first piece's frame.
        let start_frame = at.unwrap_or_else(|| (from * fps).round());
        let start = start_frame / fps;
        let mut frames = ((dur * fps) - EPS).ceil().max(1.);
        if i + 1 == n || (dur * fps - (dur * fps).round()).abs() > 1e-4 {
            frames = (dur * fps).round().max(1.);
            let trim = scalar(&piece["d"]["trim"], 0.);
            if media.is_some_and(|m| trim + frames * frame * rate > m + 1e-4) {
                frames = (dur * fps + EPS).floor().max(1.);
            }
        }
        let shifted = start - from;
        if shifted != 0. {
            piece["from"] = json!(start);
            if piece["editLink"].is_object() {
                let phase = piece["editLink"]["phase"].as_f64().unwrap_or(0.);
                piece["editLink"]["phase"] = json!(phase + shifted);
            }
        }
        if frames * frame != dur {
            piece["dur"] = json!(frames * frame);
        }
        at = Some(start_frame + frames);
    }
}

/// One clip cut by `spans` (composition seconds): its kept pieces, each
/// placed where the ripple puts it, as (piece, start, stop) in clip order.
/// The first piece keeps the clip's id; a piece keeps the clip's incoming or
/// outgoing transition only where it keeps that edge.
fn pieces(
    l: &Value,
    layers: &[Value],
    spans: &[(f64, f64)],
    shift: &dyn Fn(f64) -> f64,
) -> Result<Vec<Piece>> {
    let (rate, trim) = plain_timing(l)?;
    let from = l["from"].as_f64().unwrap_or(0.);
    let end = from + l["dur"].as_f64().unwrap_or(0.);
    let mut kept = vec![];
    let mut at = from;
    for &(a, b) in spans {
        let (a, b) = (a.clamp(from, end), b.clamp(from, end));
        if a > at + 1e-6 {
            kept.push((at, a));
        }
        at = at.max(b);
    }
    if end > at + 1e-6 {
        kept.push((at, end));
    }
    let base = regex::Regex::new(r" \d+$")
        .unwrap()
        .replace(l["name"].as_str().unwrap_or(""), "")
        .into_owned();
    let count = layers
        .iter()
        .filter(|l| l["name"].as_str().unwrap_or("").starts_with(&base))
        .count();
    let audio = l["type"] == "audio";
    Ok(kept
        .into_iter()
        .enumerate()
        .map(|(i, (start, stop))| {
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
                if audio {
                    piece["d"]["fadeIn"] = prop(0.);
                } else if let Some(d) = piece["d"].as_object_mut() {
                    d.remove("audioFadeIn");
                }
                if let Some(d) = piece["d"].as_object_mut() {
                    d.remove("overlapIn");
                    d.remove("audioOverlapIn");
                }
            }
            if stop < end - 1e-6 {
                piece["transitionOut"] = Value::Null;
                if audio {
                    piece["d"]["fadeOut"] = prop(0.);
                } else if let Some(d) = piece["d"].as_object_mut() {
                    d.remove("audioFadeOut");
                }
                if let Some(d) = piece["d"].as_object_mut() {
                    d.remove("overlapOut");
                    d.remove("audioOverlapOut");
                }
            }
            if piece["editLink"].is_object() {
                // A link's sync phase is where source 0 would sit.
                piece["editLink"]["phase"] =
                    json!(piece["from"].as_f64().unwrap() - (trim + offset * rate) / rate);
            }
            (piece, start, stop)
        })
        .collect())
}

/// `edit_video` cut: removes `ranges` of the clip at `index` and closes
/// every gap in one write. A clip linked to audio (or video) loses the same
/// time with it, and every link still joins one video and one audio piece.
/// The kept pieces stay on the clip's place in the stack (the first keeps
/// its id); a crossfade stays paired with the piece that now has that edge.
/// Every later layer closes up by the time cut before its start, as
/// Shift-Delete does (one that starts inside a cut closes up onto it; a
/// layer that starts before a cut and runs across it stays, so do locked
/// ones, and a group carries its members). When what moved ended last, the
/// composition shortens by the time cut (its tail kept), never past content
/// that stayed.
fn cut(
    p: &Value,
    index: usize,
    a: &Value,
    fps: f64,
    comp_dur: f64,
    source_dur: &dyn Fn(&str) -> Option<f64>,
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
    // Words a filler, restart or aside cut takes don't hold its edges off.
    let taking = crate::cut_review::taking(a);
    let words: Vec<(f64, f64)> = pairs(&a["words"])
        .unwrap_or_default()
        .into_iter()
        .filter(|(s, e)| {
            let mid = (s + e) / 2.;
            !taking.iter().any(|(ra, rb)| mid > *ra && mid < *rb)
        })
        .collect();
    let layers = p["layers"].as_array().unwrap();
    let l = &layers[index];
    let id = l["id"].as_str().unwrap_or("").to_owned();
    let from = l["from"].as_f64().unwrap_or(0.);
    let end = from + l["dur"].as_f64().unwrap_or(0.);
    let taken: Vec<(f64, f64)> = pairs(&a["words"])
        .unwrap_or_default()
        .into_iter()
        .filter(|(s, e)| {
            let mid = (s + e) / 2.;
            taking.iter().any(|(ra, rb)| mid > *ra && mid < *rb)
        })
        .collect();
    // The gate placed the edges and sends the words apart (`roundWords`):
    // they choose only the whole frame each piece ends on.
    let rounding = pairs(&a["roundWords"]).unwrap_or_default();
    let (taken, beside): (Vec<(f64, f64)>, Vec<(f64, f64)>) = if rounding.is_empty() {
        (taken, vec![])
    } else {
        let taking = crate::cut_review::taking(a);
        let takes = |(s, e): &(f64, f64)| {
            let mid = (s + e) / 2.;
            taking.iter().any(|(ra, rb)| mid > *ra && mid < *rb)
        };
        let (t, k): (Vec<_>, Vec<_>) = rounding.into_iter().partition(takes);
        (taken.into_iter().chain(t).collect(), k)
    };
    let (spans, moved) = cut_spans_rounding(&ranges, &words, &taken, &beside, from, end, fps)?;
    if spans.is_empty() {
        return Err(Error::invalid(
            "Nothing was cut: once kept off the words around it, every range is under two frames inside the clip (a cut there takes at least two, so it never flashes) or under one frame at its start or end.",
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
    // The other half of a linked audio/video pair is cut with it.
    let link = l["editLink"]["id"].as_str();
    let partner = link.and_then(|link| {
        layers
            .iter()
            .find(|o| o["id"] != id.as_str() && o["editLink"]["id"] == link)
    });
    if let Some(partner) = partner
        && protected(partner, layers, &mut HashSet::new())
    {
        return Err(Error::invalid(
            "The clip's linked partner is locked or has protected hand edits. Unlock or unlink it first.",
        ));
    }
    let cut_ids: HashSet<String> = std::iter::once(id.clone())
        .chain(partner.and_then(|p| p["id"].as_str()).map(str::to_owned))
        .collect();
    let mut cut_layers: Vec<(Value, Vec<Piece>)> = vec![];
    for clip in std::iter::once(l).chain(partner) {
        let mut kept = pieces(clip, layers, &spans, &shift)?;
        on_frames(clip, &mut kept, fps, source_dur);
        cut_layers.push((clip.clone(), kept));
    }
    // Where the clip's sound and picture now end: what played after it
    // closes up onto that frame exactly (no part-frame gap or overlap, w227).
    let new_end = cut_layers[0]
        .1
        .last()
        .map_or(from, |(piece, _, _)| end_of_layer(piece));
    let tail_delta = new_end - end;
    // Each removed span is recorded on the piece beside its join, on both
    // halves of a linked pair, for review, Keep and Restore.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    let mut described = crate::cut_review::describe_spans(a, &spans, 1. / fps, now)?;
    // A kept id (pm.cuts.adjust re-making its cut) never doubles one still
    // in the composition.
    let held_ids: HashSet<String> = layers
        .iter()
        .flat_map(|l| l["cuts"].as_array().into_iter().flatten())
        .filter_map(|r| r["id"].as_str().map(str::to_owned))
        .collect();
    for record in &mut described {
        if record["id"].as_str().is_some_and(|id| held_ids.contains(id)) {
            record["id"] = json!(pm_kernel::new_id("cut"));
        }
    }
    // A join whose edge the gate put at the dip between words said in one
    // breath (`tight`, edge times) gets a short centred fade: each side
    // fades half of it, out to the join and in from it.
    let tight: Vec<(f64, &Value)> = a["tight"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|t| Some((t["at"].as_f64()?, t)))
        .collect();
    let joins: Vec<Option<(f64, bool)>> = spans
        .iter()
        .zip(described.iter_mut())
        .map(|(&(sa, sb), record)| {
            let (_, t) = tight
                .iter()
                .find(|(at, _)| (at - sb).abs() < 1e-4 || (at - sa).abs() < 1. / fps + 1e-6)?;
            let fade = t["crossfade"].as_f64().filter(|f| *f > 0. && *f <= 0.05)?;
            record["tight"] = json!({"crossfade": fade, "dipDb": t["dipDb"], "belowDb": t["belowDb"]});
            if t["sameWord"].is_object() {
                record["tight"]["sameWord"] = t["sameWord"].clone();
            }
            if t["overlap"] == true {
                record["tight"]["overlap"] = json!(true);
            }
            if t["runIn"] == true {
                record["tight"]["runIn"] = json!(true);
            }
            // A join in noise: the sides overlap (equal power) by `fade`.
            let blend = t["blend"] == true;
            if blend {
                record["tight"]["overlap"] = json!(fade);
                record["tight"]["blend"] = json!(true);
            }
            Some((fade, blend))
        })
        .collect();
    for (clip, kept) in &mut cut_layers {
        let audio = clip["type"] == "audio";
        let (fade_in, fade_out) = if audio { ("fadeIn", "fadeOut") } else { ("audioFadeIn", "audioFadeOut") };
        let (overlap_in, overlap_out) = if audio { ("overlapIn", "overlapOut") } else { ("audioOverlapIn", "audioOverlapOut") };
        for (&(sa, sb), join) in spans.iter().zip(&joins) {
            let Some((fade, blend)) = *join else { continue };
            for (piece, start, stop) in kept.iter_mut() {
                // A blend overlaps the sides by `fade` (the mixer plays each
                // on past the join by half, equal power); else each side
                // fades half of it to the join.
                let (key_out, key_in, v) = if blend { (overlap_out, overlap_in, fade) } else { (fade_out, fade_in, fade / 2.) };
                if (*stop - sa).abs() < 1e-6 {
                    piece["d"][key_out] = json!(v);
                }
                if (*start - sb).abs() < 1e-6 {
                    piece["d"][key_in] = json!(v);
                }
            }
        }
        crate::cut_review::place(clip, kept, &spans, &described);
    }
    // Pair the pieces again, one video with one audio by the time they
    // share: the first pair keeps the link, the others get their own, and
    // a piece left alone is unlinked.
    if cut_layers.len() == 2 {
        let (head, tail) = cut_layers.split_at_mut(1);
        let (own, other) = (&mut head[0].1, &mut tail[0].1);
        let mut taken = vec![false; other.len()];
        let mut first = true;
        for (piece, start, stop) in own.iter_mut() {
            let best = other
                .iter()
                .enumerate()
                .filter(|(j, _)| !taken[*j])
                .map(|(j, (_, s, e))| (j, stop.min(*e) - start.max(*s)))
                .filter(|(_, overlap)| *overlap > 1e-6)
                .max_by(|x, y| x.1.total_cmp(&y.1));
            match best {
                Some((j, _)) => {
                    taken[j] = true;
                    let id = if first {
                        piece["editLink"]["id"].clone()
                    } else {
                        json!(pm_kernel::new_id("link"))
                    };
                    first = false;
                    piece["editLink"]["id"] = id.clone();
                    other[j].0["editLink"]["id"] = id;
                }
                None => piece["editLink"] = Value::Null,
            }
        }
        for (j, (piece, _, _)) in other.iter_mut().enumerate() {
            if !taken[j] {
                piece["editLink"] = Value::Null;
            }
        }
    }
    let mut next = p.clone();
    // Neighbours paired by a crossfade follow the piece that now holds the
    // edge, or lose their half when the cut took it.
    let mut paired: Vec<(String, &str, Value)> = vec![];
    for (clip, kept) in &cut_layers {
        if let Some(neighbour) = clip["transitionOut"]["paired"].as_str() {
            let keeps = kept
                .last()
                .filter(|(piece, _, _)| piece["transitionOut"].is_object())
                .map(|(piece, _, _)| piece["id"].clone());
            paired.push((
                neighbour.into(),
                "transitionIn",
                keeps.unwrap_or(Value::Null),
            ));
        }
        if let Some(neighbour) = clip["transitionIn"]["paired"].as_str()
            && !kept
                .first()
                .is_some_and(|(piece, _, _)| piece["transitionIn"].is_object())
        {
            paired.push((neighbour.into(), "transitionOut", Value::Null));
        }
    }
    let list = next["layers"].as_array_mut().unwrap();
    for (neighbour, edge, to) in paired {
        if let Some(layer) = list.iter_mut().find(|l| l["id"] == neighbour.as_str()) {
            if to.is_null() {
                layer[edge] = Value::Null;
            } else if layer[edge].is_object() {
                layer[edge]["paired"] = to;
            }
        }
    }
    // The pieces replace their clip in the stack, later pieces above, as
    // successive splits leave them.
    let mut gone = vec![];
    let mut placed = vec![];
    for layer in list.drain(..) {
        let found = layer["id"]
            .as_str()
            .and_then(|lid| cut_layers.iter().find(|(c, _)| c["id"] == lid));
        match found {
            Some((clip, kept)) if kept.is_empty() => {
                gone.push(clip["id"].as_str().unwrap().to_owned());
                placed.push(layer);
            }
            Some((_, kept)) => placed.extend(kept.iter().rev().map(|(piece, _, _)| piece.clone())),
            None => placed.push(layer),
        }
    }
    *list = placed;
    // The ripple, by the kernel's own layer move: the clips' groups hold
    // them, so they stay; a moving group carries its members.
    let mut holding = HashSet::new();
    for clip in std::iter::once(l).chain(partner) {
        let mut group = clip["group"].as_str();
        while let Some(g) = group.filter(|g| holding.insert(g.to_string())) {
            group = layers
                .iter()
                .find(|l| l["id"] == g)
                .and_then(|l| l["group"].as_str());
        }
    }
    // How far the cut pulls back a layer that starts at `t`: by every span
    // that starts before it. A layer that starts inside a removed span moves
    // by all of it, with what follows (its place against the next clip
    // kept); only a layer that starts before the cut and runs across it (a
    // bed, a background) stays. A clip that ran a frame into the cut clip
    // once stayed put as if it spanned the cut, and left a gap behind it and
    // its own speech doubled over the next clip (w258).
    let pulled = |t: f64| -> f64 {
        spans
            .iter()
            .filter(|(a, _)| *a < t - 1e-6)
            .map(|(a, b)| b - a)
            .sum::<f64>()
    };
    let moves = |l: &Value| {
        let lid = l["id"].as_str().unwrap_or("");
        !cut_ids.contains(lid)
            && !holding.contains(lid)
            && !protected(l, layers, &mut HashSet::new())
            && pulled(l["from"].as_f64().unwrap_or(0.)) > 1e-9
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
        // A layer after the clip closes up onto its new end; one inside the
        // clip's time by whole frames.
        let at = layer["from"].as_f64().unwrap_or(0.);
        let delta = if at >= end - 1e-6 {
            tail_delta
        } else {
            -(pulled(at) * fps).round() / fps
        };
        // A layer on a frame lands on one (w261: moved by a sum of seconds,
        // it drifted under a microsecond off the piece it meets); one placed
        // between frames on purpose keeps its offset.
        let frames_at = |t: f64| t * fps;
        let delta = if (frames_at(at) - frames_at(at).round()).abs() < 1e-3 {
            frames_at(at + delta).round() / fps - at
        } else {
            delta
        };
        let lid = layer["id"].as_str().unwrap().to_owned();
        match by_delta.iter_mut().find(|(d, _)| (*d - delta).abs() < 1e-9) {
            Some((_, ids)) => ids.push(lid),
            None => by_delta.push((delta, vec![lid])),
        }
    }
    // Captions and adjustment layers that span the cut close up with it
    // (other spanning layers stay, as a bed or background should): captions
    // retime their cues through the cut, and each such layer loses the time
    // cut inside it. Without this the captions of a silence cut ran out of
    // sync and a full-length grade layer kept the composition showing its
    // old length (w188).
    let through = |t: f64| -> f64 {
        t - spans
            .iter()
            .map(|(a, b)| (t.min(*b) - a).max(0.))
            .sum::<f64>()
    };
    let mut shortened = HashSet::new();
    for layer in next["layers"].as_array_mut().unwrap() {
        let lid = layer["id"].as_str().unwrap_or("").to_owned();
        let kind = layer["type"].as_str().unwrap_or("");
        let start = layer["from"].as_f64().unwrap_or(0.);
        let stop = start + layer["dur"].as_f64().unwrap_or(0.);
        if cut_ids.contains(&lid)
            || !matches!(kind, "captions" | "adjustment")
            || pulled(start) > 1e-9
            || stop <= spans[0].0 + 1e-6
            || protected(layer, layers, &mut HashSet::new())
            || layer["lock"] == true
        {
            continue;
        }
        if kind == "captions"
            && let Some(cues) = layer["d"]["cues"].as_array()
        {
            layer["d"]["cues"] = Value::Array(ripple_cues(cues, &through));
        }
        let end = through(stop).max(start + frame_floor(fps));
        if end < stop - 1e-6 {
            layer["dur"] = json!(end - start);
            shortened.insert(lid);
        }
    }
    let mut scratch = DocumentStore::new_untitled(model(&next));
    let mut run =
        |command: pm_kernel::Command| scratch.execute(command, Origin::Mcp).map_err(Error::kernel);
    if !gone.is_empty() {
        run(LayerCommand::Delete { layer_ids: gone }.into())?;
    }
    for (delta, layer_ids) in by_delta {
        run(TimingCommand::Move { layer_ids, delta }.into())?;
    }
    let realize = |scratch: &DocumentStore| {
        json_value(&pm_model::canonical::realize_project(
            scratch.snapshot().document.to_value().unwrap(),
        ))
    };
    // When what moved (the cut clips and what closes up behind them) ended
    // last, the composition shortens by what was cut, keeping any tail it
    // had after them and never past the end of whatever stayed.
    let frame = 1. / fps;
    let end_of = |l: &Value| l["from"].as_f64().unwrap_or(0.) + l["dur"].as_f64().unwrap_or(0.);
    let in_motion = |l: &Value| {
        l["id"]
            .as_str()
            .is_some_and(|lid| cut_ids.contains(lid) || shortened.contains(lid))
            || moves(l)
            || carried(l)
    };
    let last = |keep: bool| {
        layers
            .iter()
            .filter(|l| in_motion(l) == keep)
            .map(end_of)
            .fold(0., f64::max)
    };
    let moved_last = last(true) >= last(false) - frame + 1e-6;
    let staying: HashSet<&str> = layers
        .iter()
        .filter(|l| !in_motion(l))
        .filter_map(|l| l["id"].as_str())
        .collect();
    let realized = realize(&scratch);
    let ends = |moving: bool| {
        realized["layers"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|l| moving != l["id"].as_str().is_some_and(|id| staying.contains(id)))
            .map(|l| l["from"].as_f64().unwrap_or(0.) + l["dur"].as_f64().unwrap_or(0.))
            .fold(0., f64::max)
    };
    let content_end = ends(true).max(ends(false));
    // Where what moved ends now, plus any tail of a frame or more the
    // composition had after it. Less than a frame is no tail but a clip
    // ended on a whole frame inside a media-length composition: kept, it
    // showed 18 ms of black after every cut (75.085 s at 30 fps).
    let tail = comp_dur - last(true);
    let dur = if moved_last {
        ends(true) + if tail >= frame - 1e-6 { tail } else { 0. }
    } else {
        comp_dur - removed
    }
    .max(content_end);
    let shorter = moved_last && dur < comp_dur - 1e-6 && dur >= frame;
    if shorter {
        let work = p["work"]
            .as_array()
            .and_then(|w| Some((w.first()?.as_f64()?, w.get(1)?.as_f64()?)))
            .map(|(a, b)| (a.min(dur - frame).max(0.), b.min(dur)))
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
    // A composition that ended with its content keeps ending with it.
    let followed = if shorter {
        None
    } else {
        crate::strips::follow_content(p, &mut scratch)?
    };
    let mut next = realize(&scratch);
    // One record per join: a cut that meets an earlier one at its join
    // joins its record (w246).
    let merged = crate::cut_review::merge_joins(&mut next);
    let survivor = |id: &Value| {
        id.as_str()
            .and_then(|id| merged.iter().find(|(gone, _)| gone == id))
            .map_or_else(|| id.clone(), |(_, kept)| json!(kept))
    };
    let ids = |kept: &[Piece]| {
        kept.iter()
            .map(|(p, _, _)| p["id"].clone())
            .collect::<Vec<_>>()
    };
    let mut clip = json!({
        "layerId": if cut_layers[0].1.is_empty() { Value::Null } else { json!(id) },
        "pieceIds": ids(&cut_layers[0].1),
        // The part of a frame dropped at the clip's end is no cut of its own.
        "cut": spans
            .iter()
            .filter(|(a, b)| spans.len() == 1 || *b < end - 1e-6 || b - a >= 1. / fps - 1e-6)
            .map(|(a, b)| [round3(*a), round3(*b)])
            .collect::<Vec<_>>(),
        "removedSeconds": round3(removed),
        "wordsChecked": words.len(),
        "movedOffWords": moved,
        "compositionDuration": round3(followed.unwrap_or(if shorter { dur } else { comp_dur })),
        "cutIds": described.iter().map(|r| survivor(&r["id"])).collect::<Vec<_>>(),
    });
    if !merged.is_empty() {
        clip["merged"] = json!(merged.iter().map(|(gone, kept)| json!({"cut": gone, "into": kept})).collect::<Vec<_>>());
    }
    if let Some((partner, kept)) = cut_layers.get(1) {
        clip["linkedLayerId"] = partner["id"].clone();
        clip["linkedPieceIds"] = json!(ids(kept));
    }
    Ok(Plan {
        body: media::body(p, &next)?,
        clip,
    })
}
fn frame_floor(fps: f64) -> f64 {
    1. / fps.max(1.)
}
/// Caption cues (composition seconds) through a ripple cut: `through` maps a
/// time to where it lands once the cut ranges close up. Words inside a cut
/// go; a cue left with no words, or shorter than 50 ms, goes.
fn ripple_cues(cues: &[Value], through: &dyn Fn(f64) -> f64) -> Vec<Value> {
    let mut out = vec![];
    for cue in cues {
        let (Some(start), Some(end)) = (cue["start"].as_f64(), cue["end"].as_f64()) else {
            out.push(cue.clone());
            continue;
        };
        let mut moved = cue.clone();
        moved["start"] = json!(round3(through(start)));
        moved["end"] = json!(round3(through(end)));
        if let Some(words) = cue["words"].as_array() {
            let kept: Vec<Value> = words
                .iter()
                .filter_map(|w| {
                    let (start, end) = (w["start"].as_f64()?, w["end"].as_f64()?);
                    let (a, b) = (through(start), through(end));
                    let mut w = w.clone();
                    w["start"] = json!(round3(a));
                    w["end"] = json!(round3(b));
                    // A word the cut swallowed whole has no length left.
                    (b - a > 1e-6 || end - start <= 1e-6).then_some(w)
                })
                .collect();
            if !words.is_empty() && kept.is_empty() {
                continue;
            }
            moved["words"] = Value::Array(kept);
        }
        if moved["end"].as_f64().unwrap_or(0.) - moved["start"].as_f64().unwrap_or(0.) < 0.05 {
            continue;
        }
        out.push(moved);
    }
    out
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

    /// w237: an edge the gate put inside a word its cut takes (on a frame,
    /// 20 ms into "So") goes back a frame when that clips nothing kept, so
    /// the piece before never ends in that word (a reel ended on "So").
    #[test]
    fn a_piece_never_ends_inside_a_word_its_cut_takes() {
        let people = (4.70, 4.94);
        let so = (4.98, 5.05);
        let (cut, _) = cut_spans_rounding(&[(5.0, 6.0)], &[], &[so], &[people], 0., 10., 30.).unwrap();
        assert!(cut[0].0 <= so.0 + 1e-6 && cut[0].0 >= people.1 - 1e-6, "{cut:?}");
        // Going back would clip the kept word: the edge stays where it is.
        let (cut, _) = cut_spans_rounding(&[(5.0, 6.0)], &[], &[so], &[(4.70, 4.99)], 0., 10., 30.).unwrap();
        assert_eq!(round3(cut[0].0), 5.0, "{cut:?}");
    }

    /// Ranges under a frame apart merge; overlapping ones merge; a cut ends
    /// exactly where asked and starts on the next whole frame of the piece
    /// before it.
    #[test]
    fn neighbouring_ranges_merge_on_whole_frames() {
        assert_eq!(
            spans(&[(2., 3.), (3.02, 4.), (3.5, 3.9), (7., 7.5)], &[]),
            vec![(2., 4.), (7., 7.5)]
        );
        // 1.01 starts at 1.033; the cut ends at 1.99 exactly, and the clip's
        // last piece keeps its part of a frame (never a 0.01 s cut of its own).
        assert_eq!(spans(&[(1.01, 1.99)], &[]), vec![(1.033, 1.99)]);
        // A one-frame piece before it would flash: it goes with the cut.
        assert_eq!(spans(&[(0.02, 1.)], &[]), vec![(0., 1.)]);
        // A clip that ends between frames: a sliver under a frame left at
        // its end goes with the cut.
        let (cut, _) = cut_spans(&[(9., 9.98)], &[], 0., 9.99, 30.).unwrap();
        assert_eq!(cut, vec![(9., 9.99)]);
        // Under a frame once the piece before it is whole: nothing to cut.
        assert_eq!(spans(&[(5.001, 5.012)], &[]), vec![]);
    }

    /// No flash frames and no slivers: a piece under three frames with
    /// nothing said goes with the cuts either side; one holding a word keeps
    /// three frames (w258: two was a flash); no cut is under two frames; a
    /// frame's part left at the clip's end goes with the last cut.
    #[test]
    fn no_cut_or_kept_piece_is_under_two_frames() {
        // 1.03 s of quiet between two cuts: under two frames, so one cut.
        assert_eq!(spans(&[(1., 2.), (2.04, 3.)], &[]), vec![(1., 3.)]);
        // A short word (25 ms) between two cuts keeps a three-frame piece.
        let (cut, _) = cut_spans(&[(1., 2.)], &[(1.5, 1.525)], 0., 10., 30.).unwrap();
        let cut: Vec<_> = cut
            .into_iter()
            .map(|(a, b)| (round3(a), round3(b)))
            .collect();
        assert_eq!(cut, vec![(1., 1.5), (1.6, 2.)]);
        // Two frames of quiet between two cuts go with them: one cut.
        assert_eq!(spans(&[(1., 2.), (2. + 2. / 30., 3.)], &[]), vec![(1., 3.)]);
        // A cut asked for 1.5 frames is not made.
        assert_eq!(spans(&[(4., 4.05)], &[]), vec![]);
        // 0.02 s left at the end of a 10 s clip goes with the cut.
        assert_eq!(spans(&[(9., 9.98)], &[]), vec![(9., 10.)]);
    }

    /// A 0.10 s pause left between two cuts stays within a frame of 0.10 s
    /// (inward rounding made it up to 0.167 s): every cut ends exactly where
    /// asked and starts less than a frame after, never before, and every
    /// kept piece is whole frames, at any frame rate.
    #[test]
    fn a_leave_target_lands_within_a_frame() {
        for fps in [24., 25., 29.97, 30., 60.] {
            let ranges = [(1.234, 2.517), (2.617, 3.9), (4.05, 6.33)];
            let (cut, _) = cut_spans(&ranges, &[], 0., 10., fps).unwrap();
            for ((a, b), (ra, rb)) in cut.iter().zip(ranges) {
                assert!(*a >= ra - 1e-9 && *a < ra + 1. / fps, "{fps}: {a} for {ra}");
                assert!((b - rb).abs() < 1e-9, "{fps}: {b} for {rb}");
            }
            let mut kept = 0.;
            for (a, b) in &cut {
                let frames = (a - kept) * fps;
                assert!((frames - frames.round()).abs() < 1e-6, "{fps}: piece of {frames} frames");
                kept = *b;
            }
            let leave = cut[1].0 - cut[0].1;
            assert!(leave >= 0.1 - 1e-9 && leave < 0.1 + 1. / fps, "{fps}: leave {leave}");
        }
    }

    /// Words are kept: an edge inside a word moves off it, so a cut keeps
    /// the whole word, never part of it.
    #[test]
    fn a_cut_never_falls_mid_word() {
        let words = [(1.9, 2.3), (3.2, 3.6), (5.0, 5.4)];
        let (cut, moved) = cut_spans(&[(2.0, 3.3), (5.3, 6.)], &words, 0., 10., 30.).unwrap();
        // 2.0 inside 1.9–2.3 goes to 2.3; 3.3 inside 3.2–3.6 to 3.2; 5.3
        // inside 5.0–5.4 to 5.4.
        assert_eq!(moved, 3);
        let cut: Vec<_> = cut
            .into_iter()
            .map(|(a, b)| (round3(a), round3(b)))
            .collect();
        assert_eq!(cut, vec![(2.3, 3.2), (5.4, 6.)]);
    }

    /// A long, badly timed word around a range never makes the cut bigger:
    /// the range shrinks to the quiet around it, or goes.
    #[test]
    fn a_long_word_never_grows_a_cut() {
        // A recogniser's word stretched over a pause: 19.4–22.6 s.
        let words = [(19.4, 22.6), (22.7, 23.)];
        let (cut, moved) = cut_spans(&[(20.9, 21.675)], &words, 0., 30., 30.).unwrap();
        assert_eq!((cut, moved), (vec![], 2));
        let (cut, _) = cut_spans(&[(16.57, 20.9)], &words, 0., 30., 30.).unwrap();
        let cut: Vec<_> = cut.into_iter().map(|(a, b)| (round3(a), round3(b))).collect();
        assert_eq!(cut, vec![(16.6, 19.4)]);
    }

    /// A word inside a range splits it and plays whole: the piece holding
    /// it starts at 0.45 s and runs to the next whole frame, 0.617 s.
    #[test]
    fn frame_alignment_keeps_off_the_word_it_cuts() {
        let (cut, _) = cut_spans(&[(0.3, 0.8)], &[(0.45, 0.6)], 0., 10., 30.).unwrap();
        let cut: Vec<_> = cut
            .into_iter()
            .map(|(a, b)| (round3(a), round3(b)))
            .collect();
        assert_eq!(cut, vec![(0.3, 0.45), (0.617, 0.8)]);
    }

    /// Two words with no frame boundary between them: an edge at their
    /// junction moves to the nearest frame outside both, keeping the words.
    #[test]
    fn frame_alignment_never_lands_inside_a_word() {
        let words = [(0.95, 1.02), (1.02, 1.10)];
        let (cut, _) = cut_spans(&[(1.02, 2.)], &words, 0., 10., 30.).unwrap();
        assert_eq!(round3(cut[0].0), 1.1);
    }

    /// w232: a kept word ends 20 ms before the word the cut takes, with no
    /// frame between: the piece stops on the frame before (12 ms off the
    /// kept word's tail) instead of the one after (35 ms of the cut word).
    #[test]
    fn a_cut_never_starts_a_frame_into_its_own_word() {
        let kept = [(20.5, 21.09)];
        let taken = [(21.11, 21.4)];
        let (cut, _) = cut_spans_taking(&[(21.11, 22.)], &kept, &taken, 0., 30., 30.).unwrap();
        assert_eq!(round3(cut[0].0), 21.1, "{cut:?}");
        // Without the taken words it runs on to the next frame, as before.
        let (cut, _) = cut_spans(&[(21.11, 22.)], &kept, 0., 30., 30.).unwrap();
        assert_eq!(round3(cut[0].0), 21.133, "{cut:?}");
        // A frame earlier would clip more of the kept word: it runs on.
        let (cut, _) = cut_spans_taking(&[(21.11, 22.)], &[(20.5, 21.105)], &[(21.13, 21.4)], 0., 30., 30.).unwrap();
        assert_eq!(round3(cut[0].0), 21.133, "{cut:?}");
    }

    /// w234: the gate's placed edges come with no words to move them (only
    /// to round on): Sol's reel 3 kept "people." (ends 18.48) and cut from
    /// 18.519, 1 ms before the "So" the cut takes (18.52); the next whole
    /// frame (18.525) played 5 ms of it, its midpoint by the reference, so
    /// the piece stops on the frame before, which clips nothing kept.
    #[test]
    fn a_gated_cut_rounds_off_the_word_it_takes() {
        let fps = 29.97;
        let from = 12.018745;
        let (cut, _) = cut_spans_rounding(&[(18.519, 20.087)], &[], &[(18.52, 18.59)], &[(18.24, 18.48)], from, 40., fps).unwrap();
        assert!(cut[0].0 < 18.52, "{cut:?}");
        assert!(cut[0].0 > 18.48, "{cut:?}");
        // No words at all: as before, on to the next whole frame.
        let (cut, _) = cut_spans_rounding(&[(18.519, 20.087)], &[], &[], &[], from, 40., fps).unwrap();
        assert!(cut[0].0 > 18.52, "{cut:?}");
    }

    /// Any ranges, any words: no cut overlaps a word, and every kept piece
    /// but the clip's last is whole frames.
    #[test]
    fn no_cut_ever_takes_part_of_a_word() {
        let mut seed = 0x9e3779b97f4a7c15u64;
        let mut rand = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % 10_000) as f64 / 10_000.
        };
        for _ in 0..500 {
            let mut t = 0.;
            let mut words = vec![];
            while t < 9. {
                t += 0.02 + rand() * 0.4;
                let w = 0.05 + rand() * 0.6;
                words.push((t, (t + w).min(10.)));
                t += w;
            }
            let ranges: Vec<_> = (0..6)
                .map(|_| {
                    let a = rand() * 9.5;
                    (a, (a + 0.01 + rand() * 1.5).min(10.))
                })
                .collect();
            let (cut, _) = cut_spans(&ranges, &words, 0., 10., 30.).unwrap();
            let mut kept = 0.;
            for (a, b) in cut {
                let frames = (a - kept) * 30.;
                assert!((frames - frames.round()).abs() < 1e-6, "piece of {frames} frames");
                kept = b;
                for &(w0, w1) in &words {
                    assert!(!(a < w1 - 1e-3 && b > w0 + 1e-3), "{a}–{b} takes {w0}–{w1}");
                }
            }
        }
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
