//! Clips one side cut while the other changed them.
//!
//! A cut shortens a clip and adds the rest of it as a new one, which says
//! what it was cut from (`cutFrom`). Before anything is merged, the version
//! both had and the side that didn't cut are cut in the same places: what
//! that side did to the clip is then something it did to each piece, and
//! merges there like any other change. The same cut made twice is one cut.
//! Cuts that aren't the same are one question, and until it is answered the
//! clip and all its pieces stay as one side has them.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use pm_model::json::to_canonical_string;
use pm_model::merge::{self, Choice, Conflict, ConflictKind, MergeError};
use pm_model::shared_tree::{FORMAT, Files};
use pm_model::{PathPart, Value};

use super::{Side, Tree, comp_file, layer_at, name, repeated, with_unit};
use crate::commands::{channels, layers, timing, values};

/// Times this close are one time.
pub(super) const NEAR: f64 = 1e-4;

pub(super) fn near(a: f64, b: f64) -> bool {
    (a - b).abs() < NEAR
}

/// The three trees with every clip cut alike.
pub(super) struct Aligned<'a> {
    pub base: Cow<'a, Files>,
    pub ours: Cow<'a, Files>,
    pub theirs: Cow<'a, Files>,
    /// Clips cut in different places, with every piece of them.
    pub open: Vec<Open>,
    /// Clips one side cut and the other deleted, with their pieces.
    pub deleted: Vec<BTreeSet<String>>,
}

pub(super) struct Open {
    pub conflict: Conflict,
    /// Layers, as file names have them.
    pub layers: BTreeSet<String>,
}

/// A piece a side cut from a clip both had.
#[derive(Clone)]
struct Piece {
    /// Where in that clip it starts.
    at: f64,
    id: String,
    path: String,
    value: Value,
}

/// A clip both had, by the pieces each side made of it.
struct Clip {
    path: String,
    value: Value,
    cuts: [Vec<Piece>; 2],
    /// As each side has it now.
    now: [Option<(String, Value)>; 2],
}

fn id_of(layer: &Value) -> &str {
    values::text(layer, "id").unwrap_or_default()
}

fn record(files: &Files, path: &str) -> Result<Value, MergeError> {
    let file = merge::read(files, path)?;
    file.and_then(|file| file.get("value").cloned())
        .ok_or_else(|| MergeError::Malformed(path.to_owned()))
}

/// A layer's file.
fn file_of(layer: &Value) -> Vec<u8> {
    let mut file = pm_model::Map::new();
    file.insert("format", Value::Number(FORMAT.into()));
    file.insert("kind", values::s("layer"));
    file.insert("id", layer.get("id").cloned().unwrap_or_default());
    file.insert("value", layer.clone());
    merge::write(&Value::Object(file))
}

/// The clip a piece was first cut from, and where in it.
fn cut_from(layer: &Value) -> Option<(String, f64)> {
    let cut = layer.get("cutFrom")?;
    Some((
        values::text(cut, "layer")?.to_owned(),
        values::num(cut, "at")?,
    ))
}

/// The layers of `files` that say so, by path. Most files don't.
fn pieces<'f>(
    files: &'f Files,
    of: impl Fn(&str) -> bool + 'f,
) -> impl Iterator<Item = Result<(String, Value, String, f64), MergeError>> + 'f {
    let says = |bytes: &[u8]| {
        let text = std::str::from_utf8(bytes);
        text.is_ok_and(|text| text.contains("\"cutFrom\":{"))
    };
    files
        .iter()
        .filter(move |(path, _)| layer_at(path).is_some_and(|(_, layer)| of(layer)))
        .filter(move |(_, bytes)| says(bytes))
        .filter_map(|(path, _)| {
            let layer = match record(files, path) {
                Ok(layer) => layer,
                Err(e) => return Some(Err(e)),
            };
            let (root, at) = cut_from(&layer)?;
            Some(Ok((path.clone(), layer, root, at)))
        })
}

