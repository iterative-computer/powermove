//! The timeline's integrity, checked around every agent edit (w258).
//!
//! An edit may only break a join or overlap two clips of one media when it
//! places those clips on purpose (a move, a trim that is not a ripple, a
//! sequence, a delete, raw commands naming them). A cut, a ripple trim, a
//! restore, a split or any other edit that closes up behind itself must
//! leave every join it found meeting exactly, and must never start two
//! copies of one recording playing at once. A ripple that left one clip
//! behind (a 1.32 s gap, and 1.36 s of the speech doubled) committed as a
//! success once; this check refuses that edit with what broke, before it is
//! kept.
//!
//! Only what the edit changed is judged: a gap or overlap the composition
//! already had is the person's, and stays.
//!
//! Clips that meet meet exactly (w261): two pieces a fraction of a frame
//! apart (0.2 µs, from times summed in seconds) let a frame fall between
//! them, a black frame in the export. A join the edit leaves under a frame
//! apart but not touching is broken too.
use serde_json::Value;
use std::collections::HashSet;

/// A clip on the programme: a video or audio layer with media, outside any
/// group, in composition seconds.
#[derive(Debug, Clone)]
struct Clip {
    id: String,
    kind: String,
    asset: String,
    from: f64,
    end: f64,
    audible: bool,
    /// The seconds an edge may overlap its neighbour on purpose: a
    /// transition or a blended join.
    overlap_in: f64,
    overlap_out: f64,
}

fn scalar(v: &Value) -> Option<f64> {
    v.as_f64().or_else(|| v["v"].as_f64())
}

fn clips(doc: &Value) -> Vec<Clip> {
    doc["layers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|l| {
            let kind = l["type"].as_str()?;
            if !matches!(kind, "video" | "audio") || l["group"].is_string() {
                return None;
            }
            // A backdrop (a muted copy of a clip playing under it, as the
            // blurred fill behind a fitted shot: w263) is the clip's, not a
            // clip of the programme: it follows its clip after the edit.
            if l["d"]["backdrop"].is_string() {
                return None;
            }
            let asset = l["d"]["asset"].as_str().filter(|a| !a.is_empty())?;
            let from = l["from"].as_f64()?;
            let end = from + l["dur"].as_f64()?;
            let muted = l["d"]["mute"] == true || l["mute"] == true || l["audio"] == false || l["d"]["audioMuted"] == true || l["d"]["muted"] == true;
            let audible = !muted && (kind == "audio" || l["d"]["embeddedAudio"] == true);
            let edge = |transition: &str, keys: [&str; 2]| -> f64 {
                let t = scalar(&l[transition]["dur"]).unwrap_or(0.);
                keys.iter().filter_map(|k| scalar(&l["d"][*k])).fold(t, f64::max)
            };
            Some(Clip {
                id: l["id"].as_str()?.to_owned(),
                kind: kind.to_owned(),
                asset: asset.to_owned(),
                from,
                end,
                audible,
                overlap_in: edge("transitionIn", ["overlapIn", "audioOverlapIn"]),
                overlap_out: edge("transitionOut", ["overlapOut", "audioOverlapOut"]),
            })
        })
        .collect()
}

/// What an edit broke, one line each; empty when it kept the timeline
/// whole. `placed` are the layers the edit set out to place (their joins
/// and overlaps are the edit's purpose); `fps` sets the tolerance (under
/// half a frame is the same time).
/// Times this close (seconds) are one time: float noise in sums of frames.
const SAME_TIME: f64 = 1e-9;

