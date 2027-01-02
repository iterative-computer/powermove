//! The written file, checked against the edit (w257). An export used to be
//! judged by the project: the read's word times chose the cuts, the
//! listener expected the words where those times put them, and the
//! captions were timed from them too, so one wrong time passed every check
//! (five-tips: "150,000" lost its head at a cut, "6 MILLION" showed while
//! "1 million" was said, and review heard "nothing to fix").
//!
//! Here the file itself is read back. Its sound is heard end to end by the
//! speech model (its words timed on the file by the aligner) and by the
//! aligner's own free decode; both are set against the words the edit
//! keeps, in order, by their letters ([`pm_transcribe::verify`]). Every
//! caption cue is then held against when its words are heard in the file,
//! and the frames at its edges are read (Vision) for its text, a stale cue
//! or another cue's words.
use pm_transcribe::{
    align,
    pipeline::Word,
    verify::{self, Kind, Meant, Mismatch},
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

/// A disagreement this near a join (seconds) is the join's.
const AT_JOIN: f64 = 0.3;
/// A cue that starts more than this before or after its first word is
/// heard, or ends this long before its last word ends (seconds, plus half a
/// frame), is out of sync; a cue longer than a second gets [`SYNC_SHARE`] of
/// the rest of its length more (two lines take a while to read), up to
/// [`SYNC_MOST`].
const SYNC: f64 = 0.2;
const SYNC_SHARE: f64 = 0.1;
const SYNC_MOST: f64 = 0.45;
/// A cue's opacity at or over this (percent) is fully opaque.
const OPAQUE: f64 = 99.;
/// A word shown by a word animation is fully visible this long after its
/// time (seconds): the longest reveal (a fade) of the caption styles.
const WORD_REVEAL: f64 = 0.16;
/// How long the check waits for other transcriptions to finish before its
/// own starts. The export counts as running meanwhile and no other can
/// start, so it is kept near what the check itself takes (50–120 s): long
/// enough for a short clip's transcript, not for an hour of rushes.
const TURN: Duration = Duration::from_secs(60);
/// Why a check was cut short, as `skipped` says it.
const CANCELLED: &str = "the export was cancelled after its file was written";
const NO_TURN: &str = "another transcription was still running";
/// The most frames read for captions in one file.
const MOST_FRAMES: usize = 400;
/// Heard words this long without a caption (seconds) are uncaptioned.
const UNCAPTIONED: f64 = 0.4;

/// A caption cue as the file should show it, file seconds.
#[derive(Clone, Debug)]
pub struct Cue {
    pub text: String,
    pub start: f64,
    pub end: f64,
    /// Its words and when each is said.
    pub words: Vec<(String, f64)>,
    /// When the cue is fully opaque (its fade in done, its fade out not
    /// begun), file seconds.
    pub opaque: (f64, f64),
    /// Whether its words appear one by one at their times (a word
    /// animation); otherwise the whole cue shows at once.
    pub word_by_word: bool,
}
/// A property's value at layer time `t` (its keyframes, linear between
/// them; its value without any).
fn value_at(prop: &Value, t: f64, fallback: f64) -> f64 {
    let keys: Vec<(f64, f64)> = prop["kf"].as_array().into_iter().flatten().filter_map(|k| Some((number(&k["t"])?, number(&k["v"])?))).collect();
    match keys.as_slice() {
        [] => number(&prop["v"]).or_else(|| number(prop)).unwrap_or(fallback),
        [(_, v)] => *v,
        _ => {
            let i = keys.partition_point(|(kt, _)| *kt <= t);
            match (i.checked_sub(1).map(|j| keys[j]), keys.get(i)) {
                (Some((t0, v0)), Some(&(t1, v1))) if t1 > t0 => v0 + (v1 - v0) * (t - t0) / (t1 - t0),
                (Some((_, v)), _) | (None, Some(&(_, v))) => v,
                (None, None) => fallback,
            }
        }
    }
}
/// The part of `[a, b]` (layer seconds) where `opacity` is fully opaque:
/// from where it first reaches [`OPAQUE`] to where it last holds it. `None`
/// when it never does.
fn opaque_span(opacity: &Value, a: f64, b: f64) -> Option<(f64, f64)> {
    let mut points: Vec<f64> = vec![a];
    points.extend(opacity["kf"].as_array().into_iter().flatten().filter_map(|k| number(&k["t"])).filter(|t| *t > a && *t < b));
    points.push(b);
    let at = |t: f64| value_at(opacity, t, 100.);
    let cross = |t0: f64, t1: f64| {
        let (v0, v1) = (at(t0), at(t1));
        if (v1 - v0).abs() < 1e-9 { t0 } else { t0 + (OPAQUE - v0) / (v1 - v0) * (t1 - t0) }
    };
    let mut first = None;
    let mut last = None;
    for w in points.windows(2) {
        let (t0, t1) = (w[0], w[1]);
        let (v0, v1) = (at(t0), at(t1 - 1e-9));
        if v0 >= OPAQUE || v1 >= OPAQUE {
            first.get_or_insert(if v0 >= OPAQUE { t0 } else { cross(t0, t1) });
            last = Some(if v1 >= OPAQUE { t1 } else { cross(t0, t1) });
        }
    }
    Some((first?, last?)).filter(|(x, y)| y > x)
}
/// What the file should hold, worked out from the project before the
/// encode: the words the edit keeps, its joins and its cues, in file
/// seconds.
#[derive(Clone, Debug, Default)]
pub struct Plan {
    pub meant: Vec<Meant>,
    /// Where each meant word comes from: its media and source seconds.
    pub sources: Vec<(PathBuf, f64, f64)>,
    pub joins: Vec<f64>,
    /// Words the read has across a join's edge (the cut inside them), by
    /// join: named in a finding there.
    pub cut_words: Vec<(f64, String)>,
    pub cues: Vec<Cue>,
    pub duration: f64,
    /// Media whose words aren't read yet: the words can't be checked.
    pub unread: Vec<String>,
}

fn number(v: &Value) -> Option<f64> {
    v.as_f64().filter(|n| n.is_finite())
}
fn r2(v: f64) -> f64 {
    (v * 100.).round() / 100.
}

/// The pieces of `comp` that play sound: (media path, timing).
fn pieces(comp: &Value, sources: &std::collections::BTreeMap<String, PathBuf>) -> Vec<(PathBuf, crate::dialogue::Linear)> {
    let layers = comp["layers"].as_array().cloned().unwrap_or_default();
    let ids: Vec<String> = layers
        .iter()
        .filter(|l| crate::intent::audible(l))
        .filter_map(|l| l["id"].as_str().map(str::to_owned))
        .collect();
    crate::captions_generate::targets(comp, &ids)
        .into_iter()
        .filter_map(|t| {
            let (trim, speed) = t.linear?;
            Some((sources.get(&t.asset)?.clone(), crate::dialogue::Linear { from: t.from, dur: t.dur, trim, speed }))
        })
        .collect()
}

/// The plan for an export of `start..end` (composition seconds) of `comp`,
/// with each media's words from `words` (its kept reading; a media with
/// none is `unread`).
/// The words meant are those the edit means to play ([`crate::intent`]): a
/// word a recorded cut removes never is, and one inside a cut it doesn't
/// name is, at its join (w261).
pub fn plan_of(
    comp: &Value,
    pieces: &[(PathBuf, crate::dialogue::Linear)],
    words: &HashMap<PathBuf, Arc<crate::dialogue::Reading>>,
    intent: &crate::intent::Intent,
    start: f64,
    end: f64,
) -> Plan {
    let mut plan = Plan { duration: (end - start).max(0.), ..Plan::default() };
    let mut meant: Vec<(Meant, (PathBuf, f64, f64))> = vec![];
    for (path, c) in pieces {
        let Some(reading) = words.get(path) else {
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            if !plan.unread.contains(&name) {
                plan.unread.push(name);
            }
            continue;
        };
        let (lo, hi) = (c.trim, c.source(c.from + c.dur));
        for w in reading.words.iter().filter(|w| pm_transcribe::perception::spoken(w)) {
            let mid = (w.start + w.end) / 2.;
            if mid <= lo || mid >= hi || intent.removes(path, w) {
                continue;
            }
            let at = c.composition(w.start.max(lo));
            if at < start - 1e-3 || at >= end {
                continue;
            }
            let text = w.text.trim().to_owned();
            // A picture and its separated sound play the same words once.
            if meant.iter().any(|(m, _)| (m.at - (at - start)).abs() < 0.02 && m.text == text) {
                continue;
            }
            meant.push((Meant { text, at: at - start }, (path.clone(), w.start, w.end)));
        }
    }
    for c in &intent.cuts {
        let at = c.time;
        if at < start - 1e-3 || at >= end {
            continue;
        }
        for w in &c.owed {
            meant.push((Meant { text: w.text.trim().to_owned(), at: at - start - 1e-4 }, (c.path.clone(), w.start, w.end)));
        }
    }
    meant.sort_by(|a, b| a.0.at.total_cmp(&b.0.at));
    (plan.meant, plan.sources) = meant.into_iter().unzip();
    // Joins: where a piece ends and another starts inside the export, other
    // than the same media carrying straight on.
    for (pa, a) in pieces {
        let at = a.from + a.dur;
        if at <= start + 1e-3 || at >= end - 1e-3 {
            continue;
        }
        let through = pieces.iter().any(|(pb, b)| pb == pa && (b.from - at).abs() < 1e-3 && (b.trim - a.source(at)).abs() < 1e-3);
        let next = pieces.iter().any(|(_, b)| (b.from - at).abs() < 1e-3);
        if next && !through && !plan.joins.iter().any(|j| (j - (at - start)).abs() < 1e-3) {
            plan.joins.push(at - start);
            // The read's words this join's edges cut inside.
            let edges = [(pa, a.source(at))].into_iter().chain(pieces.iter().filter(|(_, b)| (b.from - at).abs() < 1e-3).map(|(pb, b)| (pb, b.trim)));
            for (path, edge) in edges {
                for w in words.get(path).into_iter().flat_map(|r| r.words.iter()) {
                    if pm_transcribe::perception::spoken(w) && w.start + 0.05 < edge && edge < w.end - 0.05 && !intent.removes(path, w) {
                        plan.cut_words.push((at - start, w.text.trim().to_owned()));
                    }
                }
            }
        }
    }
    plan.joins.sort_by(f64::total_cmp);
    plan.cues = cues_of(comp, start, end);
    plan
}

/// Every cue of `comp`'s visible captions layers in the export of
/// `start..end`, file seconds, with when each word appears.
pub fn cues_of(comp: &Value, start: f64, end: f64) -> Vec<Cue> {
    let mut out = vec![];
    for layer in comp["layers"].as_array().into_iter().flatten() {
        if layer["type"] != "captions" || layer["on"] == false || layer["enabled"] == false || layer["hidden"] == true {
            continue;
        }
        let opacity = &layer["p"]["opacity"];
        if opacity["kf"].as_array().is_none_or(Vec::is_empty) && number(&opacity["v"]).is_some_and(|o| o <= 0.) {
            continue;
        }
        let from = number(&layer["from"]).unwrap_or(0.);
        let until = from + number(&layer["dur"]).unwrap_or(f64::INFINITY);
        let style = &layer["d"]["style"];
        let word_by_word = style["wordAnimation"].as_str().is_some_and(|a| a != "none");
        for cue in layer["d"]["cues"].as_array().into_iter().flatten() {
            let (Some(s), Some(e)) = (number(&cue["start"]), number(&cue["end"])) else { continue };
            let text = cue["text"].as_str().unwrap_or_default().trim().to_owned();
            let (a, b) = ((from + s).max(from).max(start), (from + e).min(until).min(end));
            if b - a < 1e-3 || text.is_empty() {
                continue;
            }
            let mut words: Vec<(String, f64)> = cue["words"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|w| Some((w["text"].as_str()?.trim().to_owned(), from + number(&w["start"])? - start)))
                .filter(|(t, _)| !t.is_empty())
                .collect();
            if words.is_empty() {
                // No word times: they come in evenly.
                let parts: Vec<&str> = text.split_whitespace().collect();
                let step = (b - a) / parts.len().max(1) as f64;
                words = parts.iter().enumerate().map(|(i, t)| ((*t).to_owned(), a - start + step * i as f64)).collect();
            }
            let Some((oa, ob)) = opaque_span(opacity, a - from, b - from) else { continue };
            out.push(Cue { text, start: a - start, end: b - start, words, opaque: (from + oa - start, from + ob - start), word_by_word });
        }
    }
    out.sort_by(|a, b| a.start.total_cmp(&b.start));
    out
}

/// The plan for exporting `start..end` of `comp` from `published`, with the
/// kept readings of its media.
pub fn plan(published: &pm_kernel::Published, profile: &Path, comp: &Value, start: f64, end: f64) -> Plan {
    let sources = crate::media::sources(published, profile).unwrap_or_default();
    let pieces = pieces(comp, &sources);
    let mut words = HashMap::new();
    for (path, _) in &pieces {
        if !words.contains_key(path)
            && let Some(r) = crate::dialogue::kept_reading(path, profile)
        {
            words.insert(path.clone(), r);
        }
    }
    let intent = crate::intent::of(comp, &sources, &words);
    plan_of(comp, &pieces, &words, &intent, start, end)
}

/// A disagreement's words, said.
fn quoted(m: &Mismatch) -> String {
    match m.kind {
        Kind::Missing => format!("“{}” is not heard", m.said),
        Kind::Clipped => format!("“{}” is clipped (heard “{}”)", m.said, m.instead),
        Kind::Garbled => format!("“{}” comes out as “{}”", m.said, m.instead),
        Kind::Extra => format!("“{}” plays where the edit keeps no word (a word a cut meant to remove, or what is left of one)", m.instead),
        Kind::Doubled => format!("“{}” plays twice", m.instead),
    }
}
fn overlaps(m: &Mismatch, others: &[Mismatch]) -> bool {
    others.iter().any(|o| o.start - 0.15 <= m.end && m.start <= o.end + 0.15)
}
/// Sets `heard` against `meant` (every word of the file against every word
/// it should hold): the disagreements, and per meant word the heard word it
/// matched. Long files go a minute of heard words at a time, each against
/// the meant words near it by the read, as a window.
fn diff_all(meant: &[Meant], heard: &[Word], loose: bool) -> (Vec<Mismatch>, Vec<Option<usize>>) {
    const PART: f64 = 60.;
    const SLACK: f64 = 20.;
    let end = heard.last().map_or(0., |w| w.end);
    if end <= 3. * PART {
        let d = verify::diff_with(meant, heard, false, loose);
        return (d.mismatches, d.matched);
    }
    let mut out: Vec<Mismatch> = vec![];
    let mut matched: Vec<Option<usize>> = vec![None; meant.len()];
    let mut from = 0.;
    while from < end {
        let to = from + PART;
        let part: Vec<usize> = (0..heard.len()).filter(|&i| heard[i].start >= from && heard[i].start < to).collect();
        let near: Vec<usize> = (0..meant.len()).filter(|&i| meant[i].at >= from - SLACK && meant[i].at < to + SLACK).collect();
        if !part.is_empty() {
            let words: Vec<Word> = part.iter().map(|&i| heard[i].clone()).collect();
            let wanted: Vec<Meant> = near.iter().map(|&i| meant[i].clone()).collect();
            let d = verify::diff_with(&wanted, &words, true, loose);
            for (k, h) in d.matched.iter().enumerate() {
                if let Some(h) = h {
                    matched[near[k]].get_or_insert(part[*h]);
                }
            }
            for m in d.mismatches {
                // A part's own edges are another part's middle.
                if m.edge && from > 0. && to < end {
                    continue;
                }
                out.push(m);
            }
        }
        from = to;
    }
    (out, matched)
}

/// The words check: each disagreement between the file and the meant
/// words, ranked. Blocking when it sits at a join and both ears hear it;
/// worth a listen when both ears hear it away from a join. One ear alone
/// is counted, not listed.
pub fn judge_words(plan: &Plan, ear: &[Word], second: &[Word]) -> Value {
    if plan.meant.is_empty() {
        return json!({"checked": false, "why": if plan.unread.is_empty() { "the edit keeps no words".to_owned() } else { format!("no read of {} yet (pm.media.dialogue reads it)", plan.unread.join(", ")) }});
    }
    let first = diff_all(&plan.meant, ear, false).0;
    let other = if second.is_empty() { vec![] } else { diff_all(&plan.meant, second, true).0 };
    let mut findings = vec![];
    let mut unsure = 0;
    for m in &first {
        if m.kind == Kind::Extra && m.instead.split_whitespace().all(pm_transcribe::perception::is_filler) {
            continue;
        }
        // A hesitation the ears don't write is no word lost.
        if matches!(m.kind, Kind::Missing | Kind::Clipped) && !m.said.is_empty() && m.said.split_whitespace().all(pm_transcribe::perception::is_filler) {
            continue;
        }
        let both = second.is_empty() || overlaps(m, &other);
        if !both {
            unsure += 1;
            continue;
        }
        let join = plan.joins.iter().copied().find(|&j| m.start - AT_JOIN <= j && j <= m.end + AT_JOIN);
        let time = r2(m.start);
        let (rank, message) = match join {
            Some(j) => {
                let inside: Vec<&str> = plan.cut_words.iter().filter(|(at, _)| (at - j).abs() < 1e-3).map(|(_, w)| w.as_str()).collect();
                let edge = if inside.is_empty() { String::new() } else { format!(" The read has “{}” across that edge: the cut is inside it. Move the edge onto the quiet beside the word (pm.cuts.adjust), or restore the cut.", inside.join(" ")) };
                ("blocking", format!("The file at {time:.2} s: {} at the join at {:.2} s.{edge}", quoted(m), r2(j)))
            }
            None => ("listen", format!("The file at {time:.2} s: {}; no join is there, so it may be the read's word: listen.", quoted(m))),
        };
        findings.push(json!({"kind": format!("words-{}", serde_json::to_value(m.kind).ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default()),
            "rank": rank, "message": message, "time": time, "meant": m.said, "heard": m.instead, "join": join.map(r2),
            "words": m.meant, "span": [m.start, m.end]}));
    }
    let heard_text = ear.iter().map(|w| w.text.trim()).collect::<Vec<_>>().join(" ");
    json!({"checked": true, "meant": plan.meant.len(), "heard": ear.len(), "findings": findings, "unsure": unsure,
        "text": heard_text.chars().take(600).collect::<String>()})
}

/// The captions check against the heard words: each cue's words found
/// among the words heard in the file (by text), and the cue held against
/// when they are said: its span on screen against its words' span (in sync,
/// no stale cue), and the heard words no cue shows. A cue is one span on
/// screen (w261: a two-line cue showing all its words at once was flagged
/// 0.73 s "early" by its last word); the words that set a timing flag are
/// named.
pub fn judge_cue_timing(cues: &[Cue], heard: &[Word], fps: f64) -> Vec<Value> {
    if cues.is_empty() || heard.is_empty() {
        return vec![];
    }
    let half = 0.5 / fps.max(1.);
    // Every cue's words in order, as the meant words.
    let mut owner: Vec<(usize, usize)> = vec![];
    let mut meant: Vec<Meant> = vec![];
    for (k, c) in cues.iter().enumerate() {
        for (i, (t, at)) in c.words.iter().enumerate() {
            owner.push((k, i));
            meant.push(Meant { text: t.clone(), at: *at });
        }
    }
    let (_, matched) = diff_all(&meant, heard, false);
    let mut findings = vec![];
    // Per cue: (its word index, heard start, heard end).
    let mut said_at: Vec<Vec<(usize, f64, f64)>> = vec![vec![]; cues.len()];
    for (m, h) in matched.iter().enumerate() {
        if let Some(h) = h {
            let (k, i) = owner[m];
            said_at[k].push((i, heard[*h].start, heard[*h].end));
        }
    }
    for (k, c) in cues.iter().enumerate() {
        let said = &said_at[k];
        // Too few of its words found to say when it is said.
        if said.is_empty() || said.len() * 2 < c.words.len() {
            continue;
        }
        let tol = SYNC + (SYNC_SHARE * (c.end - c.start - 1.).max(0.)).min(SYNC_MOST - SYNC) + half;
        let (first, last) = (said[0], said[said.len() - 1]);
        let word = |i: usize| c.words.get(i).map_or("", |w| w.0.as_str());
        // Its start against its first word said, its end against its last
        // word's end: only when those words are the ones heard.
        let early_or_late = (first.0 == 0).then(|| c.start - first.1).filter(|d| d.abs() > tol);
        let cut_short = (last.0 + 1 == c.words.len()).then(|| c.end - last.2).filter(|d| *d < -tol);
        if let Some(d) = early_or_late {
            let when = if d < 0. { "before" } else { "after" };
            findings.push(json!({"kind": "caption-out-of-sync", "rank": "blocking", "time": r2(c.start),
                "message": format!("The caption “{}” shows {:.2} s {when} its first word “{}” is said in the file ({:.2} s; {:.2} s allowed for a cue this long). Time the cues from the edit's own words (pm.captions.generate with fromEdit), or move this cue.", c.text, d.abs(), word(first.0), r2(first.1), tol),
                "expected": c.text, "offset": r2(d), "word": word(first.0), "said": r2(first.1)}));
        } else if let Some(d) = cut_short {
            findings.push(json!({"kind": "caption-out-of-sync", "rank": "blocking", "time": r2(c.end),
                "message": format!("The caption “{}” is gone {:.2} s before its last word “{}” ends in the file ({:.2} s; {:.2} s allowed for a cue this long). Time the cues from the edit's own words (pm.captions.generate with fromEdit), or move this cue.", c.text, d.abs(), word(last.0), r2(last.2), tol),
                "expected": c.text, "offset": r2(d), "word": word(last.0), "said": r2(last.2)}));
        }
        // Still up while the next cue's words are said.
        if let Some(next) = said_at.get(k + 1).and_then(|n| n.first()).map(|n| n.1)
            && c.end > next + tol
            && c.end > last.2 + tol
        {
            findings.push(json!({"kind": "caption-stale", "rank": "blocking", "time": r2(next),
                "message": format!("The caption “{}” is still up at {:.2} s, while the next cue's words are said (its own end at {:.2} s).", c.text, r2(next), r2(last.2)),
                "expected": c.text}));
        }
    }
    // Heard words with no caption up while said: a run long enough to read.
    // A word said under a cue is captioned, whatever the cue's words (w262:
    // subtitles in another language match no heard word, and a long run
    // whose middle fell between two cues was called uncaptioned).
    let covered = |t: f64| cues.iter().any(|c| c.start <= t && t < c.end);
    let mut shown: Vec<bool> = heard.iter().map(|w| covered((w.start + w.end) / 2.)).collect();
    for h in matched.iter().flatten() {
        shown[*h] = true;
    }
    let mut k = 0;
    while k < heard.len() {
        if shown[k] || pm_transcribe::perception::is_filler(heard[k].text.trim()) {
            k += 1;
            continue;
        }
        let mut e = k;
        while e + 1 < heard.len() && !shown[e + 1] {
            e += 1;
        }
        let words: Vec<&str> = heard[k..=e].iter().map(|w| w.text.trim()).filter(|t| !pm_transcribe::perception::is_filler(t)).collect();
        if heard[e].end - heard[k].start >= UNCAPTIONED && words.len() >= 2 {
            findings.push(json!({"kind": "caption-missing", "rank": "blocking", "time": r2(heard[k].start),
                "message": format!("“{}” is said at {:.2}–{:.2} s in the file with no caption.", words.join(" "), r2(heard[k].start), r2(heard[e].end)),
                "expected": words.join(" ")}));
        }
        k = e + 1;
    }
    findings
}

/// The frames to read for captions, each at full opacity (w261: frames in a
/// cue's fade read as half a caption, and blocked): a cue's first and last
/// fully opaque frames and its middle, and the middle of a gap between cues
/// long enough to see. Each with the words that should show then (a word
/// animation shows a word once revealed; otherwise the whole cue shows) and
/// the cue it belongs to (`None`: no caption should show). Times are frame
/// middles, so the decoder lands on the frame meant.
fn frame_plan(cues: &[Cue], fps: f64) -> Vec<(f64, Option<usize>, Vec<String>)> {
    let fps = fps.max(1.);
    let frame = 1. / fps;
    let mut out: Vec<(f64, Option<usize>, Vec<String>)> = vec![];
    let shown_at = |c: &Cue, t: f64| -> Vec<String> {
        c.words
            .iter()
            .filter(|(_, at)| !c.word_by_word || *at <= t - WORD_REVEAL)
            .flat_map(|(w, _)| crate::captions_seen::tokens(w))
            .collect()
    };
    let middle_of = |k: f64| (k + 0.5) / fps;
    for (k, c) in cues.iter().enumerate() {
        // Frames shown wholly inside the cue at full opacity: frame n shows
        // n/fps (the cue is up for start <= t < end).
        let lo = c.opaque.0.max(c.start);
        let hi = c.opaque.1.min(c.end);
        let (first, last) = ((lo * fps - 1e-6).ceil(), ((hi * fps) - 1e-6).ceil() - 1.);
        if last < first {
            continue;
        }
        let mut frames = vec![first, ((first + last) / 2.).floor(), last];
        frames.dedup();
        for n in frames {
            let t = middle_of(n);
            // A word animation reveals the cue a word at a time: its first
            // frame may show too little to read; the middle and end do.
            let words = shown_at(c, n / fps);
            if words.iter().map(|w| w.chars().count()).sum::<usize>() < 2 || out.iter().any(|(x, _, _)| (x - t).abs() < frame / 2.) {
                continue;
            }
            out.push((t, Some(k), words));
        }
        if let Some(next) = cues.get(k + 1)
            && next.start - c.end >= 0.3
        {
            out.push((middle_of((((c.end + next.start) / 2.) * fps).floor()), None, vec![]));
        }
    }
    if out.len() > MOST_FRAMES {
        let n = out.len();
        out = (0..MOST_FRAMES).map(|i| out[i * (n - 1) / (MOST_FRAMES - 1)].clone()).collect();
    }
    out
}

/// Judges one frame's text against what should show: the cue's words
/// there (missing, cut off), another cue's words (stale, or shown early),
/// or a caption where none should be.
fn judge_frame(cues: &[Cue], at: f64, cue: Option<usize>, want: &[String], lines: &[(String, [f64; 4])]) -> Option<Value> {
    let read: Vec<String> = lines.iter().flat_map(|(t, _)| crate::captions_seen::tokens(t)).collect();
    let time = r2(at);
    let said = lines.iter().map(|(t, _)| t.as_str()).collect::<Vec<_>>().join(" / ");
    let in_cue = |k: usize, r: &str| cues[k].words.iter().any(|(w, _)| crate::captions_seen::tokens(w).iter().any(|x| crate::captions_seen::same_word(x, r)));
    // Words of a neighbouring cue that this frame shouldn't show.
    let neighbours: Vec<usize> = match cue {
        Some(k) => [k.checked_sub(1), Some(k + 1)].into_iter().flatten().filter(|&n| n < cues.len()).collect(),
        None => cues.iter().enumerate().filter(|(_, c)| (c.start - at).abs() < 2. || (c.end - at).abs() < 2.).map(|(n, _)| n).collect(),
    };
    let ghost: Vec<&String> = read
        .iter()
        .filter(|r| r.chars().count() >= 2 && !cue.is_some_and(|k| in_cue(k, r)) && neighbours.iter().any(|&n| in_cue(n, r)))
        .collect();
    match cue {
        Some(k) => {
            // A lone letter or digit is past what text recognition reads
            // reliably: the longer words decide.
            let long: Vec<&String> = want.iter().filter(|w| w.chars().count() >= 2).collect();
            let want: Vec<&String> = if long.is_empty() { want.iter().collect() } else { long };
            let seen = want.iter().filter(|w| read.iter().any(|r| crate::captions_seen::same_word(w, r))).count();
            if seen == 0 || seen * 2 < want.len() {
                return Some(json!({"kind": "caption-missing", "rank": "blocking", "time": time, "expected": cues[k].text, "read": said,
                    "message": if said.is_empty() { format!("No caption in the file at {time:.2} s: the project shows “{}” there.", cues[k].text) } else { format!("The file at {time:.2} s reads “{said}”, not the caption “{}” the project shows there.", cues[k].text) }}));
            }
            let cut = lines.iter().any(|(t, b)| crate::captions_seen::tokens(t).iter().any(|r| in_cue(k, r)) && (b[0] < 0.005 || b[1] < 0.005 || b[2] > 0.995 || b[3] > 0.995));
            if cut {
                return Some(json!({"kind": "caption-cut-off", "rank": "blocking", "time": time, "expected": cues[k].text, "read": said,
                    "message": format!("The caption “{}” runs off the frame in the file at {time:.2} s.", cues[k].text)}));
            }
            (!ghost.is_empty()).then(|| json!({"kind": "caption-ghost", "rank": "blocking", "time": time, "expected": cues[k].text, "read": said,
                "message": format!("The file at {time:.2} s shows “{}” beside the caption “{}”: words of another cue on screen with it.", ghost.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(" "), cues[k].text)}))
        }
        None => (!ghost.is_empty()).then(|| json!({"kind": "caption-stale", "rank": "blocking", "time": time, "read": said,
            "message": format!("The file at {time:.2} s shows “{said}” between cues, where no caption should be.")})),
    }
}

/// A blocking word finding the ears agree on is held to the letters too
/// (the listener's test, w233): the meant words forced onto the file's
/// sound there, against the same words in their own recording. Letters
/// that fit nearly as well as in the recording are in the file (a quieter
/// voice both ears pass over): worth a listen, not blocking.
fn letters_heard(plan: &Plan, pcm: &[f32], f: &mut Value) {
    use pm_transcribe::listen::DROP;
    const RATE: f64 = 16_000.;
    if f["rank"] != "blocking" || !matches!(f["kind"].as_str(), Some("words-missing" | "words-clipped" | "words-garbled")) {
        return;
    }
    let idx: Vec<usize> = f["words"].as_array().into_iter().flatten().filter_map(|v| v.as_u64().map(|v| v as usize)).collect();
    let (Some(&first), Some(&last)) = (idx.first(), idx.last()) else { return };
    let Some(aligner) = crate::transcription::word_aligner() else { return };
    // The words with two neighbours either side, so the forced alignment
    // has the same anchors in the file and in the recording; only the
    // words in question are scored.
    let (lo, hi) = (first.saturating_sub(2), (last + 2).min(plan.meant.len() - 1));
    let texts: Vec<&str> = (lo..=hi).map(|i| plan.meant[i].text.as_str()).collect();
    let score = |fits: Vec<Option<align::LetterFit>>| -> Option<f32> {
        let s: Vec<f32> = fits.into_iter().enumerate().filter(|(k, _)| (first..=last).contains(&(lo + k))).filter_map(|(_, x)| x).map(|x| x.score).collect();
        (!s.is_empty()).then(|| s.iter().sum::<f32>() / s.len() as f32)
    };
    let span = f["span"].as_array().map(|a| (a[0].as_f64().unwrap_or(0.), a[1].as_f64().unwrap_or(0.))).unwrap_or((0., 0.));
    let (a, b) = (span.0.min(plan.meant[lo].at) - 0.3, span.1.max(plan.meant[hi].at) + 0.6);
    let (i, k) = (((a.max(0.)) * RATE) as usize, ((b * RATE) as usize).min(pcm.len()));
    if k <= i {
        return;
    }
    let Some(in_file) = score(align::letter_fits(&aligner.emissions(&pcm[i..k]), &texts)) else { return };
    let (Some(s0), Some(s1)) = (plan.sources.get(lo), plan.sources.get(hi)) else { return };
    // Neighbours from another media (or far apart in the source) leave
    // the recording's window to the words' own media.
    let (s0, s1) = if s0.0 == s1.0 && s1.2 - s0.1 < 8. { (s0, s1) } else { (&plan.sources[first], &plan.sources[last]) };
    let Some(own) = crate::dialogue::pcm(&s0.0, (s0.1 - 0.3).max(0.), s1.2 + 0.3) else { return };
    let Some(recorded) = score(align::letter_fits(&aligner.emissions(&own), &texts)) else { return };
    f["letters"] = json!({"file": (f64::from(in_file) * 100.).round() / 100., "recording": (f64::from(recorded) * 100.).round() / 100.});
    if in_file >= recorded - DROP {
        f["rank"] = json!("listen");
        f["message"] = json!(format!("{} Both ears pass over it, but its letters are in the file's sound about as well as in its own recording (a quieter voice?): listen.", f["message"].as_str().unwrap_or("")));
    }
}

/// Reads the written file at `path` back against `plan` (`size` its frame,
/// `fps` its rate): `{ ok, words, captions, findings }`, every blocking
/// finding first. `burned`: whether captions should be in the picture.
/// `cancel` ends it early, and so does a speech model busy with something
/// else: `skipped` then says why, and `ok` is null, neither passed nor
/// failed, unless what was read is already blocking.
pub fn check(path: &Path, plan: &Plan, size: (u32, u32), fps: f64, burned: bool, cancel: &AtomicBool) -> Value {
    let cancelled = || pm_transcribe::lifetime::closing() || cancel.load(Ordering::Acquire);
    let mut skipped: Option<&str> = None;
    let started = std::time::Instant::now();
    // Where the time goes (ms per step), said with the result (w261: the
    // export took 50–120 s after its last frame and nothing said why).
    let mut took = serde_json::Map::new();
    let lap = |took: &mut serde_json::Map<String, Value>, name: &str, since: std::time::Instant| {
        took.insert(name.into(), json!(since.elapsed().as_millis() as u64));
    };
    let mut ear: Vec<Word> = vec![];
    let mut second: Vec<Word> = vec![];
    let mut heard_error: Option<String> = None;
    // The caption frames are read while the sound is heard: neither waits
    // on the other.
    let frames = if burned && !plan.cues.is_empty() { frame_plan(&plan.cues, fps) } else { vec![] };
    let (pcm, read) = std::thread::scope(|scope| {
        let reading = (!frames.is_empty()).then(|| {
            let times: Vec<f64> = frames.iter().map(|f| f.0).collect();
            scope.spawn(move || {
                let at = std::time::Instant::now();
                (crate::captions_seen::read_frames(path, &times, size, cancel), at.elapsed().as_millis() as u64)
            })
        });
        let at = std::time::Instant::now();
        let pcm = if cancelled() { None } else { crate::dialogue::pcm(path, 0., plan.duration + 0.5) };
        lap(&mut took, "decode", at);
        match &pcm {
            _ if cancelled() => skipped = Some(CANCELLED),
            Some(pcm) if !pcm.is_empty() => {
                let at = std::time::Instant::now();
                match crate::transcription::hear_in_turn(pcm.clone(), cancel, TURN) {
                    Ok(Some(w)) => ear = w.into_iter().filter(|w| !w.text.trim().is_empty()).collect(),
                    Ok(None) => skipped = Some(NO_TURN),
                    Err(crate::transcription::Failure::Cancelled) => skipped = Some(CANCELLED),
                    Err(e) => heard_error = Some(format!("{e:?}")),
                }
                lap(&mut took, "hear", at);
                let at = std::time::Instant::now();
                if skipped.is_none() && let Some(aligner) = crate::transcription::word_aligner() {
                    let mut stream = aligner.stream();
                    // Fifteen seconds at a time, so a cancel is seen between.
                    for part in pcm.chunks(15 * 16_000).take_while(|_| !cancelled()) {
                        stream.push(part);
                    }
                    if cancelled() {
                        skipped = Some(CANCELLED);
                    } else {
                        let em = stream.finish();
                        // The speech model's words timed on the file itself.
                        align::refine(&em, &mut ear);
                        second = align::greedy(&em);
                    }
                }
                lap(&mut took, "align", at);
            }
            _ => heard_error = Some("the file has no sound to hear".into()),
        }
        let read = reading.and_then(|r| r.join().ok());
        (pcm, read)
    });
    if let Some((_, ms)) = &read {
        took.insert("frames".into(), json!(ms));
    }
    let unheard = skipped.map(str::to_owned).or(heard_error.map(|e| format!("the file's sound couldn't be heard: {e}")));
    let mut words = match &unheard {
        Some(why) => json!({"checked": false, "why": why}),
        None => judge_words(plan, &ear, &second),
    };
    if let (Some(pcm), Some(findings)) = (&pcm, words["findings"].as_array_mut()) {
        for f in findings.iter_mut() {
            letters_heard(plan, pcm, f);
        }
        for f in findings.iter_mut() {
            if let Some(o) = f.as_object_mut() {
                o.remove("words");
                o.remove("span");
            }
        }
    }
    // When each word is said, by the aligner's own letters where its free
    // decode hears the same word near the speech model's time.
    let timed: Vec<Word> = ear
        .iter()
        .map(|w| {
            let mine = pm_transcribe::spoken::spoken(&w.text).concat();
            match second.iter().find(|g| (g.start - w.start).abs() < 0.35 && !mine.is_empty() && verify::same_as(&mine, &g.text, true)) {
                Some(g) => Word { start: g.start, end: g.end, ..w.clone() },
                None => w.clone(),
            }
        })
        .collect();
    let mut caption_findings: Vec<Value> = if unheard.is_none() { judge_cue_timing(&plan.cues, &timed, fps) } else { vec![] };
    let mut frames_read = 0;
    let mut seen = 0;
    let mut cut = false;
    if let Some((read, _)) = read {
        frames_read = read.len();
        if frames_read < frames.len() && cancelled() {
            cut = true;
            skipped = Some(CANCELLED);
        }
        // A cue is missing when most of its frames read don't show it: text
        // recognition misses a styled word on one frame now and then.
        let mut misses: HashMap<usize, (usize, usize, Option<Value>)> = HashMap::new();
        for ((at, cue, want), lines) in frames.iter().zip(&read) {
            let f = judge_frame(&plan.cues, *at, *cue, want, lines);
            if let Some(k) = cue {
                let e = misses.entry(*k).or_default();
                e.0 += 1;
                if f.as_ref().is_some_and(|f| f["kind"] == "caption-missing") {
                    e.1 += 1;
                    e.2.get_or_insert(f.clone().unwrap_or_default());
                    continue;
                }
            }
            match f {
                Some(f) => caption_findings.push(f),
                None => seen += usize::from(cue.is_some()),
            }
        }
        let mut missing: Vec<(usize, Value)> = misses.into_iter().filter_map(|(k, (read, missed, f))| (missed * 2 > read).then_some((k, f?))).collect();
        missing.sort_by_key(|(k, _)| *k);
        caption_findings.extend(missing.into_iter().map(|(_, f)| f));
    }
    // One finding per cue and kind: the earliest.
    let mut kept: Vec<Value> = vec![];
    for f in caption_findings {
        let key = (f["kind"].clone(), f["expected"].clone());
        if f["expected"].is_null() || !kept.iter().any(|k| (k["kind"].clone(), k["expected"].clone()) == key) {
            kept.push(f);
        }
    }
    kept.sort_by(|a, b| a["time"].as_f64().unwrap_or(0.).total_cmp(&b["time"].as_f64().unwrap_or(0.)));
    // What wasn't looked at hasn't passed.
    let ok = |blocking: bool, whole: bool| if blocking { json!(false) } else if whole { json!(true) } else { Value::Null };
    let captions = json!({"cues": plan.cues.len(), "framesRead": frames_read, "seen": seen, "checked": frames_read, "findings": kept, "ok": ok(kept.iter().any(|f| f["rank"] == "blocking"), !cut)});
    let mut findings: Vec<Value> = words["findings"].as_array().cloned().unwrap_or_default();
    findings.extend(kept.iter().cloned());
    findings.sort_by_key(|f| if f["rank"] == "blocking" { 0 } else { 1 });
    let blocking = findings.iter().filter(|f| f["rank"] == "blocking").count();
    let mut result = json!({"ok": ok(blocking > 0, skipped.is_none()), "blocking": blocking, "words": words, "captions": captions, "findings": findings,
        "ms": started.elapsed().as_millis() as u64, "took": took});
    if let Some(why) = skipped {
        result["skipped"] = json!(why);
    }
    result
}

/// The note the agent and the person are told with the file when it fails,
/// or when the check was cut short before it found anything.
pub fn note(verified: &Value) -> Option<String> {
    let findings = verified["findings"].as_array()?;
    let blocking: Vec<&Value> = findings.iter().filter(|f| f["rank"] == "blocking").collect();
    let Some(first) = blocking.first() else {
        return verified["skipped"].as_str().map(|why| format!("The file is complete, but it wasn't fully checked against the edit: {why}."));
    };
    Some(format!(
        "Read back from the file: {} blocking problem{} (words heard against the edit's words, captions against when they are said). {}",
        blocking.len(),
        if blocking.len() == 1 { "" } else { "s" },
        first["message"].as_str().unwrap_or_default()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn w(text: &str, start: f64, end: f64) -> Word {
        Word { text: text.into(), start, end, confidence: None }
    }
    fn plan_from(words: &[(&str, f64)], joins: &[f64]) -> Plan {
        Plan { meant: words.iter().map(|(t, a)| Meant { text: (*t).into(), at: *a }).collect(), joins: joins.to_vec(), duration: 10., ..Plan::default() }
    }
    #[test]
    fn a_word_clipped_at_a_join_blocks_and_one_heard_off_away_from_joins_is_worth_a_listen() {
        // The five-tips edit as heard: "150,000" lost its head at the join
        // at 1.43 s; the read's times put the word at 1.0 s.
        let plan = plan_from(&[("of", 0.8), ("editing.", 1.0), ("150,000", 1.0), ("views,", 2.0), ("1", 2.3), ("million", 2.5), ("views,", 2.8)], &[1.43]);
        let ear = [w("of", 0.78, 0.88), w("editing.", 0.99, 1.34), w("80,000", 1.45, 1.9), w("views,", 1.95, 2.2), w("1", 2.3, 2.4), w("million", 2.45, 2.8), w("views", 2.85, 3.1)];
        let second = [w("of", 0.78, 0.88), w("editing", 0.99, 1.34), w("ty", 1.45, 1.6), w("thousand", 1.6, 1.9), w("views", 1.95, 2.2), w("one", 2.3, 2.4), w("milion", 2.45, 2.8), w("views", 2.85, 3.1)];
        let v = judge_words(&plan, &ear, &second);
        let f = v["findings"].as_array().unwrap();
        assert_eq!(f.len(), 1, "{v}");
        assert_eq!((f[0]["kind"].as_str(), f[0]["rank"].as_str(), f[0]["meant"].as_str()), (Some("words-clipped"), Some("blocking"), Some("150,000")));
        assert!(f[0]["message"].as_str().unwrap().contains("join at 1.43"), "{}", f[0]["message"]);
        // Heard differently away from any join, by both ears: a listen.
        let ear2 = [w("of", 0.78, 0.88), w("editing.", 0.99, 1.34), w("150,000", 1.45, 1.9), w("views,", 1.95, 2.2), w("1", 2.3, 2.4), w("billion", 2.45, 2.8), w("views", 2.85, 3.1)];
        let second2 = [w("of", 0.78, 0.88), w("editing", 0.99, 1.34), w("one", 1.45, 1.5), w("hundred", 1.5, 1.6), w("fifty", 1.6, 1.7), w("thousand", 1.7, 1.9), w("views", 1.95, 2.2), w("one", 2.3, 2.4), w("bilion", 2.45, 2.8), w("views", 2.85, 3.1)];
        let v = judge_words(&plan, &ear2, &second2);
        let f = v["findings"].as_array().unwrap();
        assert_eq!(f.len(), 1, "{v}");
        assert_eq!(f[0]["rank"], "listen");
        // One ear alone is counted, not listed.
        let v = judge_words(&plan, &ear, &second2);
        assert_eq!((v["findings"].as_array().unwrap().len(), v["unsure"].as_u64()), (0, Some(1)), "{v}");
    }
    #[test]
    fn a_cancelled_check_is_neither_passed_nor_failed_and_says_so() {
        let mut plan = plan_from(&[("hello", 0.5)], &[]);
        plan.cues = vec![Cue { text: "hello".into(), start: 0.5, end: 1.5, words: vec![("hello".into(), 0.5)], opaque: (0.5, 1.5), word_by_word: false }];
        // Cancelled as the file was finished: nothing of it is read.
        let v = check(Path::new("/nowhere/reel.mp4"), &plan, (1920, 1080), 30., true, &AtomicBool::new(true));
        assert_eq!((&v["ok"], v["blocking"].as_u64(), &v["captions"]["ok"]), (&Value::Null, Some(0), &Value::Null), "{v}");
        assert_eq!((v["words"]["checked"].as_bool(), v["words"]["why"].as_str()), (Some(false), Some(CANCELLED)), "{v}");
        assert_eq!(v["findings"], json!([]));
        assert_eq!(note(&v).unwrap(), "The file is complete, but it wasn't fully checked against the edit: the export was cancelled after its file was written.");
    }
    #[test]
    fn cues_are_held_against_when_their_words_are_said() {
        let cue = |text: &str, start: f64, end: f64, words: &[(&str, f64)]| Cue { text: text.into(), start, end, words: words.iter().map(|(t, a)| ((*t).into(), *a)).collect(), opaque: (start, end), word_by_word: false };
        // "1 million views," shown 0.3 s early; "6 million views," shown
        // while "1 million" is said; "I'm the king" never captioned.
        let cues = [
            cue("1 million views,", 2.02, 3.02, &[("1", 2.02), ("million", 2.46), ("views,", 2.88)]),
            cue("6 million views,", 3.02, 5.52, &[("6", 3.02), ("million", 3.9), ("views,", 4.78)]),
        ];
        let heard = [w("I'm", 0.15, 0.3), w("the", 0.3, 0.4), w("king", 0.42, 0.7), w("1", 2.32, 2.5), w("million", 2.55, 2.8), w("views", 2.85, 3.1), w("6", 3.6, 3.75), w("million", 3.95, 4.15), w("views", 4.2, 4.45)];
        let f = judge_cue_timing(&cues, &heard, 30.);
        let kinds: Vec<(&str, &str)> = f.iter().map(|x| (x["kind"].as_str().unwrap(), x["expected"].as_str().unwrap_or(""))).collect();
        assert!(kinds.contains(&("caption-out-of-sync", "1 million views,")), "{kinds:?}");
        assert!(kinds.contains(&("caption-out-of-sync", "6 million views,")), "{kinds:?}");
        assert!(kinds.contains(&("caption-missing", "I'm the king")), "{kinds:?}");
        // In sync within a fifth of a second: nothing.
        let good = [cue("1 million views,", 2.3, 3.6, &[("1", 2.32), ("million", 2.55), ("views,", 2.85)])];
        assert!(judge_cue_timing(&good, &heard[3..6], 30.).is_empty());
    }
    #[test]
    fn subtitles_in_another_language_caption_the_speech_under_them() {
        let cue = |text: &str, start: f64, end: f64| Cue { text: text.into(), start, end, words: text.split(' ').enumerate().map(|(i, t)| (t.into(), start + i as f64 * 0.3)).collect(), opaque: (start, end), word_by_word: false };
        // Spanish cues over English speech, a short gap between them that
        // the middle of the speech falls in; then speech with no cue.
        let cues = [cue("el clima espacial", 0., 2.45), cue("es parecido al clima", 2.55, 5.)];
        let heard = [w("so", 0.1, 0.3), w("space", 0.4, 0.8), w("weather", 0.9, 1.4), w("is", 1.5, 1.7), w("like", 1.8, 2.2), w("the", 2.3, 2.49),
            w("weather", 2.6, 3.), w("on", 3.1, 3.3), w("earth", 3.4, 3.9), w("and", 5.3, 5.5), w("then", 5.6, 5.9), w("more", 6., 6.4)];
        let f = judge_cue_timing(&cues, &heard, 30.);
        let missing: Vec<&str> = f.iter().filter(|x| x["kind"] == "caption-missing").map(|x| x["expected"].as_str().unwrap()).collect();
        assert_eq!(missing, ["and then more"], "{f:?}");
    }
    #[test]
    fn a_frame_with_another_cues_words_is_a_ghost_or_a_stale_cue() {
        let cue = |text: &str, start: f64, end: f64| Cue { text: text.into(), start, end, words: text.split_whitespace().enumerate().map(|(i, t)| (t.to_owned(), start + 0.1 * i as f64)).collect(), opaque: (start, end), word_by_word: false };
        let cues = [cue("60,000 likes.", 5.5, 6.0), cue("I know what", 6.2, 6.5)];
        let band = [0.2, 0.25, 0.8, 0.3];
        let want = |k: usize| cues[k].words.iter().flat_map(|(w, _)| crate::captions_seen::tokens(w)).collect::<Vec<_>>();
        assert!(judge_frame(&cues, 6.4, Some(1), &want(1), &[("I KNOW WHAT".into(), band)]).is_none());
        let ghost = judge_frame(&cues, 6.4, Some(1), &want(1), &[("60,000 LIKES. I KNOW WHAT".into(), band)]).unwrap();
        assert_eq!(ghost["kind"], "caption-ghost");
        assert_eq!(judge_frame(&cues, 6.4, Some(1), &want(1), &[]).unwrap()["kind"], "caption-missing");
        let stale = judge_frame(&cues, 6.1, None, &[], &[("60,000 LIKES.".into(), band)]).unwrap();
        assert_eq!(stale["kind"], "caption-stale");
    }
    #[test]
    fn a_long_cue_is_judged_by_its_span_and_names_the_word_that_set_it_off() {
        let cue = |text: &str, start: f64, end: f64| Cue { text: text.into(), start, end, words: text.split_whitespace().enumerate().map(|(i, t)| (t.to_owned(), start + 0.25 * i as f64)).collect(), opaque: (start, end), word_by_word: false };
        // A two-line cue shown with all its words at once, from its first
        // word to its last: no per-word lag counts (round 14: 0.73 s).
        let long = [cue("understand how these things change from the Sun and when they get to the Earth", 44.07, 47.3)];
        let said: Vec<Word> = long[0].text.split_whitespace().enumerate().map(|(i, t)| w(t, 44.1 + 0.2 * i as f64, 44.28 + 0.2 * i as f64)).collect();
        assert!(judge_cue_timing(&long, &said, 29.97).is_empty(), "{:?}", judge_cue_timing(&long, &said, 29.97));
        // The same cue shown 0.6 s after its first word: flagged, naming it.
        let late = [cue("understand how these things change from the Sun and when they get to the Earth", 44.7, 47.3)];
        let f = judge_cue_timing(&late, &said, 29.97);
        assert_eq!(f.len(), 1, "{f:?}");
        assert_eq!((f[0]["word"].as_str(), f[0]["said"].as_f64()), (Some("understand"), Some(44.1)), "{f:?}");
        // Gone 0.5 s before its last word ends.
        let short = [cue("understand how these things change from the Sun and when they get to the Earth", 44.07, 46.7)];
        let f = judge_cue_timing(&short, &said, 29.97);
        assert_eq!((f.len(), f[0]["word"].as_str()), (1, Some("Earth")), "{f:?}");
    }
    #[test]
    fn caption_frames_are_read_at_full_opacity() {
        // A cinematic cue fading 0.25 s in and out: no frame read in a fade.
        let layer = json!({"type": "captions", "from": 0, "dur": 20, "p": {"opacity": {"v": 100, "kf": [{"t": 2.0, "v": 0}, {"t": 2.25, "v": 100}, {"t": 4.75, "v": 100}, {"t": 5.0, "v": 0}]}},
            "d": {"style": {"wordAnimation": "none"}, "cues": [{"start": 2.0, "end": 5.0, "text": "us here at Earth.", "words": [{"text": "us", "start": 2.0}, {"text": "here", "start": 2.3}, {"text": "at", "start": 2.6}, {"text": "Earth.", "start": 2.8}]}]}});
        let cues = cues_of(&json!({"layers": [layer]}), 0., 20.);
        assert_eq!(cues.len(), 1);
        assert!((cues[0].opaque.0 - 2.2475).abs() < 1e-3 && (cues[0].opaque.1 - 4.7525).abs() < 1e-3, "{:?}", cues[0].opaque);
        let frames = frame_plan(&cues, 30.);
        assert_eq!(frames.len(), 3, "{frames:?}");
        for (t, k, words) in &frames {
            // Frame n shows n/30 s: read at its middle.
            let shows = t - 0.5 / 30.;
            assert!(shows >= cues[0].opaque.0 && shows <= cues[0].opaque.1, "{frames:?}");
            assert_eq!(*k, Some(0));
            // The whole cue shows at once: every word is expected.
            assert_eq!(words.len(), 4, "{frames:?}");
        }
    }
}