/// Where in the base's clip a version of it, or a piece cut from it at `at`,
/// starts now, and how much of it plays in a second.
fn plays(base: &Value, now: &Value, at: f64) -> (f64, f64) {
    let num = |layer, key| values::num(layer, key).unwrap_or(0.);
    let [was, is] = [base, now].map(|layer| (num(layer, "from"), num(layer, "dur")));
    let whole = at == 0.;
    if let (Some((trim, rate)), Some((now, faster))) =
        (timing::source_in(base), timing::source_in(now))
        // One as long as it was is moved or slipped, not trimmed.
        && !(whole && near(was.1, is.1))
    {
        return ((now - trim) / rate, faster / rate);
    }
    let trimmed = whole && !near(was.1, is.1) && near(was.0 + was.1, is.0 + is.1);
    (if trimmed { is.0 - was.0 } else { at }, 1.)
}

/// Where in the base's clip `piece` starts: `at` counts from where the clip
/// started when it was cut, which its side may have trimmed first.
fn starts(base: &Value, side: Option<&Value>, piece: &Value, at: f64) -> f64 {
    let times = |layer: &Value| {
        let mut out = HashMap::new();
        for (_, path) in channels::keyed(layer) {
            let keys = channels::get(layer, &path).and_then(|p| p.get("kf")?.as_array());
            for key in keys.into_iter().flatten() {
                if let (Some(id), Some(t)) = (values::text(key, "i"), values::num(key, "t")) {
                    let (of, _) = id.split_once('~').unwrap_or((id, ""));
                    out.insert((of.to_owned(), format!("{path:?}")), (t, of != id));
                }
            }
        }
        out
    };
    let (was, is) = (times(base), times(piece));
    let cut = is.iter().filter(|(_, (_, cut))| *cut);
    let mut moved = cut.filter_map(|(key, (t, _))| Some(was.get(key)?.0 - t));
    if let Some(first) = moved.next()
        && moved.all(|by| near(by, first))
    {
        return first;
    }
    let trimmed = side.map_or(0., |side| plays(base, side, 0.).0);
    let from = match (timing::source_in(base), timing::source_in(piece)) {
        (Some((trim, rate)), Some((now, _))) => (now - trim) / rate,
        _ => values::num(piece, "from").unwrap_or(0.) - values::num(base, "from").unwrap_or(0.),
    };
    if near(from, at + trimmed) { from } else { at }
}

impl Clip {
    /// Where each part of it starts and ends, as `side` has it.
    fn edges(&self, side: usize) -> Vec<f64> {
        let mut out = Vec::new();
        let whole = self.now[side].iter().map(|(_, layer)| (0., layer));
        let pieces = self.cuts[side].iter().map(|piece| (piece.at, &piece.value));
        for (at, layer) in whole.chain(pieces) {
            let (start, rate) = plays(&self.value, layer, at);
            out.extend([
                at,
                start,
                start + values::num(layer, "dur").unwrap_or(0.) * rate,
            ]);
        }
        out
    }

    /// Whether each side cut it where the other has it whole.
    fn differs(&self) -> bool {
        [0, 1].into_iter().all(|side| {
            let there = self.edges(1 - side);
            let cuts = &self.cuts[side];
            cuts.iter()
                .any(|cut| !there.iter().any(|at| near(*at, cut.at)))
        })
    }

    /// When the pieces a side cut start on the timeline both had.
    fn times(&self, side: usize) -> Vec<f64> {
        let from = values::num(&self.value, "from").unwrap_or(0.);
        self.cuts[side].iter().map(|cut| from + cut.at).collect()
    }

    fn layers(&self) -> BTreeSet<String> {
        let pieces = self.cuts.iter().flatten().map(|piece| &piece.path);
        let paths = pieces.chain([&self.path]);
        paths
            .filter_map(|path| Some(layer_at(path)?.1.to_owned()))
            .collect()
    }
}