pub fn broken(before: &Value, after: &Value, placed: &HashSet<String>, fps: f64) -> Vec<String> {
    let tol = 0.5 / fps.max(1.) + 1e-4;
    let was = clips(before);
    let now = clips(after);
    let find = |list: &[Clip], id: &str| list.iter().position(|c| c.id == id);
    let r = |t: f64| (t * 1000.).round() / 1000.;
    let mut out = vec![];
    // A clip's start is met when another clip of its kind ends there (or
    // plays across it), or nothing of its kind comes before it.
    let start_met = |list: &[Clip], c: &Clip| {
        list.iter().any(|o| {
            o.id != c.id
                && o.kind == c.kind
                && ((o.end - c.from).abs() <= tol || (o.from < c.from - tol && o.end > c.from + tol))
        }) || !list.iter().any(|o| o.id != c.id && o.kind == c.kind && o.from < c.from - tol)
    };
    let end_met = |list: &[Clip], c: &Clip| {
        list.iter().any(|o| {
            o.id != c.id
                && o.kind == c.kind
                && ((o.from - c.end).abs() <= tol || (o.from < c.end - tol && o.end > c.end + tol))
        }) || !list.iter().any(|o| o.id != c.id && o.kind == c.kind && o.end > c.end + tol)
    };
    // Joins: two clips of one kind where one runs on into the next before
    // the edit, meeting or overlapping it (a frame's overlap left by an
    // earlier edit is still a join).
    let mut reported = HashSet::new();
    for a in &was {
        for b in &was {
            let joined = a.from < b.from - tol && a.end >= b.from - tol && a.end < b.end - tol;
            if a.id == b.id || a.kind != b.kind || !joined {
                continue;
            }
            if placed.contains(&a.id) || placed.contains(&b.id) {
                continue;
            }
            // The join's sides now: a side the edit took away whole leaves
            // its neighbour to meet whatever closes up onto it.
            let (na, nb) = (find(&now, &a.id), find(&now, &b.id));
            if na.is_none() && nb.is_none() {
                continue;
            }
            let gap_after_a = na.is_some_and(|i| !end_met(&now, &now[i]));
            let gap_before_b = nb.is_some_and(|i| !start_met(&now, &now[i]));
            if (gap_after_a || gap_before_b) && reported.insert((a.id.clone(), b.id.clone())) {
                let at = na.map(|i| now[i].end).or(nb.map(|i| now[i].from)).unwrap_or(a.end);
                let next = nb.map(|i| now[i].from);
                out.push(match (na, next) {
                    (Some(_), Some(n)) if n > at + tol => format!(
                        "a {} s gap opened between {} and {} at {} s (they met at {} s before the edit)",
                        r(n - at),
                        a.id,
                        b.id,
                        r(at),
                        r(a.end)
                    ),
                    _ => format!(
                        "the join of {} and {} at {} s no longer meets (now at {} s)",
                        a.id,
                        b.id,
                        r(a.end),
                        r(at)
                    ),
                });
            }
        }
    }
    // Sub-frame gaps: two clips of one kind that end and start within half a
    // frame of each other but don't touch, with nothing of their kind
    // playing between, unless the composition had that gap already.
    let gap_between = |list: &[Clip], a: &Clip, b: &Clip| -> Option<f64> {
        let gap = b.from - a.end;
        let covered = list.iter().any(|o| o.id != a.id && o.id != b.id && o.kind == a.kind && o.from <= a.end && o.end >= b.from);
        (a.kind == b.kind && gap > SAME_TIME && gap <= tol && !covered).then_some(gap)
    };
    for a in &now {
        for b in &now {
            if a.id == b.id || placed.contains(&a.id) || placed.contains(&b.id) {
                continue;
            }
            let Some(gap) = gap_between(&now, a, b) else { continue };
            let had = match (find(&was, &a.id), find(&was, &b.id)) {
                (Some(i), Some(j)) => gap_between(&was, &was[i], &was[j]).is_some_and(|g| (g - gap).abs() <= SAME_TIME),
                _ => false,
            };
            if !had && reported.insert((a.id.clone(), b.id.clone())) {
                out.push(format!(
                    "{} ends {} µs before {} starts at {} s: a frame can fall between them (clips that meet start where the other ends, on the frame)",
                    a.id,
                    (gap * 1e6 * 1000.).round() / 1000.,
                    b.id,
                    r(b.from)
                ));
            }
        }
    }
    // Overlaps: two clips of one recording playing at once that did not
    // before, beyond any transition or blended join their edges declare.
    let overlap = |x: &Clip, y: &Clip| (x.end.min(y.end) - x.from.max(y.from)).max(0.);
    // How far a clip ran into the clip after it (or the one before ran into
    // it) before the edit: an overlap a ripple carries over to the clip that
    // closes up is the composition's own, not the edit's.
    let ran_on = |id: &str, out: bool| -> f64 {
        let Some(c) = find(&was, id).map(|i| &was[i]) else { return 0. };
        was.iter()
            .filter(|o| o.id != c.id && o.kind == c.kind && if out { o.from > c.from } else { o.from < c.from })
            .map(|o| overlap(c, o))
            .fold(0., f64::max)
    };
    let allowed = |x: &Clip, y: &Clip| {
        let (first, second) = if x.from <= y.from { (x, y) } else { (y, x) };
        first
            .overlap_out
            .max(second.overlap_in)
            .max(ran_on(&first.id, true))
            .max(ran_on(&second.id, false))
            + tol
    };
    for (i, x) in now.iter().enumerate() {
        for y in &now[i + 1..] {
            if x.asset != y.asset || placed.contains(&x.id) || placed.contains(&y.id) {
                continue;
            }
            let same_kind = x.kind == y.kind;
            let doubled_sound = x.audible && y.audible;
            if !same_kind && !doubled_sound {
                continue;
            }
            let o = overlap(x, y);
            if o <= allowed(x, y) {
                continue;
            }
            let before = match (find(&was, &x.id), find(&was, &y.id)) {
                (Some(a), Some(b)) => overlap(&was[a], &was[b]),
                _ => 0.,
            };
            if o <= before + tol {
                continue;
            }
            let at = x.from.max(y.from);
            out.push(if doubled_sound {
                format!(
                    "{} and {} now play the same recording at once for {} s from {} s (doubled audio)",
                    x.id,
                    y.id,
                    r(o),
                    r(at)
                )
            } else {
                format!(
                    "{} and {} now overlap by {} s from {} s",
                    x.id,
                    y.id,
                    r(o),
                    r(at)
                )
            });
        }
    }
    out
}

