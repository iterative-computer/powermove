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
    sync::{Arc, atomic::AtomicBool},
};

/// A disagreement this near a join (seconds) is the join's.
const AT_JOIN: f64 = 0.3;
/// A cue that shows more than this before or after its words are heard
/// (seconds, plus half a frame) is out of sync.
const SYNC: f64 = 0.2;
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
    /// Its words and when each appears.
    pub words: Vec<(String, f64)>,
}
/// What the file should hold, worked out from the project before the
/// encode: the words the edit keeps, its joins and its cues, in file
/// seconds.
#[derive(Clone, Debug, Default)]
pub struct Plan {
    pub meant: Vec<Meant>,
    pub joins: Vec<f64>,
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
fn pieces(comp: &Value, originals: &std::collections::BTreeMap<String, PathBuf>) -> Vec<(PathBuf, crate::dialogue::Linear)> {
    let layers = comp["layers"].as_array().cloned().unwrap_or_default();
    let ids: Vec<String> = layers
        .iter()
        .filter(|l| l["enabled"] != false && l["hidden"] != true && l["on"] != false)
        .filter(|l| l["type"] == "audio" || l["d"]["embeddedAudio"] != false)
        .filter_map(|l| l["id"].as_str().map(str::to_owned))
        .collect();
    crate::captions_generate::targets(comp, &ids)
        .into_iter()
        .filter_map(|t| {
            let (trim, speed) = t.linear?;
            Some((originals.get(&t.asset)?.clone(), crate::dialogue::Linear { from: t.from, dur: t.dur, trim, speed }))
        })
        .collect()
}

/// The plan for an export of `start..end` (composition seconds) of `comp`,
/// with each media's words from `words` (its kept reading; a media with
/// none is `unread`).
pub fn plan_of(
    comp: &Value,
    pieces: &[(PathBuf, crate::dialogue::Linear)],
    words: &HashMap<PathBuf, Arc<crate::dialogue::Reading>>,
    start: f64,
    end: f64,
) -> Plan {
    let mut plan = Plan { duration: (end - start).max(0.), ..Plan::default() };
    let mut meant: Vec<Meant> = vec![];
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
            if mid <= lo || mid >= hi {
                continue;
            }
            let at = c.composition(w.start.max(lo));
            if at < start - 1e-3 || at >= end {
                continue;
            }
            let text = w.text.trim().to_owned();
            // A picture and its separated sound play the same words once.
            if meant.iter().any(|m| (m.at - (at - start)).abs() < 0.02 && m.text == text) {
                continue;
            }
            meant.push(Meant { text, at: at - start });
        }
    }
    meant.sort_by(|a, b| a.at.total_cmp(&b.at));
    plan.meant = meant;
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
            out.push(Cue { text, start: a - start, end: b - start, words });
        }
    }
    out.sort_by(|a, b| a.start.total_cmp(&b.start));
    out
}

/// The plan for exporting `start..end` of `comp` from `published`, with the
/// kept readings of its media.
pub fn plan(published: &pm_kernel::Published, profile: &Path, comp: &Value, start: f64, end: f64) -> Plan {
    let originals = crate::captions_generate::originals(published, profile);
    let pieces = pieces(comp, &originals);
    let mut words = HashMap::new();
    for (path, _) in &pieces {
        if !words.contains_key(path)
            && let Some(r) = crate::dialogue::kept_reading(path, profile)
        {
            words.insert(path.clone(), r);
        }
    }
    plan_of(comp, &pieces, &words, start, end)
}

/// A disagreement's words, said.
fn quoted(m: &Mismatch) -> String {
    match m.kind {
        Kind::Missing => format!("“{}” is not heard", m.said),
        Kind::Clipped => format!("“{}” is clipped (heard “{}”)", m.said, m.instead),
        Kind::Garbled => format!("“{}” comes out as “{}”", m.said, m.instead),
        Kind::Extra => format!("“{}” plays, a word the edit doesn't keep", m.instead),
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
        let both = second.is_empty() || overlaps(m, &other);
        if !both {
            unsure += 1;
            continue;
        }
        let join = plan.joins.iter().copied().find(|&j| m.start - AT_JOIN <= j && j <= m.end + AT_JOIN);
        let time = r2(m.start);
        let (rank, message) = match join {
            Some(j) => ("blocking", format!("The file at {time:.2} s: {} at the join at {:.2} s.", quoted(m), r2(j))),
            None => ("listen", format!("The file at {time:.2} s: {}; no join is there, so it may be the read's word: listen.", quoted(m))),
        };
        findings.push(json!({"kind": format!("words-{}", serde_json::to_value(m.kind).ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default()),
            "rank": rank, "message": message, "time": time, "meant": m.said, "heard": m.instead, "join": join.map(r2)}));
    }
    let heard_text = ear.iter().map(|w| w.text.trim()).collect::<Vec<_>>().join(" ");
    json!({"checked": true, "meant": plan.meant.len(), "heard": ear.len(), "findings": findings, "unsure": unsure,
        "text": heard_text.chars().take(600).collect::<String>()})
}