/// The clips both had that a side cut, by path.
fn clips(base: &Files, sides: [&Files; 2]) -> Result<BTreeMap<String, Clip>, MergeError> {
    let known: HashSet<&str> = base.keys().filter_map(|p| Some(layer_at(p)?.1)).collect();
    let mut new: [Vec<_>; 2] = Default::default();
    for (new, files) in new.iter_mut().zip(sides) {
        *new = pieces(files, |layer| !known.contains(layer)).collect::<Result<_, _>>()?;
    }
    let mut out = BTreeMap::new();
    if new.iter().all(Vec::is_empty) {
        return Ok(out);
    }
    let twice = repeated([base, sides[0], sides[1]]);
    let trees = [base, sides[0], sides[1]].map(|files| Tree::new(Cow::Borrowed(files), &twice));
    // Every part both had of what was cut before.
    let mut parts: HashMap<String, Vec<(f64, String)>> = HashMap::new();
    for piece in pieces(base, |_| true) {
        let (path, _, root, at) = piece?;
        parts.entry(root).or_default().push((at, path));
    }
    for (side, new) in new.into_iter().enumerate() {
        for (path, value, root, at) in new {
            let whole = trees[0].at.get(&name(&root)).map(|path| (0., path));
            let cut = parts.get(&root).into_iter().flatten();
            let cut = cut.map(|(at, path)| (*at, path)).chain(whole);
            let Some((from, of)) = cut
                .filter(|(from, _)| *from < at + NEAR)
                .max_by(|a, b| a.0.total_cmp(&b.0).then(b.1.cmp(a.1)))
            else {
                continue;
            };
            let clip = match out.entry(of.clone()) {
                std::collections::btree_map::Entry::Occupied(clip) => clip.into_mut(),
                std::collections::btree_map::Entry::Vacant(new) => {
                    let (_, layer) = layer_at(of).expect("a layer's file");
                    let mut now = [None, None];
                    for (now, tree) in now.iter_mut().zip(&trees[1..]) {
                        if let Some(path) = tree.at.get(layer) {
                            *now = Some((path.clone(), record(&tree.files, path)?));
                        }
                    }
                    new.insert(Clip {
                        path: of.clone(),
                        value: record(base, of)?,
                        cuts: [Vec::new(), Vec::new()],
                        now,
                    })
                }
            };
            let now = clip.now[side].as_ref().map(|(_, layer)| layer);
            let at = starts(&clip.value, now, &value, at - from);
            if at < NEAR {
                continue;
            }
            clip.cuts[side].push(Piece {
                at,
                id: id_of(&value).to_owned(),
                path,
                value,
            });
        }
    }
    for clip in out.values_mut() {
        let from = values::num(&clip.value, "from").unwrap_or(0.);
        // A version of the app that doesn't know cuts copies a piece with
        // what it says. The piece is the one that is where the cut left it.
        let away = |piece: &Piece| {
            let is = values::num(&piece.value, "from").unwrap_or(0.);
            (is - from - piece.at).abs()
        };
        for cuts in &mut clip.cuts {
            cuts.sort_by(|a, b| {
                let place = a.at.total_cmp(&b.at);
                let place = place.then_with(|| away(a).total_cmp(&away(b)));
                place.then_with(|| a.id.cmp(&b.id))
            });
            cuts.dedup_by(|copy, piece| near(copy.at, piece.at));
        }
    }
    Ok(out)
}

/// `Cut at 4 s`.
fn cut_at(times: &[f64]) -> String {
    match times {
        [] => "Not cut".to_owned(),
        [at] => format!("Cut at {}", with_unit(*at, "s")),
        [a, b] => format!("Cut at {} and {}", with_unit(*a, "s"), with_unit(*b, "s")),
        [first, .., last] => format!(
            "Cut in {} places, from {} to {}",
            times.len(),
            with_unit(*first, "s"),
            with_unit(*last, "s")
        ),
    }
}

/// One question for clips cut together: a picture and its sound, or every
/// track at the playhead.
fn question(clips: &[&Clip]) -> Conflict {
    let first = clips[0];
    let path = ["value", "cut"].map(PathPart::from).to_vec();
    let cuts = |side: usize| {
        let of = |clip: &&Clip| format!("{} {:?}", clip.path, clip.times(side));
        clips.iter().map(of).collect::<Vec<_>>().join("\n")
    };
    let id = merge::conflict_id(
        ConflictKind::Changed,
        &first.path,
        &path,
        "",
        [&cuts(0), &cuts(1)],
    );
    let times = [0, 1].map(|side| first.times(side));
    let value = |times: &[f64]| {
        Some(Value::Array(
            times.iter().map(|t| Value::Number(*t)).collect(),
        ))
    };
    Conflict {
        id,
        kind: ConflictKind::Changed,
        file: first.path.clone(),
        path,
        base: None,
        ours: value(&times[0]),
        theirs: value(&times[1]),
        composition: None,
        object: None,
        property: Some("Cut".to_owned()),
        said: times.map(|times| Some(cut_at(&times))),
        chosen: None,
    }
}