/// Whether an edit can change when a clip plays. The check reads the whole
/// project twice, so an edit that can't (a colour, a keyframe, a new title)
/// goes without it: a script of 400 of them spent most of its time here.
pub fn may_move_clips(tool: &str, args: &Value) -> bool {
    let still = |c: &Value| match c["type"].as_str().unwrap_or("") {
        "set_property" | "replace_keyframes" | "simplify_keyframes" | "set_easing"
        | "set_expression" => c["path"].as_str().is_some_and(|path| {
            path.strip_prefix("c.").is_none_or(|own| {
                ["w", "h", "color", "size", "text", "radius", "tracking", "leading", "points", "stroke", "strokeColor"].contains(&own)
            })
        }),
        "add_layer" => !matches!(c["layerType"].as_str(), Some("video" | "audio") | None),
        "set_layer" => c["patch"].as_object().is_some_and(|patch| {
            patch.keys().all(|key| ["name", "parent", "locked", "visible", "blend", "threeD"].contains(&key.as_str()))
        }),
        "add_effect" | "remove_effect" | "set_effect" | "edit_mask" | "edit_vector" | "reorder_layer"
        | "set_smart_controls" | "set_scene_parameter" | "rename_composition" | "reply_comment"
        | "set_comment_status" | "add_captions" | "edit_captions" | "add_svg" => true,
        _ => false,
    };
    tool != "apply_commands"
        || !args["commands"].as_array().is_some_and(|commands| commands.iter().all(still))
}