/// The captions check against the heard words: each cue's words found
/// among the words heard in the file (by text), and the cue held against
/// when they are said (in sync, no stale cue), and the heard words no cue
/// shows.
pub fn judge_cue_timing(cues: &[Cue], heard: &[Word], fps: f64) -> Vec<Value> {
    if cues.is_empty() || heard.is_empty() {
        return vec![];
    }
    let slack = SYNC + 0.5 / fps.max(1.);
    // Every cue's words in order, as the meant words.
    let mut owner: Vec<usize> = vec![];
    let mut meant: Vec<Meant> = vec![];
    for (k, c) in cues.iter().enumerate() {
        for (t, at) in &c.words {
            owner.push(k);
            meant.push(Meant { text: t.clone(), at: *at });
        }
    }
    let (_, matched) = diff_all(&meant, heard, false);
    let mut findings = vec![];
    let mut said_at: Vec<Vec<(f64, f64, f64)>> = vec![vec![]; cues.len()];
    for (i, h) in matched.iter().enumerate() {
        if let Some(h) = h {
            said_at[owner[i]].push((meant[i].at, heard[*h].start, heard[*h].end));
        }
    }
    for (k, c) in cues.iter().enumerate() {
        let said = &said_at[k];
        let Some(&(_, first_said, _)) = said.first() else { continue };
        let last_said = said.iter().map(|s| s.2).fold(f64::NEG_INFINITY, f64::max);
        // Each word against when it is said; the cue by its worst word.
        let worst = said.iter().map(|(shown, heard, _)| shown - heard).max_by(|a, b| a.abs().total_cmp(&b.abs())).unwrap_or(0.);
        if worst.abs() > slack {
            let (by, when) = (worst.abs(), if worst < 0. { "before" } else { "after" });
            findings.push(json!({"kind": "caption-out-of-sync", "rank": "blocking", "time": r2(c.start),
                "message": format!("The caption “{}” shows its words up to {by:.2} s {when} they are said in the file (said from {:.2} s). Time the cues from the edit's own words (pm.captions.generate with fromEdit), or move this cue.", c.text, r2(first_said)),
                "expected": c.text, "offset": r2(worst)}));
        }
        // Still up while the next cue's words are said.
        if let Some(next) = said_at.get(k + 1).and_then(|n| n.first()).map(|n| n.1)
            && c.end > next + slack
            && c.end > last_said + slack
        {
            findings.push(json!({"kind": "caption-stale", "rank": "blocking", "time": r2(next),
                "message": format!("The caption “{}” is still up at {:.2} s, while the next cue's words are said (its own end at {:.2} s).", c.text, r2(next), r2(last_said)),
                "expected": c.text}));
        }
    }
    // Heard words no cue shows: a run long enough to read.
    let mut shown = vec![false; heard.len()];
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
        let covered = |t: f64| cues.iter().any(|c| c.start <= t && t < c.end);
        let words: Vec<&str> = heard[k..=e].iter().map(|w| w.text.trim()).filter(|t| !pm_transcribe::perception::is_filler(t)).collect();
        let mid = (heard[k].start + heard[e].end) / 2.;
        if heard[e].end - heard[k].start >= UNCAPTIONED && words.len() >= 2 && !covered(mid) {
            findings.push(json!({"kind": "caption-missing", "rank": "blocking", "time": r2(heard[k].start),
                "message": format!("“{}” is said at {:.2}–{:.2} s in the file with no caption.", words.join(" "), r2(heard[k].start), r2(heard[e].end)),
                "expected": words.join(" ")}));
        }
        k = e + 1;
    }
    findings
}