/// The trees with every clip cut in the same places, but for those a person
/// has to choose the cuts of.
pub(super) fn align<'a>(
    base: &'a Files,
    ours: &'a Files,
    theirs: &'a Files,
    choices: &BTreeMap<String, Choice>,
) -> Result<Aligned<'a>, MergeError> {
    let mut out = Aligned {
        base: Cow::Borrowed(base),
        ours: Cow::Borrowed(ours),
        theirs: Cow::Borrowed(theirs),
        open: Vec::new(),
        deleted: Vec::new(),
    };
    let mut clips = clips(base, [ours, theirs])?;
    clips.retain(|_, clip| {
        let gone = |side: usize| clip.now[side].is_none() && clip.cuts[side].is_empty();
        let deleted = gone(0) || gone(1);
        if deleted {
            out.deleted.push(clip.layers());
        }
        !deleted
    });
    if clips.is_empty() {
        return Ok(out);
    }
    let mut together: BTreeMap<(String, String), Vec<&Clip>> = BTreeMap::new();
    for (path, clip) in clips.iter().filter(|(_, clip)| clip.differs()) {
        let comp = layer_at(path).expect("a layer's file").0;
        let times = [0, 1].map(|side| {
            clip.times(side)
                .iter()
                .map(|t| format!("{t:.3}"))
                .collect::<Vec<_>>()
        });
        together
            .entry((comp.to_owned(), format!("{times:?}")))
            .or_default()
            .push(clip);
    }
    // The side whose cuts of a clip go.
    let mut joined: HashMap<String, Side> = HashMap::new();
    for clips in together.values() {
        let conflict = question(clips);
        let of = match choices.get(&conflict.id) {
            None => {
                let layers = clips.iter().flat_map(|clip| clip.layers()).collect();
                out.open.push(Open { conflict, layers });
                None
            }
            Some(Choice::Theirs) => Some(Side::Ours),
            Some(Choice::Value(v)) if Some(v) == conflict.theirs.as_ref() => Some(Side::Ours),
            Some(_) => Some(Side::Theirs),
        };
        joined.extend(
            clips
                .iter()
                .filter_map(|clip| Some((clip.path.clone(), of?))),
        );
    }
    let open: HashSet<String> = out
        .open
        .iter()
        .flat_map(|open| &open.layers)
        .cloned()
        .collect();
    clips.retain(|path, _| !open.contains(layer_at(path).expect("a layer's file").1));

    let mut sides = [
        Edit::new(&mut out.base),
        Edit::new(&mut out.ours),
        Edit::new(&mut out.theirs),
    ];
    for (path, clip) in &mut clips {
        match joined.get(path) {
            Some(Side::Ours) => sides[1].join(clip, 0)?,
            Some(Side::Theirs) => sides[2].join(clip, 1)?,
            None => {}
        }
        // The same cut, made twice, has the smaller id.
        let [mine, other] = &mut clip.cuts;
        let mut rest: Vec<&mut Piece> = other.iter_mut().collect();
        for piece in mine {
            let Some(same) = rest.iter().position(|other| near(other.at, piece.at)) else {
                continue;
            };
            let same = rest.remove(same);
            if piece.id < same.id {
                sides[2].rename(same, &piece.id);
            } else if same.id < piece.id {
                sides[1].rename(piece, &same.id);
            }
        }
    }
    for side in &mut sides {
        side.follow()?;
    }
    // What points at a piece may be a piece.
    for clip in clips.values_mut() {
        for (side, cuts) in clip.cuts.iter_mut().enumerate() {
            let files = &sides[side + 1].files;
            for piece in cuts {
                piece.value = record(files, &piece.path)?;
            }
            if let Some((path, layer)) = &mut clip.now[side] {
                *layer = record(files, path)?;
            }
        }
        cut_alike(clip, &mut sides)?;
    }
    for side in &mut sides {
        side.list()?;
    }
    Ok(out)
}

