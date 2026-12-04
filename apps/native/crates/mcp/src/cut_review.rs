//! Cut records. Every range a cut removes is written on the piece beside its
//! join (`cuts` on the layer), so a person can review it, keep it or put it
//! back on its own, and an agent can read and revise it.
//!
//! A record: `id`, `kind` (pause, filler, retake, aside, other), `reason`
//! (one line in the agent's words), `words` (what was said in it, "" for a
//! pause), `check` (null, "unsure" or "creative": the agent wants a person to
//! look), `edge` ("in": the removed source sat just before the piece's source
//! In; "out": just after its source Out), `source` ([start, end] media
//! seconds removed), `length` (composition seconds removed), `at` (ms when
//! cut) and `state` (null, or "kept" once a person kept it). A restored cut's
//! record goes with the restore; Undo brings both back.
use crate::{Error, Result, json_value, media, model};
use pm_kernel::{
    CompCommand, DocumentStore, LayerCommand, Origin, TimingCommand, commands::comps::CompPatch,
};
use serde_json::{Value, json};
use std::collections::HashSet;

pub const KINDS: [&str; 5] = ["pause", "filler", "retake", "aside", "other"];
pub const CHECKS: [&str; 2] = ["unsure", "creative"];
const EPS: f64 = 1e-6;
/// Source times agree within a millisecond (records are rounded to µs).
const SAME: f64 = 1e-3;

fn round6(v: f64) -> f64 {
    (v * 1e6).round() / 1e6
}
fn num(v: &Value, fallback: f64) -> f64 {
    let v = if v.get("kf").is_some() { &v["v"] } else { v };
    v.as_f64().unwrap_or(fallback)
}
fn rate_of(l: &Value) -> f64 {
    if l["type"] == "video" {
        num(&l["d"]["speed"], 1.)
    } else {
        1.
    }
}
fn trim_of(l: &Value) -> f64 {
    num(&l["d"]["trim"], 0.)
}
fn from_of(l: &Value) -> f64 {
    l["from"].as_f64().unwrap_or(0.)
}
fn end_of(l: &Value) -> f64 {
    from_of(l) + l["dur"].as_f64().unwrap_or(0.)
}
fn records(l: &Value) -> impl Iterator<Item = &Value> {
    l["cuts"].as_array().into_iter().flatten()
}

