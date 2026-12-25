//! What one side added where the other had closed or opened a gap.
//!
//! A ripple moves everything after a point by one amount, and is stored as a
//! new start for each clip. What the other side put there meanwhile stays
//! behind, late against the picture it was placed for. Whether it moves too
//! is one question, and moving is already chosen.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap};

use pm_model::json::{JsonSlice, parse, to_canonical_string};
use pm_model::merge::{self, Choice, Conflict, ConflictKind, MergeError};
use pm_model::shared_tree::Files;
use pm_model::{Map, Value};

use super::cuts::near;
use super::{comp_file, keys_under, layer_at};
use crate::commands::{timing, values};

/// A clip's time and track.
#[derive(Clone)]
struct Clip {
    from: f64,
    dur: f64,
    /// Its group, the kind of track and its number.
    track: String,
}

type Clips = BTreeMap<String, Clip>;

impl Clip {
    fn of(layer: &Value) -> Clip {
        let num = |key| values::num(layer, key).unwrap_or(0.);
        Clip {
            from: num("from"),
            dur: num("dur"),
            track: format!("{:?}", timing::track_of(layer)),
        }
    }
}

/// What says when a clip plays, and on which track; nothing for a group.
fn times(files: &Files, path: &str) -> Result<Option<Value>, MergeError> {
    const TIMES: [&str; 7] = [
        "type",
        "group",
        "from",
        "dur",
        "track",
        "transitionIn",
        "transitionOut",
    ];
    let read = |bytes: &[u8]| {
        let file = JsonSlice::of(std::str::from_utf8(bytes).ok()?);
        let mut record = Map::new();
        for (key, value) in file.enter("value")?.members()? {
            let name = key.as_str().unwrap_or_default();
            if name == "d" {
                let fades = value.members().unwrap_or_default().into_iter();
                let fades = fades.filter(|(key, _)| key == "fadeIn" || key == "fadeOut");
                let fades = fades.map(|(key, fade)| Some((key, parse(fade.as_str()).ok()?)));
                record.insert(key, Value::Object(fades.collect::<Option<Map>>()?));
            } else if TIMES.contains(&name) {
                record.insert(key, parse(value.as_str()).ok()?);
            }
        }
        Some(Value::Object(record))
    };
    let layer = read(&files[path]).ok_or_else(|| MergeError::Malformed(path.to_owned()))?;
    Ok((values::text(&layer, "type") != Some("group")).then_some(layer))
}

/// The clips of a composition, by path. A file `like` has too isn't read
/// again.
fn clips<T: Clone>(
    files: &Files,
    comp: &str,
    like: Option<(&Files, &BTreeMap<String, T>)>,
    of: impl Fn(&Value) -> T,
) -> Result<BTreeMap<String, T>, MergeError> {
    let mut out = BTreeMap::new();
    for path in keys_under(files, &format!("comps/{comp}/layers/")) {
        let clip = match like {
            Some((other, known)) if other.get(&path) == files.get(&path) => {
                known.get(&path).cloned()
            }
            _ => times(files, &path)?.as_ref().map(&of),
        };
        out.extend(clip.map(|clip| (path, clip)));
    }
    Ok(out)
}

/// The compositions where `files` has a clip `was` doesn't have, or has in
/// another place. Only what differs is read: that is most often a few files.
fn moved_in(files: &Files, was: &Files) -> Result<BTreeSet<String>, MergeError> {
    let place = |files: &Files, path: &str| -> Result<_, MergeError> {
        let layer = times(files, path)?;
        Ok(layer.map(|layer| (values::num(&layer, "from"), Spot::of(&layer))))
    };
    let mut out = BTreeSet::new();
    for (path, bytes) in files {
        let Some((comp, _)) = layer_at(path) else {
            continue;
        };
        let before = was.get(path);
        if before == Some(bytes) || out.contains(comp) {
            continue;
        }
        let now = place(files, path)?;
        if now.is_some() && (before.is_none() || place(was, path)? != now) {
            out.insert(comp.to_owned());
        }
    }
    Ok(out)
}