/// One tree while its clips are cut.
struct Edit<'e, 'a> {
    files: &'e mut Cow<'a, Files>,
    /// Layers that are another now, by id.
    ids: Vec<(String, String)>,
    /// By composition: a new layer, and the one it goes in front of.
    placed: BTreeMap<String, Vec<(String, String)>>,
}

impl<'e, 'a> Edit<'e, 'a> {
    fn new(files: &'e mut Cow<'a, Files>) -> Edit<'e, 'a> {
        Edit {
            files,
            ids: Vec::new(),
            placed: BTreeMap::new(),
        }
    }

    fn write(&mut self, path: &str, layer: &Value) {
        self.files.to_mut().insert(path.to_owned(), file_of(layer));
    }

    /// Calls `edit` with the order of a composition's layers.
    fn order(&mut self, comp: &str, edit: impl FnOnce(&mut Vec<Value>)) -> Result<(), MergeError> {
        let path = comp_file(comp);
        let Some(mut file) = merge::read(self.files, &path)? else {
            return Err(MergeError::Malformed(path));
        };
        let order = file
            .as_object_mut()
            .and_then(|f| f.get_mut("layers")?.as_array_mut());
        edit(order.ok_or_else(|| MergeError::Malformed(path.clone()))?);
        self.files.to_mut().insert(path, merge::write(&file));
        Ok(())
    }

    /// Gives a piece another id.
    fn rename(&mut self, piece: &mut Piece, id: &str) {
        let files = self.files.to_mut();
        files.remove(&piece.path);
        let (comp, _) = layer_at(&piece.path).expect("a layer's file");
        piece.path = format!("comps/{comp}/layers/{}.json", name(id));
        values::obj(&mut piece.value).insert("id", values::s(id));
        for (_, path) in channels::keyed(&piece.value) {
            let keys = channels::get_mut(&mut piece.value, &path);
            let keys = keys.and_then(|p| p.as_object_mut()?.get_mut("kf")?.as_array_mut());
            for key in keys.into_iter().flatten() {
                let renamed =
                    values::text(key, "i").filter(|i| i.ends_with(&format!("~{}", piece.id)));
                if let Some(renamed) = renamed.map(|i| timing::piece_key(i, id)) {
                    values::obj(key).insert("i", values::s(&renamed));
                }
            }
        }
        files.insert(piece.path.clone(), file_of(&piece.value));
        self.ids.push((
            std::mem::replace(&mut piece.id, id.to_owned()),
            id.to_owned(),
        ));
    }

    /// Takes a side's cuts of a clip back, with everything else it did to it.
    fn join(&mut self, clip: &mut Clip, side: usize) -> Result<(), MergeError> {
        let cuts = std::mem::take(&mut clip.cuts[side]);
        let id = id_of(&clip.value).to_owned();
        for (n, piece) in cuts.iter().enumerate() {
            self.files.to_mut().remove(&piece.path);
            self.ids.push((piece.id.clone(), id.clone()));
            let (comp, _) = layer_at(&piece.path).expect("a layer's file");
            let stands_in = n == 0 && clip.now[side].is_none();
            self.order(comp, |order| {
                if let Some(at) = order.iter().position(|i| i.as_str() == Some(&piece.id)) {
                    if stands_in {
                        order[at] = values::s(&id);
                    } else {
                        order.remove(at);
                    }
                }
            })?;
        }
        let (path, layer) = match clip.now[side].take() {
            None => {
                let (comp, _) = layer_at(&cuts[0].path).expect("a layer's file");
                let (_, layer) = layer_at(&clip.path).expect("a layer's file");
                (
                    format!("comps/{comp}/layers/{layer}.json"),
                    clip.value.clone(),
                )
            }
            Some((path, now)) => {
                let (start, rate) = plays(&clip.value, &now, 0.);
                let end = start + values::num(&now, "dur").unwrap_or(0.) * rate;
                let mut cut = clip.value.clone();
                if end.min(cuts[0].at) < values::num(&cut, "dur").unwrap_or(0.) {
                    timing::cut_apart(&mut cut, "", end.min(cuts[0].at));
                }
                // Everything it did but for the cut.
                let one = |layer: &Value| Files::from([(clip.path.clone(), file_of(layer))]);
                let whole =
                    merge::merge(&one(&cut), &one(&now), &one(&clip.value), &BTreeMap::new())?;
                (path, record(&whole.files, &clip.path)?)
            }
        };
        self.write(&path, &layer);
        clip.now[side] = Some((path, layer));
        Ok(())
    }