/// What the agent said about each requested range: `notes[i]` describes
/// `ranges[i]`. Checked before anything is cut.
struct Note {
    range: (f64, f64),
    kind: Option<String>,
    reason: String,
    check: Option<String>,
    words: Option<String>,
    /// A person's own cut (the Transcript panel): nothing to review.
    kept: bool,
    /// Cut exactly where asked, words or not.
    exact: bool,
    /// What one range removes when it holds pieces of several kinds (a
    /// tighten join that takes an aside, a retake and a filler at once):
    /// each with its own kind, reason and words.
    parts: Vec<Value>,
    /// The id of the cut this range re-makes (pm.cuts.adjust): a cut keeps
    /// its id for life, and when it was first made (`at`).
    id: Option<String>,
    made: Option<u64>,
    /// The ids a merged cut took in (one record per join): kept when
    /// pm.cuts.adjust re-makes it.
    merged: Vec<Value>,
}
fn notes(a: &Value) -> Result<Vec<Note>> {
    let ranges = a["ranges"].as_array().cloned().unwrap_or_default();
    let notes = a["notes"].as_array().cloned().unwrap_or_default();
    if !notes.is_empty() && notes.len() != ranges.len() {
        return Err(Error::invalid(
            "notes describe the ranges one for one: give as many notes as ranges.",
        ));
    }
    let mut out = vec![];
    for (i, r) in ranges.iter().enumerate() {
        let Some(r) = r.as_array() else { continue };
        let Some(at) = r.len().checked_sub(2) else {
            continue;
        };
        let (Some(s), Some(e)) = (r[at].as_f64(), r[at + 1].as_f64()) else {
            continue;
        };
        let n = notes.get(i).cloned().unwrap_or(Value::Null);
        let kind = n["kind"].as_str().map(str::to_owned);
        if let Some(k) = &kind
            && !KINDS.contains(&k.as_str())
        {
            return Err(Error::invalid(format!(
                "A cut's kind is one of {}; got \"{k}\".",
                KINDS.join(", ")
            )));
        }
        let check = match &n["check"] {
            Value::Null => None,
            Value::Bool(false) => None,
            Value::Bool(true) => Some("unsure".to_owned()),
            Value::String(c) if CHECKS.contains(&c.as_str()) => Some(c.clone()),
            other => {
                return Err(Error::invalid(format!(
                    "A cut's check is \"unsure\" or \"creative\"; got {other}."
                )));
            }
        };
        let reason = n["reason"].as_str().unwrap_or("").trim().to_owned();
        if reason.chars().count() > 300 {
            return Err(Error::invalid(
                "A cut's reason is one line (300 characters at most).",
            ));
        }
        out.push(Note {
            range: (s, e),
            kind,
            reason,
            check,
            words: n["words"].as_str().map(|w| w.trim().to_owned()),
            kept: n["kept"] == true,
            exact: n["exact"] == true,
            parts: n["parts"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|p| p["kind"].as_str().is_some_and(|k| KINDS.contains(&k)))
                .map(|p| {
                    json!({"kind": p["kind"], "reason": p["reason"].as_str().unwrap_or("").trim(),
                        "words": p["words"].as_str().unwrap_or("").trim(),
                        "check": if p["check"].is_string() { p["check"].clone() } else { Value::Null }})
                })
                .collect(),
            id: n["id"].as_str().filter(|id| id.starts_with("cut") && id.len() <= 64).map(str::to_owned),
            made: n["cutAt"].as_u64(),
            merged: n["merged"].as_array().into_iter().flatten().filter(|x| x.is_string()).cloned().collect(),
        });
    }
    Ok(out)
}
/// The ranges whose note says they take their words (a filler, restart,
/// aside or other described cut, not a pause): words said inside them are
/// what they remove, so they no longer keep the cut's edges off them.
pub(crate) fn taking(a: &Value) -> Vec<(f64, f64)> {
    notes(a)
        .unwrap_or_default()
        .into_iter()
        .filter(|n| n.exact || n.kind.as_deref().is_some_and(|k| k != "pause"))
        .map(|n| n.range)
        .collect()
}
/// The notes for `ranges` that replace the call's own (the cut gate moves
/// edges onto quiet and holds some ranges back): each new range takes the
/// note of the requested range it overlaps most, with the words heard in it
/// when the note named none. `None` when the call carried no notes.
pub fn realign(a: &Value, ranges: &Value) -> Option<Value> {
    let notes = a["notes"].as_array()?;
    let asked = a["ranges"].as_array()?;
    let span = |r: &Value| -> Option<(f64, f64)> {
        let r = r.as_array()?;
        let at = r.len().checked_sub(2)?;
        Some((r[at].as_f64()?, r[at + 1].as_f64()?))
    };
    let out = ranges
        .as_array()?
        .iter()
        .map(|r| {
            let Some((s, e)) = span(r) else {
                return json!({});
            };
            let best = asked
                .iter()
                .enumerate()
                .filter_map(|(i, q)| Some((i, span(q)?)))
                .map(|(i, (qs, qe))| (i, qe.min(e) - qs.max(s)))
                .max_by(|x, y| x.1.total_cmp(&y.1))
                .filter(|(_, overlap)| *overlap > -0.2)
                .map(|(i, _)| i);
            let mut note = best.and_then(|i| notes.get(i).cloned()).unwrap_or(json!({}));
            if note.is_object() && note.get("words").is_none() {
                let words = heard(a, (s, e));
                if !words.is_empty() {
                    note["words"] = json!(words);
                }
            }
            note
        })
        .collect();
    Some(Value::Array(out))
}
/// The transcript words (`[text, start, end]`, composition seconds) whose
/// middle falls inside `[a, b]`.
fn heard(a: &Value, span: (f64, f64)) -> String {
    a["words"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|w| {
            let w = w.as_array()?;
            let text = w.first()?.as_str()?;
            let mid = (w.get(1)?.as_f64()? + w.get(2)?.as_f64()?) / 2.;
            (mid > span.0 && mid < span.1).then(|| text.trim().to_owned())
        })
        .filter(|t| !t.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// One record per removed span, from the notes of the ranges it came from.
pub(crate) fn describe_spans(a: &Value, spans: &[(f64, f64)], frame: f64, now: u64) -> Result<Vec<Value>> {
    let notes = notes(a)?;
    // A kept id goes on one span only (the first that takes its range).
    let mut taken_ids: HashSet<String> = HashSet::new();
    Ok(spans
        .iter()
        .map(|&(sa, sb)| {
            let mine: Vec<&Note> = notes
                .iter()
                .filter(|n| n.range.1.min(sb) - n.range.0.max(sa) > -frame)
                .collect();
            let kind = mine
                .iter()
                .find_map(|n| n.kind.clone())
                .unwrap_or_else(|| "other".into());
            let mut reasons: Vec<&str> = vec![];
            for n in &mine {
                if !n.reason.is_empty() && !reasons.contains(&n.reason.as_str()) {
                    reasons.push(&n.reason);
                }
            }
            let given: Vec<&str> = mine.iter().filter_map(|n| n.words.as_deref()).collect();
            let words = if given.is_empty() {
                heard(a, (sa, sb))
            } else {
                given.join(" ")
            };
            // Ranges joined into one span keep their own kinds and reasons.
            let parts: Vec<Value> = mine
                .iter()
                .flat_map(|n| {
                    if n.parts.is_empty() {
                        vec![json!({"kind": n.kind.clone().unwrap_or_else(|| "other".into()),
                            "reason": n.reason, "words": n.words.clone().unwrap_or_default(), "check": n.check})]
                    } else {
                        n.parts.clone()
                    }
                })
                .collect();
            let mixed = parts.len() > 1;
            let reason = if mixed && parts.iter().any(|p| p["kind"] != parts[0]["kind"]) {
                parts
                    .iter()
                    .map(|p| format!("{}: {}", p["kind"].as_str().unwrap_or(""), p["reason"].as_str().unwrap_or("")))
                    .collect::<Vec<_>>()
                    .join("; ")
            } else {
                reasons.join("; ")
            };
            let kept_id = mine
                .iter()
                .find_map(|n| n.id.clone().filter(|id| !taken_ids.contains(id)));
            let made = mine.iter().find_map(|n| n.made);
            if let Some(id) = &kept_id {
                taken_ids.insert(id.clone());
            }
            let mut record = json!({
                "id": kept_id.unwrap_or_else(|| pm_kernel::new_id("cut")),
                "kind": kind,
                "reason": reason,
                "words": words,
                "check": mine.iter().find_map(|n| n.check.clone()),
                "length": round6(sb - sa),
                "at": made.unwrap_or(now),
                "state": if mine.iter().any(|n| n.kept) { json!("kept") } else { Value::Null },
            });
            if mixed {
                record["parts"] = json!(parts);
            }
            let aliases: Vec<&Value> = mine.iter().flat_map(|n| n.merged.iter()).filter(|x| **x != record["id"]).collect();
            if !aliases.is_empty() {
                record["merged"] = json!(aliases);
            }
            record
        })
        .collect())
}

/// Writes the records of a cut onto its pieces. `clip` is the layer as it
/// was; `pieces` are its kept pieces with the composition time each played
/// before the ripple. A record goes on the piece just after its span (edge
/// "in") or, when the span ran to the clip's end, the piece before it
/// ("out"). The clip's earlier records stay at their joins: "in" ones with
/// the first piece, "out" ones with the last.
pub(crate) fn place(
    clip: &Value,
    pieces: &mut [(Value, f64, f64)],
    spans: &[(f64, f64)],
    described: &[Value],
) {
    let (rate, trim, from) = (rate_of(clip), trim_of(clip), from_of(clip));
    let old: Vec<Value> = records(clip).cloned().collect();
    for (piece, _, _) in pieces.iter_mut() {
        if let Some(o) = piece.as_object_mut() {
            o.remove("cuts");
        }
    }
    let add = |piece: &mut Value, record: Value| {
        if !piece["cuts"].is_array() {
            piece["cuts"] = json!([]);
        }
        piece["cuts"].as_array_mut().unwrap().push(record);
    };
    if let Some(first) = pieces.first_mut() {
        for r in old.iter().filter(|r| r["edge"] == "in") {
            add(&mut first.0, r.clone());
        }
    }
    if let Some(last) = pieces.last_mut() {
        for r in old.iter().filter(|r| r["edge"] != "in") {
            add(&mut last.0, r.clone());
        }
    }
    for (&(sa, sb), record) in spans.iter().zip(described) {
        let source = json!([round6(trim + (sa - from) * rate), round6(trim + (sb - from) * rate)]);
        let mut record = record.clone();
        record["source"] = source;
        if let Some(piece) = pieces.iter_mut().find(|(_, start, _)| (start - sb).abs() < EPS) {
            record["edge"] = json!("in");
            add(&mut piece.0, record);
        } else if let Some(piece) = pieces.iter_mut().find(|(_, _, stop)| (stop - sa).abs() < EPS)
        {
            record["edge"] = json!("out");
            add(&mut piece.0, record);
        }
    }
    for (piece, _, _) in pieces.iter_mut() {
        if piece["cuts"].as_array().is_some_and(|c| c.is_empty())
            && let Some(o) = piece.as_object_mut()
        {
            o.remove("cuts");
        }
    }
}

/// Every cut in the composition `p` (realized), in time order: the record,
/// where its join sits now (`time`), the layer and media that hold it.
/// A linked pair holds each record twice; the video's copy is listed.
pub fn list(p: &Value) -> Vec<Value> {
    let mut out: Vec<Value> = vec![];
    let mut seen = HashSet::new();
    let mut layers: Vec<&Value> = p["layers"].as_array().into_iter().flatten().collect();
    layers.sort_by_key(|l| l["type"] != "video");
    // A copy on a piece away from its join (an old split's) is listed only
    // when no piece at the join holds it.
    let mut ordered: Vec<(&Value, &Value)> = vec![];
    for l in layers.iter().copied() {
        for r in records(l) {
            ordered.push((l, r));
        }
    }
    ordered.sort_by_key(|(l, r)| (l["type"] != "video", !at_its_join(p, l, r)));
    for (l, r) in ordered {
        {
            let Some(id) = r["id"].as_str() else { continue };
            if !seen.insert(id.to_owned()) {
                continue;
            }
            let mut r = r.clone();
            let time = if r["edge"] == "in" { from_of(l) } else { end_of(l) };
            r["time"] = json!(round6(time));
            // The media the join leaves out now, read from the pieces either
            // side (a trim or slip since the cut moves it with them).
            if let Some((s0, s1)) = join_source(p, l, r["edge"] == "in")
                && s1 > s0 + EPS
            {
                r["source"] = json!([round6(s0), round6(s1)]);
                r["length"] = json!(round6((s1 - s0) / rate_of(l)));
            }
            // The two pieces the cut joins (restore puts the media back between them).
            let other = neighbour(p, l, r["edge"] == "in").map(|n| n["id"].clone());
            r["joins"] = if r["edge"] == "in" {
                json!({"out": other, "in": l["id"]})
            } else {
                json!({"out": l["id"], "in": other})
            };
            r["layerId"] = l["id"].clone();
            r["layerName"] = l["name"].clone();
            r["mediaId"] = l["d"]["asset"].clone();
            out.push(r);
        }
    }
    out.sort_by(|a, b| {
        a["time"]
            .as_f64()
            .unwrap_or(0.)
            .total_cmp(&b["time"].as_f64().unwrap_or(0.))
    });
    out
}

/// `edit_video` hold: keeps the cuts a tighten or reel held (the gate or
/// listening wouldn't place them) in the project, on the clip `layerId`,
/// until one is settled or dismissed (w233: they lived only in the call's
/// return, and agents trimming it to fit lost them). Each item names its
/// media range (`source`, seconds) and kind; one already held for the same
/// media, kind and range is replaced and keeps its id.
pub(crate) fn hold(p: &Value, a: &Value, now: u64) -> Result<(Value, Value)> {
    let layer = a["layerId"].as_str().ok_or_else(|| Error::invalid("hold needs layerId."))?;
    let items = a["items"].as_array().filter(|v| !v.is_empty()).ok_or_else(|| Error::invalid("hold needs items."))?;
    let mut next = p.clone();
    let asset = next["layers"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|l| l["id"] == layer)
        .map(|l| l["d"]["asset"].clone())
        .ok_or_else(|| Error::invalid("No such clip to hold cuts on."))?;
    let same = |h: &Value, x: &Value| {
        h["kind"] == x["kind"]
            && (0..2).all(|k| (h["source"][k].as_f64().unwrap_or(f64::NAN) - x["source"][k].as_f64().unwrap_or(f64::NAN)).abs() < 1e-3)
    };
    let mut ids = vec![];
    for (k, item) in items.iter().enumerate() {
        let (Some(a0), Some(b0)) = (item["source"][0].as_f64(), item["source"][1].as_f64()) else {
            return Err(Error::invalid("Each held item needs source [start, end] in media seconds."));
        };
        if b0 < a0 {
            return Err(Error::invalid("A held item's source ends before it starts."));
        }
        // The same item held before (on any piece of this media) keeps its id.
        let mut id = None;
        for l in next["layers"].as_array_mut().into_iter().flatten().filter(|l| l["d"]["asset"] == asset) {
            if let Some(list) = l["held"].as_array_mut() {
                if let Some(old) = list.iter().find(|h| same(h, item)) {
                    id = old["id"].as_str().map(str::to_owned);
                }
                list.retain(|h| !same(h, item));
            }
        }
        let id = id.unwrap_or_else(|| format!("held_{now:x}_{k}"));
        let mut item = item.clone();
        item["id"] = json!(id);
        item["heldAt"] = json!(now);
        let l = next["layers"]
            .as_array_mut()
            .into_iter()
            .flatten()
            .find(|l| l["id"] == layer)
            .expect("found above");
        if !l["held"].is_array() {
            l["held"] = json!([]);
        }
        l["held"].as_array_mut().expect("array").push(item);
        ids.push(json!(id));
    }
    Ok((next, json!({"held": ids})))
}

/// `edit_video` assign_speaker: who says the words of `assetId` in
/// `assign.start`–`assign.end` (media seconds), kept on the media and
/// applied to its dialogue read (w233: the speaker read wrong where voices
/// overlap). A later assignment over the same stretch replaces it.
pub(crate) fn assign_speaker(p: &Value, a: &Value) -> Result<(Value, Value)> {
    let asset = a["assetId"].as_str().ok_or_else(|| Error::invalid("assign_speaker needs assetId."))?;
    let x = &a["assign"];
    let (Some(start), Some(end), Some(speaker)) = (x["start"].as_f64(), x["end"].as_f64(), x["speaker"].as_u64()) else {
        return Err(Error::invalid("assign_speaker needs assign {start, end, speaker}."));
    };
    if end < start || speaker > 7 {
        return Err(Error::invalid("assign_speaker: start ≤ end (media seconds) and a speaker 0–7."));
    }
    let mut next = p.clone();
    let record = next["assets"]
        .get_mut(asset)
        .filter(|r| r.is_object())
        .ok_or_else(|| Error::invalid("No such media in this project."))?;
    if !record["speakers"].is_array() {
        record["speakers"] = json!([]);
    }
    let list = record["speakers"].as_array_mut().expect("array");
    list.retain(|r| !(r["start"].as_f64().is_some_and(|s| s >= start - 1e-3) && r["end"].as_f64().is_some_and(|e| e <= end + 1e-3)));
    list.push(json!({"start": round6(start), "end": round6(end), "speaker": speaker, "text": x["text"]}));
    let n = list.len();
    Ok((next, json!({"assigned": n})))
}

/// `edit_video` settle_held: takes the held items `heldIds` out of the
/// project: settled (a cut made from one of its options) or dismissed (the
/// agent leaves it as it plays).
pub(crate) fn settle_held(p: &Value, a: &Value) -> Result<(Value, Value)> {
    let ids: HashSet<&str> = a["heldIds"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    if ids.is_empty() {
        return Err(Error::invalid("settle_held needs heldIds, from pm.cuts.held()."));
    }
    let mut next = p.clone();
    let mut gone = HashSet::new();
    for l in next["layers"].as_array_mut().into_iter().flatten() {
        if let Some(list) = l["held"].as_array_mut() {
            list.retain(|h| {
                let hit = h["id"].as_str().is_some_and(|id| ids.contains(id));
                if hit {
                    gone.insert(h["id"].as_str().unwrap_or("").to_owned());
                }
                !hit
            });
        }
    }
    if gone.is_empty() {
        return Err(Error::invalid("None of these held cuts are in this composition (settled already?)."));
    }
    let mut gone: Vec<String> = gone.into_iter().collect();
    gone.sort();
    Ok((next, json!({"settled": gone})))
}

/// Every held cut in the composition, once each, in media order, with where
/// its range plays now (`at`, composition seconds; null when no piece plays
/// it) and the clip playing it. One a recorded cut now removes (most of its
/// range gone) is settled and left out.
pub fn list_held(p: &Value) -> Vec<Value> {
    let layers: Vec<&Value> = p["layers"].as_array().into_iter().flatten().collect();
    let cut = list(p);
    let mut seen = HashSet::new();
    let mut out = vec![];
    for l in &layers {
        for h in l["held"].as_array().into_iter().flatten() {
            let Some(id) = h["id"].as_str() else { continue };
            if !seen.insert(id.to_owned()) {
                continue;
            }
            let (Some(a0), Some(b0)) = (h["source"][0].as_f64(), h["source"][1].as_f64()) else { continue };
            let asset = &l["d"]["asset"];
            let removed: f64 = cut
                .iter()
                .filter(|c| &c["mediaId"] == asset)
                .filter_map(|c| Some((c["source"][0].as_f64()?, c["source"][1].as_f64()?)))
                .map(|(x, y)| (y.min(b0) - x.max(a0)).max(0.))
                .sum();
            if b0 > a0 && removed >= 0.5 * (b0 - a0) {
                continue;
            }
            let host = layers.iter().find(|x| {
                &x["d"]["asset"] == asset && {
                    let t = trim_of(x);
                    t <= a0 + EPS && t + x["dur"].as_f64().unwrap_or(0.) * rate_of(x) >= a0 - EPS
                }
            });
            let mut h = h.clone();
            h["mediaId"] = asset.clone();
            h["clip"] = host.map_or(Value::Null, |x| x["id"].clone());
            h["at"] = host.map_or(Value::Null, |x| json!(round6(from_of(x) + (a0 - trim_of(x)) / rate_of(x))));
            out.push(h);
        }
    }
    out.sort_by(|a, b| {
        (a["mediaId"].as_str(), a["source"][0].as_f64().unwrap_or(0.))
            .partial_cmp(&(b["mediaId"].as_str(), b["source"][0].as_f64().unwrap_or(0.)))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    out
}

/// The source seconds a join leaves out: from the end of the piece of the
/// same media that ends where `l` begins (edge in) to `l`'s first frame, or
/// from `l`'s last frame to the start of the piece that begins where it ends
/// (edge out). None without such a neighbour.
fn join_source(p: &Value, l: &Value, edge_in: bool) -> Option<(f64, f64)> {
    let rate = rate_of(l);
    let n = neighbour(p, l, edge_in)?;
    if edge_in {
        Some((
            trim_of(n) + n["dur"].as_f64().unwrap_or(0.) * rate_of(n),
            trim_of(l),
        ))
    } else {
        Some((
            trim_of(l) + l["dur"].as_f64().unwrap_or(0.) * rate,
            trim_of(n),
        ))
    }
}
/// The piece of the same media on the other side of `l`'s join: the one
/// that ends where `l` begins (edge in) or begins where it ends (edge out).
fn neighbour<'a>(p: &'a Value, l: &Value, edge_in: bool) -> Option<&'a Value> {
    let fps = p["fps"].as_f64().filter(|f| *f > 0.).unwrap_or(30.);
    let half = 0.5 / fps;
    let same = |n: &&Value| {
        n["id"] != l["id"] && n["type"] == l["type"] && n["d"]["asset"] == l["d"]["asset"]
    };
    let layers = p["layers"].as_array()?;
    if edge_in {
        let at = from_of(l);
        layers.iter().filter(same).find(|n| (end_of(n) - at).abs() <= half)
    } else {
        let at = end_of(l);
        layers.iter().filter(same).find(|n| (from_of(n) - at).abs() <= half)
    }
}

/// The id a cut goes by now: `id` itself, or the cut it was merged into
/// (cuts that met at one join became one record; its `merged` names the
/// ids it took in, so an agent holding either still reaches it).
pub(crate) fn resolve_id(p: &Value, id: &str) -> String {
    p["layers"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(records)
        .find(|r| {
            r["merged"]
                .as_array()
                .is_some_and(|m| m.iter().any(|x| x == id))
                && r["id"] != id
        })
        .and_then(|r| r["id"].as_str())
        .unwrap_or(id)
        .to_owned()
}

/// One record per join (w246): cuts that meet at one join (a pause cut
/// beside a filler cut applied later, or a cut that took more of the media
/// a join already left out) become one record whose `source` is everything
/// the join leaves out, with each cut's kind, reason and words in `parts`
/// and their ids in `merged`. The earliest cut's id is kept. Restore, keep
/// and adjust then act on the whole join, never on half of it. Returns
/// each merged-away id with the id that took it in.
pub(crate) fn merge_joins(p: &mut Value) -> Vec<(String, String)> {
    let mut out = vec![];
    let Some(layers) = p["layers"].as_array() else {
        return out;
    };
    // The records at one join: (holder index, records as (layer index,
    // record), edge).
    type Group<'a> = (usize, Vec<(usize, Value)>, &'a str);
    let mut groups: Vec<Group> = vec![];
    for (i, l) in layers.iter().enumerate() {
        if !matches!(l["type"].as_str(), Some("video" | "audio")) {
            continue;
        }
        let mut at_in: Vec<(usize, Value)> = records(l)
            .filter(|r| r["edge"] == "in")
            .map(|r| (i, r.clone()))
            .collect();
        let before = neighbour(p, l, true);
        if let Some(n) = before {
            let j = layers.iter().position(|x| x["id"] == n["id"]).unwrap_or(i);
            at_in.extend(records(n).filter(|r| r["edge"] != "in").map(|r| (j, r.clone())));
        }
        if at_in.len() > 1 {
            groups.push((i, at_in, "in"));
        }
        if neighbour(p, l, false).is_none() {
            let at_out: Vec<(usize, Value)> = records(l)
                .filter(|r| r["edge"] != "in")
                .map(|r| (i, r.clone()))
                .collect();
            if at_out.len() > 1 {
                groups.push((i, at_out, "out"));
            }
        }
    }
    if groups.is_empty() {
        return out;
    }
    // (holder index, merged record, (layer index, id) of each record it replaces)
    type Write = (usize, Value, Vec<(usize, String)>);
    let mut writes: Vec<Write> = vec![];
    for (holder, mut group, edge) in groups {
        let l = &layers[holder];
        group.sort_by(|(_, a), (_, b)| {
            let key = |r: &Value| (r["at"].as_f64().unwrap_or(f64::INFINITY), r["source"][0].as_f64().unwrap_or(0.));
            let (ka, kb) = (key(a), key(b));
            ka.0.total_cmp(&kb.0).then(ka.1.total_cmp(&kb.1))
        });
        let span = |r: &Value| (r["source"][0].as_f64().unwrap_or(f64::NAN), r["source"][1].as_f64().unwrap_or(f64::NAN));
        let (lo, hi) = group
            .iter()
            .map(|(_, r)| span(r))
            .filter(|(a, b)| a.is_finite() && b.is_finite())
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), (a, b)| (lo.min(a), hi.max(b)));
        let source = join_source(p, l, edge == "in")
            .filter(|(a, b)| b > a)
            .or_else(|| (hi > lo).then_some((lo, hi)));
        let Some((sa, sb)) = source else { continue };
        let first = &group[0].1;
        let mut parts: Vec<Value> = vec![];
        let mut by_source: Vec<&Value> = group.iter().map(|(_, r)| r).collect();
        by_source.sort_by(|a, b| span(a).0.total_cmp(&span(b).0));
        for r in &by_source {
            match r["parts"].as_array().filter(|x| !x.is_empty()) {
                Some(own) => parts.extend(own.iter().cloned()),
                None => parts.push(json!({"kind": r["kind"], "reason": r["reason"], "words": r["words"], "check": r["check"]})),
            }
        }
        let kind = parts
            .iter()
            .filter_map(|x| x["kind"].as_str())
            .find(|k| *k != "pause")
            .unwrap_or("pause");
        let words = by_source
            .iter()
            .filter_map(|r| r["words"].as_str().map(str::trim).filter(|w| !w.is_empty()))
            .collect::<Vec<_>>()
            .join(" ");
        let reason = parts
            .iter()
            .map(|x| format!("{}: {}", x["kind"].as_str().unwrap_or(""), x["reason"].as_str().unwrap_or("")))
            .collect::<Vec<_>>()
            .join("; ");
        let mut merged: Vec<Value> = vec![];
        for (_, r) in &group {
            for id in std::iter::once(&r["id"]).chain(r["merged"].as_array().into_iter().flatten()) {
                if id.is_string() && *id != first["id"] && !merged.contains(id) {
                    merged.push(id.clone());
                }
            }
        }
        let mut record = first.clone();
        let rate = rate_of(l);
        record["kind"] = json!(kind);
        record["reason"] = json!(reason.chars().take(600).collect::<String>());
        record["words"] = json!(words);
        record["check"] = group.iter().find_map(|(_, r)| r["check"].as_str().map(|c| json!(c))).unwrap_or(Value::Null);
        record["state"] = if group.iter().all(|(_, r)| r["state"] == "kept") { json!("kept") } else { Value::Null };
        record["source"] = json!([round6(sa), round6(sb)]);
        record["length"] = json!(round6((sb - sa) / rate.max(1e-9)));
        record["edge"] = json!(edge);
        record["parts"] = json!(parts);
        record["merged"] = json!(merged);
        // The join's crossfade, if any cut at it had one.
        if record["tight"].is_null()
            && let Some(t) = group.iter().find_map(|(_, r)| r["tight"].is_object().then(|| r["tight"].clone()))
        {
            record["tight"] = t;
        }
        let first_id = first["id"].as_str().unwrap_or("").to_owned();
        for id in merged.iter().filter_map(Value::as_str) {
            out.push((id.to_owned(), first_id.clone()));
        }
        let drop: Vec<(usize, String)> = group
            .iter()
            .filter_map(|(j, r)| Some((*j, r["id"].as_str()?.to_owned())))
            .collect();
        writes.push((holder, record, drop));
    }
    let list = p["layers"].as_array_mut().expect("layers");
    for (holder, record, drop) in writes {
        for (j, id) in drop {
            without(&mut list[j], &id);
        }
        let l = &mut list[holder];
        if !l["cuts"].is_array() {
            l["cuts"] = json!([]);
        }
        l["cuts"].as_array_mut().expect("array").push(record);
    }
    out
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
fn holders(p: &Value, id: &str) -> Vec<(usize, Value)> {
    let all: Vec<(usize, Value)> = p["layers"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .filter_map(|(i, l)| Some((i, records(l).find(|r| r["id"] == id)?.clone())))
        .collect();
    // A record copied onto a piece that isn't at its join (a split before
    // w252 copied the head's records onto the tail): only the piece at the
    // join holds it, per layer type.
    let layers = p["layers"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    let mut out = vec![];
    for kind in ["video", "audio"] {
        let mine: Vec<&(usize, Value)> = all.iter().filter(|(i, _)| layers[*i]["type"] == kind).collect();
        if mine.len() <= 1 {
            out.extend(mine.into_iter().cloned());
            continue;
        }
        let at: Vec<&(usize, Value)> = mine.iter().copied().filter(|(i, r)| at_its_join(p, &layers[*i], r)).collect();
        match at.is_empty() {
            true => out.push(mine[0].clone()),
            false => out.extend(at.into_iter().cloned()),
        }
    }
    out.extend(all.iter().filter(|(i, _)| !matches!(layers[*i]["type"].as_str(), Some("video" | "audio"))).cloned());
    out
}
/// Whether piece `l` sits where its record `r` says the cut was: its source
/// In at the removed media's end (edge in) or its source Out at its start.
fn at_its_join(p: &Value, l: &Value, r: &Value) -> bool {
    let fps = p["fps"].as_f64().filter(|f| *f > 0.).unwrap_or(30.);
    let rate = rate_of(l);
    let slack = 0.5 * rate / fps;
    let [sa, sb] = [r["source"][0].as_f64(), r["source"][1].as_f64()].map(|v| v.unwrap_or(f64::NAN));
    // Or a join that leaves media out (a split's continuous join leaves none).
    let gap = |edge_in: bool| join_source(p, l, edge_in).is_some_and(|(a, b)| b - a > SAME);
    if r["edge"] == "in" {
        (trim_of(l) - sb).abs() < slack || gap(true)
    } else {
        (trim_of(l) + l["dur"].as_f64().unwrap_or(0.) * rate - sa).abs() < slack || gap(false)
    }
}
fn shift_keys(l: &mut Value, by: f64) {
    fn walk(v: &mut Value, by: f64) {
        match v {
            Value::Object(o) => {
                if let Some(Value::Array(keys)) = o.get_mut("kf") {
                    for k in keys {
                        if let Some(t) = k["t"].as_f64() {
                            k["t"] = json!(t + by);
                        }
                    }
                }
                for (key, child) in o.iter_mut() {
                    if key != "kf" {
                        walk(child, by);
                    }
                }
            }
            Value::Array(a) => a.iter_mut().for_each(|c| walk(c, by)),
            _ => {}
        }
    }
    for key in ["p", "d", "fx", "masks", "transitionIn", "transitionOut"] {
        if let Some(v) = l.get_mut(key) {
            walk(v, by);
        }
    }
}
fn animated(l: &Value) -> bool {
    fn any(v: &Value) -> bool {
        match v {
            Value::Object(o) => {
                o.get("kf").and_then(Value::as_array).is_some_and(|k| !k.is_empty())
                    || o.get("expr").and_then(Value::as_str).is_some_and(|e| !e.is_empty())
                    || o.values().any(any)
            }
            Value::Array(a) => a.iter().any(any),
            _ => false,
        }
    }
    ["p", "d", "fx", "masks"].iter().any(|k| any(&l[*k]))
}
/// Two pieces of one clip that can be one layer again: same media, speed
/// and look, nothing animated. Their framing may differ: a punch-in set on
/// every other piece only hid the join that a restore takes away, so the
/// healed clip keeps one framing (see `heal_framing`). So may their gain
/// (voices evened per speaker): the healed clip keeps each side's, keyed at
/// the join (see `heal_gain`).
fn same_clip(a: &Value, b: &Value) -> bool {
    let strip = |l: &Value| {
        let mut d = l["d"].clone();
        if let Some(o) = d.as_object_mut() {
            for key in ["trim", "fadeIn", "fadeOut", "audioFadeIn", "audioFadeOut", "audioGain", "gain", "overlapIn", "overlapOut", "audioOverlapIn", "audioOverlapOut"] {
                o.remove(key);
            }
        }
        json!([l["type"], d, l["fx"], l["masks"], l["group"], l["parent"], l["lock"]])
    };
    // Keyed gain (voices evened per speaker) heals too; any other
    // animation, or a gain expression, keeps the pieces apart.
    let unkeyed = |l: &Value| {
        let mut l = l.clone();
        for key in ["audioGain", "gain"] {
            if let Some(g) = l["d"].get_mut(key).and_then(Value::as_object_mut)
                && g.get("expr").and_then(Value::as_str).is_none_or(str::is_empty)
            {
                g.insert("kf".into(), json!([]));
            }
        }
        l
    };
    !animated(&unkeyed(a)) && !animated(&unkeyed(b)) && strip(a) == strip(b)
}
/// The framing a healed clip keeps, of its two pieces': the one that still
/// differs from the pieces cut against it on either side (so those joins keep
/// reading as intended punch-ins), else the longer piece's.
/// `opened`: the seconds put back, which the pieces after have not moved by yet.
fn heal_framing(survivor: &Value, removed: &Value, layers: &[Value], opened: f64) -> Value {
    if survivor["p"] == removed["p"] {
        return survivor["p"].clone();
    }
    let (start, end) = (from_of(survivor), end_of(removed));
    let outer: Vec<&Value> = layers
        .iter()
        .filter(|n| n["id"] != survivor["id"] && n["id"] != removed["id"] && n["type"] == survivor["type"])
        .filter(|n| {
            (end_of(n) - start).abs() < SAME
                || (from_of(n) - end).abs() < SAME
                || (from_of(n) + opened - end).abs() < SAME
        })
        .collect();
    let clashes = |p: &Value| outer.iter().filter(|n| n["p"] == *p).count();
    let longer = if removed["dur"].as_f64().unwrap_or(0.) > survivor["dur"].as_f64().unwrap_or(0.) {
        removed
    } else {
        survivor
    };
    let other = if std::ptr::eq(longer, removed) { survivor } else { removed };
    if clashes(&other["p"]) < clashes(&longer["p"]) {
        other["p"].clone()
    } else {
        longer["p"].clone()
    }
}
/// A static gain's value (1 when unset).
fn gain_of(v: &Value) -> f64 {
    v.as_f64().or_else(|| v["v"].as_f64()).unwrap_or(1.)
}
/// A gain's value at local time `t` (its keys, else its static value).
fn gain_at(v: &Value, t: f64) -> f64 {
    let keys: Vec<(f64, f64)> = v["kf"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|k| Some((k["t"].as_f64()?, k["v"].as_f64()?)))
        .collect();
    let i = keys.partition_point(|k| k.0 <= t);
    match (i.checked_sub(1).map(|j| keys[j]), keys.get(i)) {
        (Some((t0, v0)), Some(&(t1, v1))) if t1 > t0 => v0 + (v1 - v0) * (t - t0) / (t1 - t0),
        (Some((_, v)), _) | (None, Some(&(_, v))) => v,
        (None, None) => gain_of(v),
    }
}
/// The healed clip plays each piece at its own gain: each side's keys (the
/// later piece's shifted by `at`, seconds into the healed clip, where the
/// join was) meeting in a short ramp at the join when the two differ there.
fn heal_gain(survivor: &mut Value, removed: &Value, at: f64) {
    for key in ["audioGain", "gain"] {
        let (left, right) = (&survivor["d"][key], &removed["d"][key]);
        if left.is_null() && right.is_null() {
            continue;
        }
        let keyed = |v: &Value| v["kf"].as_array().is_some_and(|k| !k.is_empty());
        let (a, b) = (gain_at(left, at), gain_at(right, 0.));
        if !keyed(left) && !keyed(right) && (a - b).abs() < 1e-6 {
            continue;
        }
        let ramp = 0.02f64
            .min(at / 2.)
            .min(removed["dur"].as_f64().unwrap_or(0.) / 2.);
        let mut kf: Vec<Value> = left["kf"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|k| k["t"].as_f64().is_some_and(|t| t < at - ramp))
            .cloned()
            .collect();
        kf.push(json!({"t": round6(at - ramp), "v": a}));
        kf.push(json!({"t": round6(at + ramp), "v": b}));
        kf.extend(
            right["kf"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|k| {
                    let t = k["t"].as_f64()? + at;
                    (t > at + ramp).then(|| {
                        let mut k = k.clone();
                        k["t"] = json!(round6(t));
                        k.as_object_mut().map(|o| o.remove("i"));
                        k
                    })
                }),
        );
        for k in &mut kf {
            k.as_object_mut().map(|o| o.remove("i"));
        }
        survivor["d"][key] = json!({"v": gain_of(left), "kf": kf, "expr": null});
    }
}
fn set_trim(l: &mut Value, trim: f64) {
    let t = &mut l["d"]["trim"];
    if t.is_object() {
        t["v"] = json!(trim);
    } else {
        l["d"]["trim"] = json!({"v":trim,"kf":[],"expr":null});
    }
}
fn relink_phase(l: &mut Value) {
    if l["editLink"].is_object() {
        let rate = rate_of(l);
        l["editLink"]["phase"] = json!(from_of(l) - trim_of(l) / rate);
    }
}
fn without(l: &mut Value, id: &str) {
    if let Some(list) = l["cuts"].as_array_mut() {
        list.retain(|r| r["id"] != id);
        if list.is_empty() {
            l.as_object_mut().unwrap().remove("cuts");
        }
    }
}
fn append_records(to: &mut Value, from: &Value) {
    let extra: Vec<Value> = records(from).cloned().collect();
    if extra.is_empty() {
        return;
    }
    if !to["cuts"].is_array() {
        to["cuts"] = json!([]);
    }
    to["cuts"].as_array_mut().unwrap().extend(extra);
}

/// `edit_video` restore_cut: puts the cut `cutId` back. The piece holding it
/// (and its linked partner) gets the removed media again, everything after
/// the join opens up by that much, captions and adjustment layers over the
/// join stretch with it, and a piece that meets its neighbour seamlessly
/// becomes one clip again. One write, one Undo.
pub(crate) fn restore(p: &Value, a: &Value, fps: f64, comp_dur: f64) -> Result<(Value, Value)> {
    let id = a["cutId"]
        .as_str()
        .ok_or_else(|| Error::invalid("restore_cut needs cutId, from pm.cuts.list()."))?;
    let id = resolve_id(p, id);
    let id = id.as_str();
    let layers = p["layers"].as_array().unwrap();
    let held = holders(p, id);
    if held.is_empty() {
        return Err(Error::invalid(format!(
            "No cut \"{id}\" in this composition. pm.cuts.list() names the cuts that can be put back."
        )));
    }
    let mut len = None::<f64>;
    let mut at = None::<f64>;
    for (i, r) in &held {
        let l = &layers[*i];
        if protected(l, layers, &mut HashSet::new()) {
            return Err(Error::invalid("The clip holding this cut is locked. Unlock it first."));
        }
        let rate = rate_of(l);
        let [sa, sb] = [r["source"][0].as_f64(), r["source"][1].as_f64()]
            .map(|v| v.unwrap_or(f64::NAN));
        if !(sb > sa) || rate <= 0. {
            return Err(Error::invalid("This cut's record is damaged and can't be put back."));
        }
        let (trim, dur) = (trim_of(l), l["dur"].as_f64().unwrap_or(0.));
        // Within half a frame: a piece put on whole frames since is still at its join.
        let slack = 0.5 * rate / fps.max(1.);
        let joined = if r["edge"] == "in" {
            (trim - sb).abs() < slack
        } else {
            (trim + dur * rate - sa).abs() < slack
        };
        if !joined {
            return Err(Error::invalid(
                "The clip was trimmed or cut again at this join since. Restore the later cut here first, or put the media back by trimming.",
            ));
        }
        let this_len = (sb - sa) / rate;
        let this_at = if r["edge"] == "in" { from_of(l) } else { end_of(l) };
        if len.is_some_and(|x| (x - this_len).abs() > SAME)
            || at.is_some_and(|x| (x - this_at).abs() > SAME)
        {
            return Err(Error::invalid(
                "The linked video and sound were moved apart since this cut. Line them up first.",
            ));
        }
        len.get_or_insert(this_len);
        at.get_or_insert(this_at);
    }
    let (len, t) = (len.unwrap(), at.unwrap());
    let holder_ids: HashSet<String> = held
        .iter()
        .filter_map(|(i, _)| layers[*i]["id"].as_str().map(str::to_owned))
        .collect();
    let mut next = p.clone();
    // The pieces take their media back.
    let mut merges: Vec<(String, String)> = vec![]; // (survivor, removed)
    for (i, r) in &held {
        let l = &mut next["layers"][*i];
        without(l, id);
        let rate = rate_of(l);
        let dur = l["dur"].as_f64().unwrap_or(0.) + len;
        l["dur"] = json!(dur);
        if r["edge"] == "in" {
            set_trim(l, r["source"][0].as_f64().unwrap());
            shift_keys(l, len);
        }
        relink_phase(l);
        let _ = rate;
    }
    // Seamless neighbours become one clip again, when every holder has one.
    // Seamless within half a frame (w237: a restore before had put its piece
    // on whole frames, its far end 6 ms short, and the next restore beside it
    // left separate clips).
    let half = 0.5 / fps.max(1.);
    let all = next["layers"].as_array().unwrap().clone();
    let mut planned = vec![];
    for (i, r) in &held {
        let l = &all[*i];
        let rate = rate_of(l);
        let neighbour = all.iter().find(|n| {
            n["id"] != l["id"]
                && !holder_ids.contains(n["id"].as_str().unwrap_or(""))
                && same_clip(n, l)
                && !protected(n, &all, &mut HashSet::new())
                && if r["edge"] == "in" {
                    (end_of(n) - t).abs() < half
                        && (trim_of(n) + n["dur"].as_f64().unwrap_or(0.) * rate - trim_of(l)).abs()
                            < half * rate
                } else {
                    // Its neighbour still starts at the join (before opening up).
                    (from_of(n) - t).abs() < half
                        && (trim_of(n) - (trim_of(l) + l["dur"].as_f64().unwrap_or(0.) * rate)).abs()
                            < half * rate
                }
        });
        match neighbour {
            Some(n) if r["edge"] == "in" => planned.push((n["id"].clone(), l["id"].clone(), true)),
            Some(n) => planned.push((l["id"].clone(), n["id"].clone(), false)),
            None => {
                planned.clear();
                break;
            }
        }
    }
    let mut gone: HashSet<String> = HashSet::new();
    for (survivor, removed, _) in &planned {
        let list = next["layers"].as_array_mut().unwrap();
        let Some(r) = list.iter().find(|l| l["id"] == *removed).cloned() else {
            continue;
        };
        let Some(framing) = list
            .iter()
            .find(|l| l["id"] == *survivor)
            .map(|s| heal_framing(s, &r, list, len))
        else {
            continue;
        };
        let Some(s) = list.iter_mut().find(|l| l["id"] == *survivor) else {
            continue;
        };
        s["p"] = framing;
        let join = s["dur"].as_f64().unwrap_or(0.);
        heal_gain(s, &r, join);
        s["dur"] = json!(join + r["dur"].as_f64().unwrap_or(0.));
        s["transitionOut"] = r["transitionOut"].clone();
        if r["type"] == "audio" {
            s["d"]["fadeOut"] = r["d"]["fadeOut"].clone();
        } else if let Some(d) = s["d"].as_object_mut() {
            match r["d"].get("audioFadeOut") {
                Some(f) => d.insert("audioFadeOut".into(), f.clone()),
                None => d.remove("audioFadeOut"),
            };
        }
        // The healed clip's out edge is the removed piece's: so is its overlap.
        for key in ["overlapOut", "audioOverlapOut"] {
            if let Some(d) = s["d"].as_object_mut() {
                match r["d"].get(key) {
                    Some(f) => d.insert(key.into(), f.clone()),
                    None => d.remove(key),
                };
            }
        }
        append_records(s, &r);
        merges.push((survivor.as_str().unwrap().to_owned(), removed.as_str().unwrap().to_owned()));
        gone.insert(removed.as_str().unwrap().to_owned());
    }
    // Crossfades paired with a removed piece follow the survivor.
    for (survivor, removed) in &merges {
        for l in next["layers"].as_array_mut().unwrap() {
            for edge in ["transitionIn", "transitionOut"] {
                if l[edge]["paired"] == removed.as_str() {
                    l[edge]["paired"] = json!(survivor);
                }
            }
        }
    }
    // On the composition's frames (w227): the media comes back whole, but
    // the timeline opens up by whole frames and each piece holding the join
    // runs whole frames (its far end moves under half a frame), so what
    // follows butts it exactly.
    let frame = 1. / fps.max(1.);
    let len_media = len;
    let len = (len * fps.max(1.)).round() / fps.max(1.);
    {
        let keep: HashSet<String> = held
            .iter()
            .filter_map(|(i, _)| layers[*i]["id"].as_str().map(str::to_owned))
            .chain(merges.iter().map(|(s, _)| s.clone()))
            .collect();
        for l in next["layers"].as_array_mut().unwrap() {
            let lid = l["id"].as_str().unwrap_or("");
            if keep.contains(lid) && !gone.contains(lid) {
                let d = l["dur"].as_f64().unwrap_or(0.);
                // Exactly whole (w261: the record's length is rounded to the
                // microsecond, and a piece left 0.2 µs short of the clip
                // after it let a frame fall between them, black).
                let whole = ((d * fps.max(1.)).round() / fps.max(1.)).max(frame);
                if whole != d {
                    l["dur"] = json!(whole);
                }
            }
        }
    }
    // Everything after the join opens up; captions and adjustment layers
    // over it stretch (their cues after it move).
    let mut holding = HashSet::new();
    for (i, _) in &held {
        let mut group = layers[*i]["group"].as_str();
        while let Some(g) = group.filter(|g| holding.insert(g.to_string())) {
            group = layers.iter().find(|l| l["id"] == g).and_then(|l| l["group"].as_str());
        }
    }
    let moves = |l: &Value| {
        let lid = l["id"].as_str().unwrap_or("");
        !holder_ids.contains(lid)
            && !gone.contains(lid)
            && !holding.contains(lid)
            && !protected(l, layers, &mut HashSet::new())
            && from_of(l) >= t - SAME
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
    let moving: Vec<String> = layers
        .iter()
        .filter(|l| moves(l) && !carried(l))
        .filter_map(|l| l["id"].as_str().map(str::to_owned))
        .collect();
    let mut stretched = HashSet::new();
    for l in next["layers"].as_array_mut().unwrap() {
        let lid = l["id"].as_str().unwrap_or("").to_owned();
        let kind = l["type"].as_str().unwrap_or("");
        if holder_ids.contains(&lid)
            || gone.contains(&lid)
            || !matches!(kind, "captions" | "adjustment")
            || from_of(l) >= t - SAME
            || end_of(l) <= t + SAME
            || l["lock"] == true
        {
            continue;
        }
        if kind == "captions"
            && let Some(cues) = l["d"]["cues"].as_array_mut()
        {
            // A time at the join stays when it ends there (a cue that
            // stopped at the cut stops where the put-back media starts) and
            // moves when it starts there.
            let after = |key: &str, v: f64| if key == "end" { v > t + SAME } else { v >= t - SAME };
            for cue in cues {
                for key in ["start", "end"] {
                    if let Some(v) = cue[key].as_f64().filter(|v| after(key, *v)) {
                        cue[key] = json!(v + len);
                    }
                }
                if let Some(words) = cue["words"].as_array_mut() {
                    for w in words {
                        for key in ["start", "end"] {
                            if let Some(v) = w[key].as_f64().filter(|v| after(key, *v)) {
                                w[key] = json!(v + len);
                            }
                        }
                    }
                }
            }
        }
        l["dur"] = json!(l["dur"].as_f64().unwrap_or(0.) + len);
        stretched.insert(lid);
    }
    // The composition grows by the time put back when what opened up ended
    // last (as a cut shortened it), and never ends before its content.
    let last_all = layers.iter().map(end_of).fold(0., f64::max);
    let opened_last = layers
        .iter()
        .filter(|l| {
            let lid = l["id"].as_str().unwrap_or("");
            holder_ids.contains(lid) || moves(l) || carried(l) || stretched.contains(lid)
        })
        .map(end_of)
        .fold(0., f64::max)
        >= last_all - frame + EPS;
    let content_end = next["layers"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|l| !gone.contains(l["id"].as_str().unwrap_or("")))
        .map(|l| {
            let lid = l["id"].as_str().unwrap_or("");
            end_of(l) + if moving.iter().any(|m| m == lid) { len } else { 0. }
        })
        .fold(0., f64::max);
    let mut dur = comp_dur;
    if opened_last && comp_dur >= last_all - frame {
        dur = comp_dur + len;
    }
    dur = dur.max(content_end);
    // A composition that ended with its content still does: no blank tail.
    if (comp_dur - last_all).abs() <= frame + EPS {
        dur = content_end;
    }
    let mut scratch = DocumentStore::new_untitled(model(&next));
    let mut run =
        |command: pm_kernel::Command| scratch.execute(command, Origin::Mcp).map_err(Error::kernel);
    if (dur - comp_dur).abs() > EPS {
        let work = p["work"]
            .as_array()
            .and_then(|w| Some((w.first()?.as_f64()?, w.get(1)?.as_f64()?)))
            .map(|(a, b)| (a, if b >= comp_dur - frame { dur } else { b.min(dur) }))
            .filter(|(a, b)| b > a)
            .unwrap_or((0., dur));
        run(CompCommand::Set {
            patch: Box::new(CompPatch {
                duration: Some(dur),
                work_area: Some(work),
                ..Default::default()
            }),
        }
        .into())?;
    }
    if !gone.is_empty() {
        run(LayerCommand::Delete {
            layer_ids: gone.iter().cloned().collect(),
        }
        .into())?;
    }
    if !moving.is_empty() {
        run(TimingCommand::Move {
            layer_ids: moving,
            delta: len,
        }
        .into())?;
    }
    let after = json_value(&pm_model::canonical::realize_project(
        scratch.snapshot().document.to_value().unwrap(),
    ));
    let survivor = merges
        .iter()
        .find(|(_, r)| holder_ids.contains(r))
        .map(|(s, _)| s.clone())
        .or_else(|| held.first().and_then(|(i, _)| layers[*i]["id"].as_str().map(str::to_owned)));
    let reply = json!({
        "restored": id,
        "seconds": round6(len_media),
        "at": round6(t),
        "layerId": survivor,
        "joined": !merges.is_empty(),
        "compositionDuration": round6(dur.max(comp_dur.min(dur))),
    });
    Ok((after, reply))
}

/// `edit_video` keep_cuts: marks the cuts `cutIds` as reviewed and kept.
pub(crate) fn keep(p: &Value, a: &Value) -> Result<(Value, Value)> {
    let ids: HashSet<String> = a["cutIds"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|id| resolve_id(p, id))
        .collect();
    if ids.is_empty() {
        return Err(Error::invalid("keep_cuts needs cutIds, from pm.cuts.list()."));
    }
    let mut next = p.clone();
    let mut kept = HashSet::new();
    for l in next["layers"].as_array_mut().unwrap() {
        for r in l["cuts"].as_array_mut().into_iter().flatten() {
            if let Some(id) = r["id"].as_str().filter(|id| ids.contains(*id)) {
                kept.insert(id.to_owned());
                r["state"] = json!("kept");
            }
        }
    }
    if kept.is_empty() {
        return Err(Error::invalid("None of these cuts are in this composition."));
    }
    let mut kept: Vec<String> = kept.into_iter().collect();
    kept.sort();
    Ok((next, json!({"kept": kept})))
}

/// `edit_video` record_cut: describes a cut made by hand (split, trim,
/// ripple) at the join where clip `layerId` begins, so it is reviewed and
/// restorable like any other. The removed source is read from the pieces
/// either side: the one ending at the join plays the same media up to where
/// the removed part began. A join already recorded is described again.
pub(crate) fn record(p: &Value, a: &Value, fps: f64, now: u64) -> Result<(Value, Value)> {
    let id = a["layerId"]
        .as_str()
        .ok_or_else(|| Error::invalid("record_cut needs layerId: the clip that begins at the join."))?;
    let layers = p["layers"].as_array().cloned().unwrap_or_default();
    let into = layers
        .iter()
        .find(|l| l["id"] == id)
        .ok_or_else(|| Error::invalid(format!("No clip {id} in this composition.")))?;
    let asset = into["d"]["asset"]
        .as_str()
        .ok_or_else(|| Error::invalid("record_cut records a cut in a video or audio clip."))?;
    let half = 0.5 / fps.max(1.);
    let at = from_of(into);
    let rate = rate_of(into);
    let out = layers
        .iter()
        .filter(|l| l["id"] != id && l["d"]["asset"] == asset && l["type"] == into["type"])
        .filter(|l| (end_of(l) - at).abs() <= half)
        .min_by(|x, y| {
            let gap = |l: &Value| (trim_of(into) - (trim_of(l) + l["dur"].as_f64().unwrap_or(0.) * rate_of(l))).abs();
            gap(x).total_cmp(&gap(y))
        })
        .ok_or_else(|| {
            Error::invalid(format!(
                "No clip of the same media ends where {id} begins ({at:.3} s): record_cut describes the join a hand cut left."
            ))
        })?;
    let out_end = trim_of(out) + out["dur"].as_f64().unwrap_or(0.) * rate_of(out);
    let in_start = trim_of(into);
    if (rate_of(out) - rate).abs() > EPS || in_start - out_end < half * rate {
        return Err(Error::invalid(format!(
            "Nothing was removed at this join: the clip before plays its media to {out_end:.3} s and {id} picks up at {in_start:.3} s. record_cut describes a join where media was left out."
        )));
    }
    let note = &a["notes"][0];
    let kind = note["kind"].as_str().unwrap_or("other");
    if !KINDS.contains(&kind) {
        return Err(Error::invalid(format!("kind is one of {}.", KINDS.join(", "))));
    }
    let reason = note["reason"].as_str().unwrap_or("").trim();
    if reason.is_empty() {
        return Err(Error::invalid("Say why in reason: one line the person reads when reviewing the cut."));
    }
    let check = note["check"].as_str();
    if check.is_some_and(|c| !CHECKS.contains(&c)) {
        return Err(Error::invalid(format!("check is one of {}.", CHECKS.join(", "))));
    }
    let source = (round6(out_end), round6(in_start));
    let mut next = p.clone();
    let mut cut_id = None;
    // The clip and any linked piece of the same media beginning at the join.
    for l in next["layers"].as_array_mut().unwrap() {
        if l["d"]["asset"] != asset || (from_of(l) - at).abs() > half || (trim_of(l) - in_start).abs() > SAME {
            continue;
        }
        if !l["cuts"].is_array() {
            l["cuts"] = json!([]);
        }
        let cuts = l["cuts"].as_array_mut().unwrap();
        // A record of this join already (the same media left out, or a part
        // of it before the cut was revised) is the one updated: one join,
        // one record.
        let same = |r: &Value| {
            r["edge"] == "in"
                && r["source"][0].as_f64().is_some_and(|x| x < source.1 - SAME)
                && r["source"][1].as_f64().is_some_and(|x| x > source.0 + SAME)
        };
        if let Some(first) = cuts.iter().position(same) {
            let mut k = first + 1;
            while k < cuts.len() {
                if same(&cuts[k]) {
                    cuts.remove(k);
                } else {
                    k += 1;
                }
            }
            cuts[first]["source"] = json!([source.0, source.1]);
            cuts[first]["length"] = json!(round6((source.1 - source.0) / rate));
        }
        let record = match cuts.iter_mut().find(|r| same(r)) {
            Some(r) => r,
            None => {
                cuts.push(json!({
                    "id": cut_id.clone().unwrap_or_else(|| pm_kernel::new_id("cut")),
                    "edge": "in",
                    "source": [source.0, source.1],
                    "length": round6((source.1 - source.0) / rate),
                    "at": now,
                    "state": null,
                }));
                cuts.last_mut().unwrap()
            }
        };
        record["kind"] = json!(kind);
        record["reason"] = json!(reason);
        record["words"] = json!(note["words"].as_str().unwrap_or(""));
        record["check"] = json!(check);
        cut_id.get_or_insert_with(|| record["id"].as_str().unwrap_or_default().to_owned());
    }
    let cut_id = cut_id.unwrap_or_default();
    Ok((
        next,
        json!({"cutId": cut_id, "at": round6(at), "source": [source.0, source.1], "length": round6((source.1 - source.0) / rate)}),
    ))
}

/// The write that takes `p` to `after`.
pub(crate) fn body(p: &Value, after: &Value) -> Result<pm_kernel::WriteBody> {
    media::body(p, after)
}