/// The layers an agent edit places on purpose: every layer raw commands or
/// a strip edit name or add, and the clip of a move, trim, retime, remove,
/// insert or audio split (with any layer it adds). A cut, restore, split or
/// slip places nothing: it must close up, pieces it makes included.
pub fn placed(tool: &str, args: &Value, before: &Value, after: &Value) -> HashSet<String> {
    let ids: HashSet<String> = before["layers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|l| l["id"].as_str().map(str::to_owned))
        .collect();
    let mut out = HashSet::new();
    let named = |v: &Value, out: &mut HashSet<String>| {
        fn walk(v: &Value, ids: &HashSet<String>, out: &mut HashSet<String>) {
            match v {
                Value::String(s) if ids.contains(s) => {
                    out.insert(s.clone());
                }
                Value::Array(a) => a.iter().for_each(|x| walk(x, ids, out)),
                Value::Object(o) => o.values().for_each(|x| walk(x, ids, out)),
                _ => {}
            }
        }
        walk(v, &ids, out);
    };
    let places = match tool {
        "apply_commands" | "edit_layer_strips" => {
            named(args, &mut out);
            true
        }
        "edit_video" => {
            let op = args["operation"].as_str().unwrap_or("");
            let places = matches!(op, "move" | "trim" | "speed" | "remove" | "separate_audio" | "insert");
            if places {
                named(&args["layerId"], &mut out);
            }
            places
        }
        _ => false,
    };
    if places {
        out.extend(
            after["layers"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|l| l["id"].as_str())
                .filter(|id| !ids.contains(*id))
                .map(str::to_owned),
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn clip(id: &str, from: f64, dur: f64) -> Value {
        json!({"id": id, "type": "video", "from": from, "dur": dur, "d": {"asset": "a", "embeddedAudio": true}})
    }

    #[test]
    fn only_an_edit_that_can_move_a_clip_is_checked() {
        let one = |command: Value| may_move_clips("apply_commands", &json!({ "commands": [command] }));
        assert!(!one(json!({"type":"set_property","target":"a","path":"opacity","value":1})));
        assert!(!one(json!({"type":"add_layer","layerType":"text"})));
        assert!(!one(json!({"type":"set_layer","target":"a","patch":{"name":"A"}})));
        assert!(one(json!({"type":"set_property","target":"a","path":"c.speed","value":2})));
        assert!(one(json!({"type":"set_layer","target":"a","patch":{"from":2}})));
        assert!(one(json!({"type":"add_layer","layerType":"video"})));
        assert!(one(json!({"type":"delete_layers","targets":["a"]})));
        assert!(may_move_clips("edit_video", &json!({"operation":"cut"})));
    }

    #[test]
    fn a_ripple_that_leaves_a_clip_behind_is_a_gap_and_doubled_sound() {
        // The iskander cut: Lb should have closed up onto La.
        // Before Lgb01289's tail cut: it ran a frame into the clip after it.
        let before = json!({"layers": [clip("La", 7.16, 5.76), clip("Lb", 12.88, 3.84), clip("Lc", 16.72, 5.)]});
        let ok = json!({"layers": [clip("La", 7.16, 4.4), clip("Lb", 11.52, 3.84), clip("Lc", 15.36, 5.)]});
        assert!(broken(&before, &ok, &HashSet::new(), 25.).is_empty());
        let bad = json!({"layers": [clip("La", 7.16, 4.4), clip("Lb", 12.88, 3.84), clip("Lc", 15.36, 5.)]});
        let found = broken(&before, &bad, &HashSet::new(), 25.);
        assert!(found.iter().any(|f| f.contains("gap")), "{found:?}");
        assert!(found.iter().any(|f| f.contains("doubled audio")), "{found:?}");
    }

    #[test]
    fn a_placed_clip_may_open_a_gap_and_old_gaps_stay() {
        let before = json!({"layers": [clip("La", 0., 2.), clip("Lb", 2., 2.), clip("Lc", 5., 2.)]});
        let moved = json!({"layers": [clip("La", 0., 2.), clip("Lb", 2.5, 2.), clip("Lc", 5., 2.)]});
        let placed: HashSet<String> = ["Lb".to_owned()].into();
        assert!(broken(&before, &moved, &placed, 30.).is_empty());
        assert!(!broken(&before, &moved, &HashSet::new(), 30.).is_empty());
    }

    #[test]
    fn a_sub_frame_gap_the_edit_leaves_is_broken_and_an_old_one_stays() {
        // The ayers pieces: 2e-7 s apart after a ripple.
        let before = json!({"layers": [clip("La", 0., 26.62662662662663), clip("Lb", 26.62662662662663, 2.)]});
        let drift = json!({"layers": [clip("La", 0., 26.62662662662663), clip("Lb", 26.62662682749416, 2.)]});
        let found = broken(&before, &drift, &HashSet::new(), 29.97);
        assert!(found.iter().any(|f| f.contains("µs before Lb")), "{found:?}");
        assert!(broken(&drift, &drift, &HashSet::new(), 29.97).is_empty());
        // Frames summed in seconds meet within float noise: not a gap.
        let exact = json!({"layers": [clip("La", 0., 1001. / 30000. * 798.), clip("Lb", 798. * 1001. / 30000. + 1e-13, 2.)]});
        assert!(broken(&before, &exact, &HashSet::new(), 29.97).is_empty());
    }

    #[test]
    fn a_backdrop_under_its_clip_is_not_a_programme_clip() {
        // A restore lengthens Lb and moves Lc on; Lb's blurred fill follows
        // only after the edit (w263: refused as an overlap with Lc).
        let fill = |from: f64, dur: f64| json!({"id": "Lf", "type": "video", "from": from, "dur": dur, "d": {"asset": "a", "backdrop": "Lb"}});
        let before = json!({"layers": [clip("La", 0., 2.), clip("Lb", 2., 2.), fill(2., 2.), clip("Lc", 4., 2.)]});
        let after = json!({"layers": [clip("La", 0., 2.), clip("Lb", 2., 3.), fill(2., 4.), clip("Lc", 5., 2.)]});
        assert!(broken(&before, &after, &HashSet::new(), 30.).is_empty());
        let unmarked = |v: &Value| json!({"layers": v["layers"].as_array().unwrap().iter().map(|l| { let mut l = l.clone(); l["d"].as_object_mut().unwrap().remove("backdrop"); l }).collect::<Vec<_>>()});
        assert!(!broken(&unmarked(&before), &unmarked(&after), &HashSet::new(), 30.).is_empty());
    }

    #[test]
    fn a_middle_cut_and_a_whole_clip_cut_keep_every_join() {
        let before = json!({"layers": [clip("La", 0., 4.), clip("Lb", 4., 2.), clip("Lc", 6., 2.)]});
        // La cut 1–2 into La and a new piece; Lb taken whole.
        let after = json!({"layers": [clip("La", 0., 1.), clip("Lp", 1., 2.), clip("Lc", 3., 2.)]});
        assert!(broken(&before, &after, &HashSet::new(), 30.).is_empty());
    }
}