    /// Points everything at the layers that are another now.
    fn follow(&mut self) -> Result<(), MergeError> {
        if !self.ids.is_empty() {
            *self.files = Cow::Owned(merge::point_layers(
                self.files,
                &std::mem::take(&mut self.ids),
            )?);
        }
        Ok(())
    }

    fn list(&mut self) -> Result<(), MergeError> {
        for (comp, placed) in std::mem::take(&mut self.placed) {
            self.order(&comp, |order| {
                for (new, before) in placed {
                    let at = order.iter().position(|i| i.as_str() == Some(&before));
                    order.insert(at.unwrap_or(0), values::s(&new));
                }
            })?;
        }
        Ok(())
    }
}

/// A part of a clip in one version of the project.
struct Part {
    /// Where in the clip it was cut.
    at: f64,
    path: String,
    layer: Value,
}

/// Cuts a clip where either side did, in every version that has it whole
/// there.
fn cut_alike(clip: &Clip, sides: &mut [Edit<'_, '_>; 3]) -> Result<(), MergeError> {
    let part = |at: f64, path: &str, layer: &Value| Part {
        at,
        path: path.to_owned(),
        layer: layer.clone(),
    };
    let mut all: Vec<(&Piece, [bool; 2])> = Vec::new();
    let mut versions = [
        vec![part(0., &clip.path, &clip.value)],
        Vec::new(),
        Vec::new(),
    ];
    for (side, cuts) in clip.cuts.iter().enumerate() {
        let whole = clip.now[side]
            .iter()
            .map(|(path, layer)| part(0., path, layer));
        let pieces = cuts
            .iter()
            .map(|piece| part(piece.at, &piece.path, &piece.value));
        versions[side + 1].extend(whole.chain(pieces));
        for piece in cuts {
            match all.iter_mut().find(|(other, _)| other.id == piece.id) {
                Some((_, by)) => by[side] = true,
                None => all.push((piece, [side == 0, side == 1])),
            }
        }
    }
    all.sort_by(|(a, _), (b, _)| a.at.total_cmp(&b.at).then_with(|| a.id.cmp(&b.id)));
    for (piece, by) in &all {
        for (version, parts) in versions.iter_mut().enumerate() {
            if version == 0 || !by[version - 1] {
                cut_part(&clip.value, parts, piece, &mut sides[version])?;
            }
        }
        let [base, ours, theirs] = &mut versions;
        let find = |parts: &'_ mut Vec<Part>| {
            let at = parts.iter().position(|part| id_of(&part.layer) == piece.id);
            at.map(|at| parts.swap_remove(at))
        };
        let Some(mut was) = find(base) else { continue };
        let mut now = [find(ours), find(theirs)];
        match (by, &mut now) {
            ([true, true], [Some(a), Some(b)]) => made_twice(clip, &mut was, [a, b]),
            ([true, _], [Some(real), other]) => {
                on_top(
                    clip,
                    0,
                    &real.layer,
                    &mut was.layer,
                    other.as_mut().map(|p| &mut p.layer),
                );
            }
            ([_, true], [other, Some(real)]) => {
                on_top(
                    clip,
                    1,
                    &real.layer,
                    &mut was.layer,
                    other.as_mut().map(|p| &mut p.layer),
                );
            }
            _ => {}
        }
        let [a, b] = &mut now;
        let there = [a, b].map(|part| part.as_mut().map(|part| &mut part.layer));
        alike(&mut was.layer, there, *by);
        for (parts, part) in versions.iter_mut().zip([Some(was)].into_iter().chain(now)) {
            parts.extend(part);
            parts.sort_by(|a, b| a.at.total_cmp(&b.at));
        }
    }
    for (side, parts) in sides.iter_mut().zip(versions) {
        for part in &parts {
            side.write(&part.path, &part.layer);
        }
    }
    Ok(())
}