/// Where a clip is, for what it meets.
#[derive(Clone, PartialEq)]
struct Spot {
    /// Its group and the kind of its track.
    row: String,
    track: f64,
    span: (f64, f64),
}

impl Spot {
    fn of(layer: &Value) -> Spot {
        let (row, track) = timing::track_of(layer);
        let row = row.unwrap_or_default();
        Spot {
            row,
            track,
            span: timing::held_span(layer),
        }
    }

    fn meets(&self, other: &Spot) -> bool {
        self.span.0 < other.span.1 - 1e-5
            && other.span.0 < self.span.1 - 1e-5
            && self.track == other.track
            && self.row == other.row
    }
}

/// Gives a clip that meets another on its track, as neither side had them,
/// the next free one: of a new clip and one that was there, the new one.
pub(super) fn apart(sides: &[Cow<'_, Files>; 2], out: &mut Files) -> Result<(), MergeError> {
    let differ = [moved_in(out, &sides[0])?, moved_in(out, &sides[1])?];
    for comp in differ[0].intersection(&differ[1]) {
        apart_in(sides, out, comp)?;
    }
    Ok(())
}

fn apart_in(
    [ours, theirs]: &[Cow<'_, Files>; 2],
    out: &mut Files,
    comp: &str,
) -> Result<(), MergeError> {
    let now = clips(out, comp, None, Spot::of)?;
    let sides = [
        clips(ours, comp, Some((&*out, &now)), Spot::of)?,
        clips(theirs, comp, Some((&*out, &now)), Spot::of)?,
    ];
    let mut now: Vec<(String, Spot)> = now.into_iter().collect();
    let mut moved = BTreeSet::new();
    for a in 0..now.len() {
        if sides
            .iter()
            .all(|side| side.get(&now[a].0) == Some(&now[a].1))
        {
            continue;
        }
        loop {
            let (path, spot) = &now[a];
            let had = |other: &String| {
                sides.iter().any(|side| {
                    matches!((side.get(path), side.get(other)), (Some(a), Some(b)) if a.meets(b))
                })
            };
            let met = now
                .iter()
                .position(|(other, there)| spot.meets(there) && other != path && !had(other));
            let Some(b) = met else { break };
            let new = |path: &String| sides.iter().any(|side| !side.contains_key(path));
            let last = [a, b]
                .into_iter()
                .max_by_key(|n| (new(&now[*n].0), &now[*n].0));
            let last = last.expect("two");
            let mut spot = now[last].1.clone();
            while now
                .iter()
                .enumerate()
                .any(|(n, (_, there))| n != last && spot.meets(there))
            {
                spot.track += 1.;
            }
            moved.insert(last);
            now[last].1 = spot;
        }
    }
    for (path, spot) in moved.into_iter().map(|n| &now[n]) {
        let mut file = merge::read(out, path)?.expect("just read");
        let at = ["value", "track"].map(pm_model::PathPart::from);
        merge::put_at(&mut file, &at, Some(Value::Number(spot.track)));
        out.insert(path.clone(), merge::write(&file));
    }
    Ok(())
}

/// Everything from `at` on moved by `by`.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Step {
    at: f64,
    by: f64,
}

/// The gaps a side closed and opened in a composition: over all of it, or
/// each track's own.
#[derive(Default)]
struct Ripple {
    all: Vec<Step>,
    tracks: HashMap<String, Vec<Step>>,
}

impl Ripple {
    fn steps(&self, track: &str) -> &[Step] {
        match self.tracks.get(track) {
            Some(steps) if self.all.is_empty() => steps,
            _ => &self.all,
        }
    }

    /// How far something that was at `time` moved.
    fn moves(&self, track: &str, time: f64) -> f64 {
        let steps = self.steps(track).iter();
        steps
            .filter(|step| step.at < time || near(step.at, time))
            .map(|step| step.by)
            .sum()
    }

    /// When something this side has at `time` was before the gaps.
    fn before(&self, track: &str, time: f64) -> f64 {
        let steps = self.steps(track);
        let mut moved = 0.;
        for (n, step) in steps.iter().enumerate() {
            let was = time - moved;
            if was < step.at && !near(was, step.at) {
                return was;
            }
            moved += step.by;
            // In what an opened gap added: with what comes after it.
            if time - moved < step.at && steps.get(n + 1).is_none_or(|next| step.at < next.at) {
                return step.at;
            }
        }
        time - moved
    }

    /// Without the gaps the other side closed too.
    fn without(&self, other: &Ripple) -> Ripple {
        let own = |steps: &[Step], others: &[Step]| {
            let same = |a: &Step| others.iter().any(|b| near(a.at, b.at) && near(a.by, b.by));
            steps
                .iter()
                .filter(|step| !same(step))
                .copied()
                .collect::<Vec<_>>()
        };
        let tracks = self.tracks.iter();
        Ripple {
            all: own(&self.all, &other.all),
            tracks: tracks
                .map(|(t, steps)| (t.clone(), own(steps, other.steps(t))))
                .collect(),
        }
    }

    /// Whether both closed a part of one gap: what was taken out twice isn't
    /// closed twice.
    fn crosses(&self, other: &Ripple) -> bool {
        let gap = |step: &Step| (step.at + step.by.min(0.), step.at + step.by.max(0.));
        let every = |ripple: &Ripple| {
            let steps = ripple.all.iter().chain(ripple.tracks.values().flatten());
            steps.copied().collect::<Vec<_>>()
        };
        let others = every(other);
        every(self).iter().any(|a| {
            let (from, to) = gap(a);
            let mut others = others.iter().map(gap);
            others.any(|(b, end)| from < end && b < to || near(from, b) || near(to, end))
        })
    }
}

/// The gaps between `base` and `side`.
fn ripple(base: &Clips, side: &Clips) -> Ripple {
    let trimmed =
        |path: &String, clip: &Clip| side.get(path).is_none_or(|now| !near(now.dur, clip.dur));
    let steps = |track: Option<&str>| -> Option<Vec<Step>> {
        let on = |clip: &Clip| track.is_none_or(|track| clip.track == track);
        // Each time clips start at, and how far they moved.
        let mut starts: Vec<(f64, f64, usize)> = Vec::new();
        let here = base.iter().filter(|(_, clip)| on(clip));
        let mut moved: Vec<(f64, f64)> = here
            .clone()
            .filter(|(path, clip)| !trimmed(path, clip))
            .map(|(path, clip)| (clip.from, side[path].from - clip.from))
            .collect();
        moved.sort_by(|a, b| a.0.total_cmp(&b.0));
        for (from, by) in moved {
            match starts.last_mut() {
                Some((at, all, count)) if near(*at, from) => {
                    if !near(*all, by) {
                        return None;
                    }
                    *count += 1;
                }
                _ => starts.push((from, by, 1)),
            }
        }
        // One clip that moved by itself is no gap.
        let mut n = 0;
        while n < starts.len() {
            let before = if n == 0 { 0. } else { starts[n - 1].1 };
            let alone = starts.get(n + 1).is_some_and(|next| near(before, next.1));
            if alone && !near(before, starts[n].1) {
                starts.remove(n);
            } else {
                n += 1;
            }
        }
        let (mut out, mut seen) = (Vec::new(), vec![0.]);
        for (n, (at, by, _)) in starts.iter().enumerate() {
            let before = *seen.last().expect("starts with none");
            if near(before, *by) {
                continue;
            }
            // Moved back: these are clips, not all that follows.
            if seen.iter().any(|seen| near(*seen, *by)) {
                return None;
            }
            seen.push(*by);
            let step = Step {
                at: *at,
                by: by - before,
            };
            let after: usize = starts[n..].iter().map(|(_, _, count)| count).sum();
            // The last clip alone may just have been moved, unless something
            // before it went or grew by as much.
            let made_room = here.clone().any(|(path, clip)| {
                trimmed(path, clip)
                    && clip.from < step.at
                    && (clip.from + clip.dur > step.at + step.by.min(0.)
                        || near(clip.from + clip.dur, step.at))
            });
            if after > 1 || made_room {
                out.push(step);
            }
        }
        Some(out)
    };
    let mut out = Ripple::default();
    match steps(None) {
        Some(all) => out.all = all,
        None => {
            let tracks: BTreeSet<&String> = base.values().map(|clip| &clip.track).collect();
            for track in tracks {
                if let Some(steps) = steps(Some(track)).filter(|steps| !steps.is_empty()) {
                    out.tracks.insert(track.clone(), steps);
                }
            }
        }
    }
    out
}

/// Moves what each side added after the other's gaps, or not, as chosen, and
/// gives what is still to choose.
pub(super) fn settle(
    trees: [&mut Cow<'_, Files>; 3],
    skip: &BTreeSet<String>,
    choices: &BTreeMap<String, Choice>,
) -> Result<Vec<Conflict>, MergeError> {
    let [base, ours, theirs] = trees;
    let mut open = Vec::new();
    // Only where both moved or added clips.
    let [a, b] = [moved_in(ours, base)?, moved_in(theirs, base)?];
    for comp in a.intersection(&b) {
        let mut was = clips(base, comp, None, Clip::of)?;
        let mut now = [
            clips(ours, comp, Some((&**base, &was)), Clip::of)?,
            clips(theirs, comp, Some((&**base, &was)), Clip::of)?,
        ];
        for clips in std::iter::once(&mut was).chain(&mut now) {
            clips.retain(|path, _| layer_at(path).is_some_and(|(_, layer)| !skip.contains(layer)));
        }
        let ripples = [ripple(&was, &now[0]), ripple(&was, &now[1])];
        let own = [
            ripples[0].without(&ripples[1]),
            ripples[1].without(&ripples[0]),
        ];
        if own[0].crosses(&own[1]) {
            continue;
        }
        // The new start of each clip, in the base and on the side it is on.
        let mut starts: [Vec<(String, f64)>; 3] = Default::default();
        for side in [0, 1] {
            let (rippled, other) = (&own[side], 1 - side);
            let mut late = Vec::new();
            for (path, clip) in &now[other] {
                let then = ripples[other].before(&clip.track, clip.from);
                let by = rippled.moves(&clip.track, then);
                let Some(before) = was.get(path) else {
                    if by != 0. && !now[side].contains_key(path) {
                        late.push((path, clip, by, None));
                    }
                    continue;
                };
                let Some(here) = now[side].get(path) else {
                    continue;
                };
                let explained = |ripple: &Ripple, now: &Clip| {
                    near(
                        now.from - before.from,
                        ripple.moves(&before.track, before.from),
                    )
                };
                if near(clip.from, before.from)
                    || near(here.from, before.from)
                    || !explained(&ripples[side], here)
                {
                    continue;
                }
                if !explained(&ripples[other], clip) {
                    late.push((path, clip, by, Some(here.from)));
                } else if side == 0 {
                    // Both closed a gap before it: it moves by both. Added
                    // up either way, so rounding is the same whoever merges.
                    let more = own
                        .each_ref()
                        .map(|own| own.moves(&before.track, before.from));
                    let to = (here.from + more[1]).min(clip.from + more[0]);
                    starts[0].push((path.clone(), here.from));
                    starts[2].push((path.clone(), to));
                }
            }
            if late.iter().all(|(_, _, by, _)| *by == 0.) {
                continue;
            }
            let conflict = question(
                comp,
                rippled,
                side,
                &late
                    .iter()
                    .map(|(p, c, ..)| (*p, c.from))
                    .collect::<Vec<_>>(),
            );
            let moves = match choices.get(&conflict.id) {
                None => {
                    open.push(conflict);
                    true
                }
                Some(Choice::Ours) => side == 0,
                Some(Choice::Theirs) => side == 1,
                Some(Choice::Value(v)) => {
                    [&conflict.ours, &conflict.theirs][side].as_ref() == Some(v)
                }
            };
            for (path, clip, by, placed) in late {
                if let Some(placed) = placed {
                    starts[0].push((path.clone(), placed));
                }
                let to = if moves { clip.from + by } else { clip.from };
                starts[other + 1].push((path.clone(), to));
            }
        }
        for (path, _) in &starts[0] {
            // Its link says where its source starts, which moved with it.
            let there = if starts[1].iter().any(|(moved, _)| moved == path) {
                &*theirs
            } else {
                &*ours
            };
            let link = merge::read(there, path)?
                .and_then(|file| file.get("value")?.get("editLink").cloned());
            if let (Some(link), Some(mut file)) = (link, merge::read(base, path)?) {
                let at = ["value", "editLink"].map(pm_model::PathPart::from);
                if merge::value_at(&file, &at).and_then(|was| was.get("id")) != link.get("id") {
                    continue;
                }
                merge::put_at(&mut file, &at, Some(link));
                base.to_mut().insert(path.clone(), merge::write(&file));
            }
        }
        for (n, (files, starts)) in [&mut *base, &mut *ours, &mut *theirs]
            .into_iter()
            .zip(starts)
            .enumerate()
        {
            for (path, from) in starts {
                let mut file = merge::read(files, &path)?
                    .ok_or_else(|| MergeError::Malformed(path.clone()))?;
                let layer = values::obj(&mut file)
                    .get_mut("value")
                    .expect("a layer's file");
                let by = from - values::num(layer, "from").unwrap_or(0.);
                if by != 0. {
                    values::obj(layer).insert("from", Value::Number(from));
                    if n > 0 {
                        timing::move_link(layer, by);
                    }
                    files.to_mut().insert(path, merge::write(&file));
                }
            }
        }
    }
    Ok(open)
}

/// One question for all of a composition's gaps `side` closed or opened, and
/// what the other has after them (`late`).
fn question(comp: &str, ripple: &Ripple, side: usize, late: &[(&String, f64)]) -> Conflict {
    let mut steps: Vec<Step> = ripple.all.clone();
    if steps.is_empty() {
        steps = ripple.tracks.values().flatten().copied().collect();
        steps.sort_by(|a, b| a.at.total_cmp(&b.at).then(a.by.total_cmp(&b.by)));
        steps.dedup();
    }
    let mut gap = Map::new();
    gap.insert("at", Value::Number(steps[0].at));
    gap.insert("by", Value::Number(steps.iter().map(|step| step.by).sum()));
    gap.insert("gaps", Value::Number(steps.len() as f64));
    let gap = Value::Object(gap);
    let file = comp_file(comp);
    let texts = [format!("{steps:?}"), format!("{late:?}")];
    let id = merge::conflict_id(
        ConflictKind::Gap,
        &file,
        &[],
        &to_canonical_string(&gap),
        [&texts[0], &texts[1]],
    );
    let (mut values, mut said) = ([None, None], ["Leave", "Leave"].map(|s| Some(s.to_owned())));
    values[side] = Some(gap);
    said[side] = Some("Move".to_owned());
    let [ours, theirs] = values;
    Conflict {
        id,
        kind: ConflictKind::Gap,
        file,
        path: Vec::new(),
        base: None,
        ours,
        theirs,
        composition: None,
        object: None,
        property: None,
        said,
        chosen: Some(if side == 0 {
            Choice::Ours
        } else {
            Choice::Theirs
        }),
    }
}