/// The frames to read for captions: just after each cue's first word
/// appears, just before it ends (all its words), and between cues apart
/// by enough to see. Each with the words that should show then and the
/// cue it belongs to (`None`: no caption should show).
fn frame_plan(cues: &[Cue], fps: f64) -> Vec<(f64, Option<usize>, Vec<String>)> {
    let frame = 1. / fps.max(1.);
    let mut out: Vec<(f64, Option<usize>, Vec<String>)> = vec![];
    let shown_at = |c: &Cue, t: f64| -> Vec<String> {
        c.words.iter().filter(|(_, at)| *at <= t - 0.1).flat_map(|(w, _)| crate::captions_seen::tokens(w)).collect()
    };
    for (k, c) in cues.iter().enumerate() {
        let first = c.words.first().map_or(c.start, |w| w.1).max(c.start);
        let early = (first + 0.12).min(c.end - frame);
        let late = c.end - 1.5 * frame;
        for t in [early, late] {
            if t > c.start && !out.iter().any(|(x, _, _)| (x - t).abs() < frame) {
                let words = shown_at(c, t);
                if !words.is_empty() {
                    out.push((t, Some(k), words));
                }
            }
        }
        if let Some(next) = cues.get(k + 1)
            && next.start - c.end >= 0.3
        {
            out.push(((c.end + next.start) / 2., None, vec![]));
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

/// Reads the written file at `path` back against `plan` (`size` its frame,
/// `fps` its rate): `{ ok, words, captions, findings }`, every blocking
/// finding first. `burned`: whether captions should be in the picture.
pub fn check(path: &Path, plan: &Plan, size: (u32, u32), fps: f64, burned: bool) -> Value {
    let started = std::time::Instant::now();
    let mut ear: Vec<Word> = vec![];
    let mut second: Vec<Word> = vec![];
    let mut heard_error: Option<String> = None;
    let pcm = crate::dialogue::pcm(path, 0., plan.duration + 0.5);
    match &pcm {
        Some(pcm) if !pcm.is_empty() => {
            match crate::transcription::hear(pcm.clone(), Arc::new(AtomicBool::new(false))) {
                Ok(w) => ear = w.into_iter().filter(|w| !w.text.trim().is_empty()).collect(),
                Err(e) => heard_error = Some(format!("{e:?}")),
            }
            if let Some(aligner) = crate::transcription::word_aligner() {
                let em = aligner.emissions(pcm);
                // The speech model's words timed on the file itself.
                align::refine(&em, &mut ear);
                second = align::greedy(&em);
            }
        }
        _ => heard_error = Some("the file has no sound to hear".into()),
    }
    let words = match &heard_error {
        Some(e) => json!({"checked": false, "why": format!("the file's sound couldn't be heard: {e}")}),
        None => judge_words(plan, &ear, &second),
    };
    let mut caption_findings: Vec<Value> = if heard_error.is_none() { judge_cue_timing(&plan.cues, &ear, fps) } else { vec![] };
    let mut frames_read = 0;
    let mut seen = 0;
    if burned && !plan.cues.is_empty() {
        let frames = frame_plan(&plan.cues, fps);
        let times: Vec<f64> = frames.iter().map(|f| f.0).collect();
        let read = crate::captions_seen::read_frames(path, &times, size);
        frames_read = read.len();
        for ((at, cue, want), lines) in frames.iter().zip(&read) {
            match judge_frame(&plan.cues, *at, *cue, want, lines) {
                Some(f) => caption_findings.push(f),
                None => seen += usize::from(cue.is_some()),
            }
        }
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
    let captions = json!({"cues": plan.cues.len(), "framesRead": frames_read, "seen": seen, "checked": frames_read, "findings": kept, "ok": !kept.iter().any(|f| f["rank"] == "blocking")});
    let mut findings: Vec<Value> = words["findings"].as_array().cloned().unwrap_or_default();
    findings.extend(kept.iter().cloned());
    findings.sort_by_key(|f| if f["rank"] == "blocking" { 0 } else { 1 });
    let blocking = findings.iter().filter(|f| f["rank"] == "blocking").count();
    json!({"ok": blocking == 0, "blocking": blocking, "words": words, "captions": captions, "findings": findings,
        "ms": started.elapsed().as_millis() as u64})
}

/// The note the agent and the person are told with the file when it fails.
pub fn note(verified: &Value) -> Option<String> {
    let findings = verified["findings"].as_array()?;
    let blocking: Vec<&Value> = findings.iter().filter(|f| f["rank"] == "blocking").collect();
    let first = blocking.first()?;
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
    fn cues_are_held_against_when_their_words_are_said() {
        let cue = |text: &str, start: f64, end: f64, words: &[(&str, f64)]| Cue { text: text.into(), start, end, words: words.iter().map(|(t, a)| ((*t).into(), *a)).collect() };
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
    fn a_frame_with_another_cues_words_is_a_ghost_or_a_stale_cue() {
        let cue = |text: &str, start: f64, end: f64| Cue { text: text.into(), start, end, words: text.split_whitespace().enumerate().map(|(i, t)| (t.to_owned(), start + 0.1 * i as f64)).collect() };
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
}