/// Cuts the part `piece` starts in, where this version has any of it left.
fn cut_part(
    clip: &Value,
    parts: &mut Vec<Part>,
    piece: &Piece,
    side: &mut Edit<'_, '_>,
) -> Result<(), MergeError> {
    let Some(of) = parts.iter_mut().rfind(|part| part.at < piece.at - NEAR) else {
        return Ok(());
    };
    let (start, rate) = plays(clip, &of.layer, of.at);
    let at = (piece.at - start) / rate;
    if at > values::num(&of.layer, "dur").unwrap_or(0.) - NEAR {
        return Ok(());
    }
    let (comp, _) = layer_at(&of.path).expect("a layer's file");
    let comp = comp.to_owned();
    let path = format!("comps/{comp}/layers/{}.json", name(&piece.id));
    let before = id_of(&of.layer).to_owned();
    if at > NEAR {
        let layer = timing::cut_apart(&mut of.layer, &piece.id, at);
        side.placed
            .entry(comp)
            .or_default()
            .push((piece.id.clone(), before));
        parts.push(Part {
            at: piece.at,
            path,
            layer,
        });
        return Ok(());
    }
    // All that is left of it is the piece.
    side.files.to_mut().remove(&of.path);
    let source = of.layer.clone();
    values::obj(&mut of.layer).insert("id", values::s(&piece.id));
    timing::mark_cut(&mut of.layer, &source, piece.at);
    (of.at, of.path) = (piece.at, path);
    // It may itself be a piece that isn't listed yet.
    for (new, below) in side.placed.values_mut().flatten() {
        for id in [new, below].into_iter().filter(|id| **id == before) {
            *id = piece.id.clone();
        }
    }
    side.order(&comp, |order| {
        for id in order.iter_mut().filter(|id| id.as_str() == Some(&before)) {
            *id = values::s(&piece.id);
        }
    })
}

/// Whether a piece has the name its cut gave it.
fn is_numbered(piece: &Value, of: &Value) -> bool {
    let name = |layer| values::text(layer, "name").map(layers::strip_number);
    name(piece) == name(of) && values::text(piece, "name") != name(piece)
}

/// The same piece of both sides: what the two cuts themselves made differ is
/// no change of either's.
fn made_twice(clip: &Clip, was: &mut Part, [a, b]: [&mut Part; 2]) {
    let first = |key: &str| {
        let both = [&a.layer, &b.layer].map(|layer| layer.get(key).cloned().unwrap_or_default());
        both.into_iter()
            .min_by_key(to_canonical_string)
            .expect("two")
    };
    let (cut, called) = (first("cutFrom"), first("name"));
    let numbered = [&a.layer, &b.layer]
        .into_iter()
        .zip(&clip.now)
        .all(|(piece, now)| {
            is_numbered(piece, now.as_ref().map_or(&clip.value, |(_, layer)| layer))
        });
    for layer in [&mut was.layer, &mut a.layer, &mut b.layer] {
        values::obj(layer).insert("cutFrom", cut.clone());
        if numbered {
            values::obj(layer).insert("name", called.clone());
        }
    }
}

/// `side` made `real`; `was` and `there` are the same piece of the version
/// both had and of the other side. Where its side put the piece, and what it
/// called it, isn't a change of the clip: what the other side did comes on
/// top of that.
fn on_top(clip: &Clip, side: usize, real: &Value, was: &mut Value, there: Option<&mut Value>) {
    let whole = clip.now[side].as_ref().map(|(_, layer)| layer);
    let num = |layer: &Value, key: &str| values::num(layer, key).unwrap_or(0.);
    let stood = whole.is_none_or(|whole| near(num(whole, "from"), num(&clip.value, "from")));
    let source = |layer: &Value| timing::source_in(layer);
    let slipped = whole.is_some_and(|whole| {
        !matches!((source(whole), source(&clip.value)), (Some(a), Some(b)) if near(a.0, b.0))
    });
    let mut none = was.clone();
    let there = there.unwrap_or(&mut none);
    let moved = num(there, "from") - num(was, "from");
    let mut later = 0.;
    let mut name = real.get("name").cloned().unwrap_or_default();
    let mut placed = vec![("cutFrom", real.get("cutFrom").cloned())];
    if stood {
        placed.push(("from", real.get("from").cloned()));
        later += moved;
    }
    if let (Some((now, rate)), Some((then, _)), Some((trim, _)), false) =
        (source(there), source(was), source(real), slipped)
    {
        timing::set_content(was, "trim", Value::Number(trim));
        timing::set_content(there, "trim", Value::Number(trim + (now - then)));
        later -= (now - then) / rate;
    }
    if stood && !slipped && real.get("editLink").is_some() {
        placed.push(("editLink", real.get("editLink").cloned()));
    }
    let linked = |layer: &Value| layer.get("editLink").is_some_and(Value::is_truthy);
    let unlinked = linked(&clip.value) && !linked(there);
    for (key, value) in placed {
        let value = value.unwrap_or_default();
        values::obj(was).insert(key, value.clone());
        if key != "editLink" || !unlinked {
            values::obj(there).insert(key, value);
        }
    }
    if stood && moved != 0. {
        let from = num(there, "from") + moved;
        values::obj(there).insert("from", Value::Number(from));
    }
    if later != 0. && stood && !slipped && !unlinked {
        timing::move_link(there, later);
    }
    values::obj(was).insert("name", name.clone());
    // The clip has another name since: the piece has it with its own number.
    if is_numbered(real, whole.unwrap_or(&clip.value)) {
        let base = |layer: &Value| {
            let name = values::text(layer, "name").unwrap_or_default();
            layers::strip_number(name).to_owned()
        };
        if base(there) != base(&clip.value) {
            let (all, stem) = (values::text(real, "name").unwrap_or_default(), base(real));
            name = values::s(&format!("{}{}", base(there), &all[stem.len()..]));
        }
    }
    values::obj(there).insert("name", name);
}

/// Numbers that only differ by how they were reckoned are the same.
fn alike(was: &mut Value, now: [Option<&mut Value>; 2], made: [bool; 2]) {
    const SAME: f64 = 1e-6;
    let [mut a, mut b] = now;
    match was {
        Value::Number(n) => {
            let there = |side: &Option<&mut Value>| {
                let value = side.as_ref()?.as_f64()?;
                ((value - *n).abs() < SAME).then_some(value)
            };
            let near = [there(&a), there(&b)];
            let real = near.iter().zip(made).filter(|(_, made)| *made);
            let Some(one) = real.filter_map(|(n, _)| *n).min_by(f64::total_cmp) else {
                return;
            };
            *n = one;
            for (side, near) in [&mut a, &mut b].into_iter().zip(near) {
                if let (Some(side), Some(_)) = (side, near) {
                    **side = Value::Number(one);
                }
            }
        }
        Value::Object(members) => {
            for (key, member) in members.iter_mut() {
                let inside = [&mut a, &mut b].map(|side| {
                    side.as_mut()
                        .and_then(|v| v.as_object_mut()?.get_key_mut(key))
                });
                alike(member, inside, made);
            }
        }
        Value::Array(items) => {
            for (n, item) in items.iter_mut().enumerate() {
                let id = ["id", "i"].iter().find_map(|key| item.get(key).cloned());
                let inside = [&mut a, &mut b].map(|side| {
                    let items = side.as_mut()?.as_array_mut()?;
                    match &id {
                        None => items.get_mut(n),
                        Some(_) => items.iter_mut().find(|other| {
                            ["id", "i"].iter().find_map(|key| other.get(key)) == id.as_ref()
                        }),
                    }
                });
                alike(item, inside, made);
            }
        }
        _ => {}
    }
}
