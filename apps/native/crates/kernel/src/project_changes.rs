//! What changed between two versions of a project, as an editor says it: the
//! layers, compositions and files that differ, each in one line, with where to
//! look at it. Properties and values are called what a clash calls them
//! ([`crate::project_merge`]).
use crate::project_merge;
use pm_model::{
    PathPart, Value,
    merge::{self, MergeError},
    shared_tree::{Files, encode_name},
};
mod words;
use std::{
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet},
};

/// One layer, composition, file or comment that differs.
#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    pub kind: Kind,
    pub about: About,
    /// What kind of layer it is, as `video` or `text`.
    pub layer_type: Option<String>,
    /// The layer's, composition's, file's or comment's id; empty for the
    /// project itself.
    pub id: String,
    /// As the newer version calls it, or the older one what is gone.
    pub name: String,
    /// `Station Tour.mp4: 1.2 s shorter`, `Title: new text`, `Logo added`.
    pub line: String,
    /// What the line says was done, each by itself: `1.2 s shorter`. Empty
    /// for what was added or removed.
    pub said: Vec<String>,
    /// Every property that differs, in the order the app lists them. None
    /// for what was added or removed.
    pub parts: Vec<Part>,
    /// Where to look: `None` for what is on no timeline.
    pub place: Option<Place>,
    /// From when to when a layer runs in each version, in its composition's
    /// seconds; `None` in one that doesn't have it.
    pub spans: [Option<[f64; 2]>; 2],
    pub shows: Shows,
}
/// What a look at both versions shows it by.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Shows {
    /// Something in the picture is another one or stands elsewhere.
    #[default]
    Picture,
    /// The picture looks another way, by an effect or how see-through it is:
    /// where the layer stands says nothing about it.
    Look,
    /// The layer as the timeline has it: when it runs, what of its file, how
    /// it sounds.
    Clip,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    Added,
    Changed,
    Removed,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum About {
    Layer,
    Composition,
    /// A file in Media.
    File,
    Comment,
    /// The project's own settings, folders and swatches.
    Project,
    /// Which extensions the project uses, and at which version.
    Extensions,
    Fonts,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Part {
    /// Added or removed: an effect, a mask, or a property only one has.
    pub kind: Kind,
    /// `Opacity`, `Text`, `Gaussian Blur: Radius`.
    pub name: String,
    /// How the app shows it before and after, `80%`, where that says how they
    /// differ.
    pub values: Option<[String; 2]>,
}
/// A stretch of a composition's timeline.
#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    pub composition: String,
    pub composition_name: String,
    /// Seconds: the layer's own, over both versions.
    pub from: f64,
    pub to: f64,
    /// Where the difference shows best: a frame of either version there
    /// belongs beside this change.
    pub at: f64,
}

/// The changes from `was` to `is`: composition by composition along the
/// timeline, then the rest. Files both hold alike may be left out of both,
/// but for the compositions' own.
pub fn between(was: &Files, is: &Files) -> Result<Vec<Change>, MergeError> {
    let both = Both { was, is, comps: comps(was, is)? };
    let paths: BTreeSet<&String> = was.keys().chain(is.keys()).filter(|path| was.get(*path) != is.get(*path)).collect();
    // A layer taken to another composition is one change, not two.
    let ends = |files: &Files, others: &Files| -> BTreeMap<String, String> {
        let gone = paths.iter().filter(|path| files.contains_key(**path) && !others.contains_key(**path));
        gone.filter_map(|path| Some((path.split_once("/layers/")?.1.to_owned(), (*path).clone()))).collect()
    };
    let (left, arrived) = (ends(was, is), ends(is, was));
    let mut out: Vec<(Order, Change)> = vec![];
    for path in paths {
        let file = path.split_once("/layers/").map(|(_, file)| file);
        let from = file.and_then(|file| left.get(file)).filter(|_| !was.contains_key(path));
        if !is.contains_key(path) && file.is_some_and(|file| arrived.contains_key(file)) {
            continue;
        }
        let sides = [merge::read(was, from.unwrap_or(path))?, merge::read(is, path)?];
        let at = [from.unwrap_or(path).as_str(), path.as_str()];
        both.changes(at, [sides[0].as_ref(), sides[1].as_ref()], &mut out)?;
    }
    out.sort_by(|(a, _), (b, _)| a.partial_cmp(b).unwrap_or(Ordering::Equal));
    let mut out: Vec<Change> = out.into_iter().map(|(_, change)| change).collect();
    // A file that came with the layer that shows it is that change.
    let came = shown_by_new_layers(was, is)?;
    out.retain(|change| (change.about, change.kind) != (About::File, Kind::Added) || !came.contains(&change.id));
    apart(&mut out);
    Ok(out)
}
/// The files that the layers only `is` has show.
fn shown_by_new_layers(was: &Files, is: &Files) -> Result<BTreeSet<String>, MergeError> {
    let mut out = BTreeSet::new();
    for path in is.keys().filter(|path| path.contains("/layers/") && !was.contains_key(*path)) {
        let layer = merge::read(is, path)?;
        let asset = layer.as_ref().and_then(|file| file.get("value")?.get("d")?.get("asset"));
        out.extend(asset.and_then(|asset| constant(asset).as_js_string()).map(|asset| asset.to_string_lossy()));
    }
    Ok(out)
}
/// Looks at a layer that is one way all along where the fewest others changed
/// too, so that what is seen there is its own change.
fn apart(changes: &mut [Change]) {
    let middle = |[from, to]: [f64; 2], part: f64| from + (to - from) * part;
    for at in 0..changes.len() {
        let (one, all) = (&changes[at], &*changes);
        let (Some(place), [was, Some(now)]) = (&one.place, one.spans) else { continue };
        if was.is_some_and(|was| was != now) || place.at != middle(now, 0.5) {
            continue;
        }
        let others = |time: f64| {
            let seen = |(n, other): &(usize, &Change)| {
                let there = other.place.as_ref().is_some_and(|there| there.composition == place.composition);
                let runs = other.spans.iter().flatten().any(|span| (span[0]..span[1]).contains(&time));
                *n != at && other.shows != Shows::Clip && there && runs
            };
            all.iter().enumerate().filter(seen).count()
        };
        let times = [0.5, 0.35, 0.65, 0.2, 0.8, 0.1, 0.9].map(|part| middle(now, part));
        let best = times.into_iter().min_by_key(|time| others(*time));
        if let (Some(place), Some(best)) = (&mut changes[at].place, best) {
            place.at = best;
        }
    }
}
/// The changes in at most `most` lines, as a small space shows them: what was
/// added and removed is counted, and the last line says how many more.
pub fn lines(changes: &[Change], most: usize) -> Vec<String> {
    let mut counted: Vec<((Kind, About), usize)> = vec![];
    for change in changes.iter().filter(|change| change.kind != Kind::Changed) {
        match counted.iter_mut().find(|(what, _)| *what == (change.kind, change.about)) {
            Some((_, n)) => *n += 1,
            None => counted.push(((change.kind, change.about), 1)),
        }
    }
    let mut out = vec![];
    for change in changes {
        let what = (change.kind, change.about);
        match counted.iter().position(|(counted, n)| *counted == what && *n > 1) {
            Some(at) => {
                let n = counted[at].1;
                let done = if change.kind == Kind::Added { "added" } else { "removed" };
                let line = format!("{n} {} {done}", change.about.many());
                if !out.iter().any(|(said, _)| *said == line) {
                    out.push((line, n));
                }
            }
            None => out.push((change.line.clone(), 1)),
        }
    }
    if out.len() > most {
        let more: usize = out.drain(most.saturating_sub(1)..).map(|(_, n)| n).sum();
        out.push((format!("{more} more"), more));
    }
    out.into_iter().map(|(line, _)| line).collect()
}
impl About {
    fn many(self) -> &'static str {
        match self {
            Self::Layer => "layers",
            Self::Composition => "compositions",
            Self::File => "files",
            Self::Comment => "comments",
            Self::Project => "settings",
            Self::Extensions => "extensions",
            Self::Fonts => "fonts",
        }
    }
}
/// A value as a person reads it: `48`, `On`, `#FF8800`, `3 keyframes`.
pub fn said(value: &Value) -> String {
    match value {
        Value::Null => "None".into(),
        Value::Bool(on) => if *on { "On" } else { "Off" }.into(),
        Value::Number(n) => project_merge::with_unit(*n, ""),
        Value::String(text) => match one_line(&text.to_string_lossy()) {
            line if line.is_empty() => "Empty".into(),
            line => line,
        },
        Value::Array(items) if items.is_empty() => "Nothing".into(),
        Value::Array(items) if items.len() <= 4 && items.iter().all(|item| item.as_f64().is_some()) => {
            items.iter().map(said).collect::<Vec<_>>().join(", ")
        }
        Value::Array(items) => counted(items.len(), "item"),
        Value::Object(_) => {
            let keys = value.get("kf").and_then(Value::as_array).map_or(0, |keys| keys.len());
            if value.get("expr").and_then(Value::as_str).is_some_and(|text| !text.is_empty()) {
                "An expression".into()
            } else if keys > 0 {
                counted(keys, "keyframe")
            } else if let Some(v) = value.get("v") {
                said(v)
            } else if let Some(name) = text(Some(value), "name") {
                one_line(&name)
            } else {
                "Changed".into()
            }
        }
    }
}
fn counted(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}
/// The start of a text, on one line.
fn one_line(text: &str) -> String {
    const LONGEST: usize = 60;
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(LONGEST) {
        Some((end, _)) => format!("{}…", line[..end].trim_end()),
        None => line,
    }
}
/// `A`, `A and B`, `A, B and 3 more`.
fn list(of: &[String]) -> String {
    match of {
        [] => String::new(),
        [one] => one.clone(),
        [one, two] => format!("{one} and {two}"),
        [one, two, three] => format!("{one}, {two} and {three}"),
        [one, two, more @ ..] => format!("{one}, {two} and {} more", more.len()),
    }
}

/// Composition, time in it, place in its stack; what is in none comes last.
type Order = (usize, f64, usize);
struct Comp {
    id: String,
    name: String,
    /// The files of its layers, top to bottom, in the newest version it is in.
    layers: Vec<String>,
    created: f64,
    fps: f64,
    /// It is in both versions.
    stays: bool,
}
/// By folder, `comps/<name>/`.
fn comps(was: &Files, is: &Files) -> Result<Vec<(String, Comp)>, MergeError> {
    let mut out: Vec<(String, Comp)> = vec![];
    for (files, other) in [(is, was), (was, is)] {
        for path in files.keys().filter(|path| path.ends_with("/comp.json")) {
            let folder = path.trim_end_matches("comp.json");
            if out.iter().any(|(known, _)| known == folder) {
                continue;
            }
            let Some(file) = merge::read(files, path)? else { continue };
            let layers = file.get("layers").and_then(Value::as_array);
            let name = |id: &Value| id.as_js_string().map(encode_name);
            let value = file.get("value");
            let comp = Comp {
                id: text(Some(&file), "id").unwrap_or_default(),
                name: text(value, "name").unwrap_or_else(|| "Composition".into()),
                layers: layers.into_iter().flatten().filter_map(name).collect(),
                created: number(value, "created").unwrap_or(f64::MAX),
                fps: number(value, "fps").filter(|fps| *fps > 0.).unwrap_or(30.),
                stays: other.contains_key(path),
            };
            out.push((folder.to_owned(), comp));
        }
    }
    out.sort_by(|(_, a), (_, b)| a.created.total_cmp(&b.created).then_with(|| a.name.cmp(&b.name)));
    Ok(out)
}
fn text(value: Option<&Value>, key: &str) -> Option<String> {
    Some(value?.get(key)?.as_js_string()?.to_string_lossy()).filter(|text| !text.trim().is_empty())
}
fn number(value: Option<&Value>, key: &str) -> Option<f64> {
    value?.get(key)?.as_f64()
}
/// A constant, or what a channel holds while nothing animates it.
fn constant(value: &Value) -> &Value {
    value.get("v").unwrap_or(value)
}

struct Both<'a> {
    was: &'a Files,
    is: &'a Files,
    comps: Vec<(String, Comp)>,
}
type Sides<'v> = [Option<&'v Value>; 2];
impl Both<'_> {
    fn changes(&self, at: [&str; 2], sides: Sides<'_>, out: &mut Vec<(Order, Change)>) -> Result<(), MergeError> {
        let path = at[1];
        const LAST: usize = usize::MAX;
        if let Some((folder, file)) = path.split_once("layers/").filter(|_| path.starts_with("comps/")) {
            let Some(index) = self.comps.iter().position(|(known, _)| known == folder) else {
                return Ok(());
            };
            let comp = &self.comps[index].1;
            // With its composition.
            if !comp.stays {
                return Ok(());
            }
            let change = self.layer(at, sides, comp)?;
            let stack = comp.layers.iter().position(|name| file.strip_suffix(".json") == Some(name)).unwrap_or(LAST);
            out.push(((index, change.place.as_ref().map_or(0., |place| place.from), stack), change));
        } else if let Some(index) = self.comps.iter().position(|(folder, _)| path.strip_suffix("comp.json") == Some(folder)) {
            let comp = &self.comps[index].1;
            out.extend(self.composition(path, sides, comp)?.map(|change| ((index, -1., 0), change)));
        } else if path.starts_with("assets/") {
            let change = self.plain(About::File, path, sides, "File")?;
            // A small copy that was made or arrived is nobody's edit.
            let facts = |file: &Value| ["value", "media"].map(|member| file.get(member).cloned());
            if sides[0].map(facts) != sides[1].map(facts) {
                out.push(((LAST, 0., 0), change));
            }
        } else if path.starts_with("comments/") {
            out.push(((LAST, 1., 0), self.comment(sides)));
        } else if path == "project.json" {
            let mut change = self.plain(About::Project, path, sides, "Project")?;
            change.id.clear();
            // Its list of files follows from the files.
            change.parts.retain(|part| part.name != "Order");
            if !change.parts.is_empty() {
                change.said.retain(|said| said != "order changed");
                if let Some(renamed) = change.said.iter_mut().find(|said| said.starts_with("renamed from ")) {
                    *renamed = format!("renamed to {}", change.name);
                }
                change.line = words::line("Project", &change.said);
                out.push(((LAST, 2., 0), change));
            }
        } else if path == "extensions.lock" {
            out.extend(entries(sides, "extensions", About::Extensions).map(|change| ((LAST, 3., 0), change)));
        } else if path == "fonts.lock" {
            out.extend(entries(sides, "fonts", About::Fonts).map(|change| ((LAST, 4., 0), change)));
        }
        Ok(())
    }
    /// The properties of one file that differ.
    fn parts(&self, path: &str, sides: Sides<'_>) -> Result<Vec<(Vec<String>, Part)>, MergeError> {
        let [Some(was), Some(is)] = sides else {
            return Ok(vec![]);
        };
        let mut parts: Vec<(Vec<String>, Part)> = vec![];
        for at in project_merge::differing(was, is) {
            // Facts about the record, and what the app notes for itself.
            if let ["value", "locked_intent" | "compat" | "effectSpace" | "groupSpace" | "parentSpace" | "ext"
                | "native3dArchive" | "native3dUpgradeIssue" | "created" | "revision", ..] = at.iter().map(String::as_str).collect::<Vec<_>>()[..]
            {
                continue;
            }
            let keys: Vec<PathPart> = at.iter().map(|part| PathPart::from(part.as_str())).collect();
            let values = [merge::value_at(was, &keys), merge::value_at(is, &keys)];
            let (name, shown) = project_merge::shown(path, &at, values, [self.was, self.is])?;
            let name = name.unwrap_or_else(|| "Everything".into());
            let kind = match values {
                [None, _] => Kind::Added,
                [_, None] => Kind::Removed,
                _ => Kind::Changed,
            };
            let whole = matches!(at.iter().map(String::as_str).collect::<Vec<_>>()[..], ["value", "fx" | "audioFx" | "masks", _]);
            let [a, b] = shown;
            let one = |shown: Option<String>, value: Option<&Value>| {
                shown.or_else(|| self.named(&at, value?)).unwrap_or_else(|| said(value.unwrap_or(&Value::Null)))
            };
            let values = Some([one(a, values[0]), one(b, values[1])]).filter(|[a, b]| a != b && !whole);
            // `Position` for its axes.
            let axis = |name: &str| ["X", "Y", "Z"].iter().find_map(|axis| Some(name.strip_suffix(axis)?.strip_suffix(' ')?.to_owned()));
            let beside = parts.iter_mut().find(|(_, part)| {
                part.name == name || axis(&name).is_some_and(|whole| part.name == whole || axis(&part.name) == Some(whole))
            });
            match beside {
                Some((_, part)) => {
                    if part.name != name {
                        part.name = axis(&name).unwrap_or(name);
                    }
                    part.values = match (part.values.take(), values) {
                        (Some([a, b]), Some([c, d])) => Some([format!("{a}, {c}"), format!("{b}, {d}")]),
                        _ => None,
                    };
                }
                None => parts.push((at, Part { kind, name, values })),
            }
        }
        Ok(parts)
    }
    /// The file or composition a layer shows, by its name.
    fn named(&self, at: &[String], value: &Value) -> Option<String> {
        let [first, second, key] = at else { return None };
        if first != "value" || second != "d" {
            return None;
        }
        let id = encode_name(constant(value).as_js_string()?);
        let file = match key.as_str() {
            "asset" => format!("assets/{id}.json"),
            "comp" => format!("comps/{id}/comp.json"),
            _ => return None,
        };
        let read = |files: &Files| merge::read(files, &file).ok().flatten();
        text(read(self.is).or_else(|| read(self.was))?.get("value"), "name")
    }
    fn plain(&self, about: About, path: &str, sides: Sides<'_>, unnamed: &str) -> Result<Change, MergeError> {
        let value = |side: Option<&Value>| text(side.and_then(|file| file.get("value")), "name");
        let newest = sides[1].or(sides[0]);
        let name = value(newest).unwrap_or_else(|| unnamed.into());
        let kind = kind_of(sides);
        let found = self.parts(path, sides)?;
        let mut said: Vec<String> = value(sides[0]).filter(|old| *old != name).map(|old| format!("renamed from {old}")).into_iter().collect();
        if let [Some(was), Some(is)] = sides {
            let fps = number(is.get("value"), "fps").filter(|fps| *fps > 0.).unwrap_or(30.);
            let told = words::Told { files: [was, is], layer: None, fps };
            let rest = found.iter().filter(|(_, part)| part.name != "Name").filter_map(|(path, part)| told.did(path, part));
            each(&mut said, rest);
        }
        let line = line(kind, &name, &said);
        let parts = found.into_iter().map(|(_, part)| part).collect();
        let id = text(newest, "id").unwrap_or_default();
        Ok(Change { kind, about, layer_type: None, id, name, line, said, parts, place: None, spans: [None; 2], shows: Shows::Picture })
    }
    fn composition(&self, path: &str, sides: Sides<'_>, comp: &Comp) -> Result<Option<Change>, MergeError> {
        let mut change = self.plain(About::Composition, path, sides, "Composition")?;
        let long = sides.iter().flatten().filter_map(|file| number(file.get("value"), "dur")).fold(0., f64::max);
        change.place = Some(Place {
            composition: comp.id.clone(),
            composition_name: comp.name.clone(),
            from: 0.,
            to: long,
            at: long / 2.,
        });
        if change.kind == Kind::Changed {
            // The list also changes with every layer that comes or goes.
            let ids = |file: Option<&Value>| -> Vec<String> {
                let ids = file.and_then(|file| file.get("layers")?.as_array().cloned());
                ids.into_iter().flatten().filter_map(|id| Some(id.as_js_string()?.to_string_lossy())).collect()
            };
            let [a, b] = sides.map(ids);
            let common = |of: &[String], other: &[String]| -> Vec<String> {
                let other: BTreeSet<&String> = other.iter().collect();
                of.iter().filter(|id| other.contains(id)).cloned().collect()
            };
            let another = common(&a, &b) != common(&b, &a);
            if !another {
                change.parts.retain(|part| part.name != "Order");
            }
            for part in change.parts.iter_mut().filter(|part| part.name == "Order") {
                (part.name, part.values) = ("Layer Order".into(), None);
            }
            if change.parts.is_empty() {
                return Ok(None);
            }
            change.said.retain(|said| said != "order changed");
            if another {
                change.said.push("layers in another order".into());
            }
            change.line = words::line(&change.name, &change.said);
        }
        Ok(Some(change))
    }
    fn layer(&self, at: [&str; 2], sides: Sides<'_>, comp: &Comp) -> Result<Change, MergeError> {
        let values = sides.map(|file| file.and_then(|file| file.get("value")));
        let newest = values[1].or(values[0]);
        let kind = kind_of(sides);
        let name = text(newest, "name").unwrap_or_else(|| "Layer".into());
        let found = self.parts(at[1], sides)?;
        let runs = values.map(|value| {
            let from = number(value, "from").unwrap_or(0.);
            value.map(|value| [from, from + number(Some(value), "dur").unwrap_or(0.)])
        });
        let spans: Vec<[f64; 2]> = runs.into_iter().flatten().collect();
        let place = Place {
            composition: comp.id.clone(),
            composition_name: comp.name.clone(),
            from: spans.iter().map(|span| span[0]).fold(f64::MAX, f64::min),
            to: spans.iter().map(|span| span[1]).fold(0., f64::max),
            at: moment(&spans, values, &found),
        };
        let layer_type = text(newest, "type");
        let mut done: Vec<String> = text(values[0], "name").filter(|old| *old != name).map(|old| format!("renamed from {old}")).into_iter().collect();
        if at[0] != at[1] {
            done.push(format!("moved to {}", comp.name));
        }
        let timed = words::retimed(&spans, comp.fps);
        let still = timed.is_empty();
        done.extend(timed);
        if let [Some(was), Some(is)] = sides {
            let told = words::Told { files: [was, is], layer: layer_type.as_deref(), fps: comp.fps };
            let key = |path: &[String]| path.iter().skip(1).take(2).cloned().collect::<Vec<_>>().join(".");
            // What it says and how loud it is come before how it looks.
            let mut rest: Vec<_> = found.iter().map(|(path, part)| (key(path), path, part)).collect();
            rest.sort_by_key(|(key, ..)| !["d.text", "d.gain"].contains(&key.as_str()));
            let rest = rest.into_iter().filter_map(|(key, path, part)| match key.as_str() {
                "name" | "from" | "dur" => None,
                "track" => still.then(|| "moved to another track".to_owned()),
                // Which part of the file it plays follows from where it was cut.
                "d.trim" if !still => None,
                _ => told.did(path, part),
            });
            each(&mut done, rest);
        }
        let line = line(kind, &name, &done);
        let id = text(sides[1].or(sides[0]), "id").unwrap_or_default();
        let shows = shows(kind, layer_type.as_deref(), found.iter().map(|(path, _)| path.as_slice()));
        let parts = found.into_iter().map(|(_, part)| part).collect();
        Ok(Change { kind, about: About::Layer, layer_type, id, name, line, said: done, parts, place: Some(place), spans: runs, shows })
    }
    fn comment(&self, sides: Sides<'_>) -> Change {
        let values = sides.map(|file| file.and_then(|file| file.get("value")));
        let newest = values[1].or(values[0]);
        let messages = |value: Option<&Value>| value.and_then(|value| value.get("messages")?.as_array().cloned()).unwrap_or_default();
        let (before, now) = (messages(values[0]).len(), messages(newest));
        let first = now.first().and_then(|message| text(Some(message), "text"));
        let name = first.map_or_else(|| "Drawing".to_owned(), |text| one_line(&text));
        let kind = kind_of(sides);
        let [old, new] = values.map(|value| text(value, "status").unwrap_or_default());
        let what = match kind {
            Kind::Added => "added",
            Kind::Removed => "removed",
            Kind::Changed if now.len() > before => "answered",
            Kind::Changed if old != new && new == "resolved" => "resolved",
            Kind::Changed if old != new => "reopened",
            Kind::Changed => "edited",
        };
        let comp = text(newest, "comp");
        let comp = comp.and_then(|id| self.comps.iter().find(|(_, comp)| comp.id == id));
        let at = number(newest, "t").unwrap_or(0.);
        Change {
            kind,
            about: About::Comment,
            layer_type: None,
            id: text(sides[1].or(sides[0]), "id").unwrap_or_default(),
            line: format!("Comment {what}: “{name}”"),
            name,
            said: vec![],
            parts: vec![],
            place: comp.map(|(_, comp)| Place {
                composition: comp.id.clone(),
                composition_name: comp.name.clone(),
                from: at,
                to: at,
                at,
            }),
            spans: [None; 2],
            shows: Shows::Picture,
        }
    }
}
/// Of when a layer runs, how it sounds and what it is called.
fn of_clip(path: &[&str]) -> bool {
    matches!(path, [_, "from" | "dur" | "name" | "audioFx", ..])
        || matches!(path, [_, "d", "trim" | "speed" | "timeRemap" | "reverse" | "gain" | "audioMuted" | "pan" | "fadeIn" | "fadeOut" | "preservePitch", ..])
}
/// Something differs between two versions of a layer's file that its picture
/// doesn't show, whatever else does.
pub fn unseen(was: &Value, is: &Value) -> bool {
    project_merge::differing(was, is).iter().any(|path| {
        let path: Vec<_> = path.iter().map(String::as_str).collect();
        of_clip(&path) || matches!(path[..], [_, "shy" | "lock" | "color" | "scaleLinked" | "separateDimensions", ..])
    })
}
/// How a layer's change shows, by where in its file it is.
fn shows<'a>(kind: Kind, layer: Option<&str>, paths: impl Iterator<Item = &'a [String]> + Clone) -> Shows {
    if layer == Some("audio") {
        return Shows::Clip;
    }
    let all = |of: fn(&[&str]) -> bool| {
        let mut paths = paths.clone().map(|path| path.iter().map(String::as_str).collect::<Vec<_>>()).peekable();
        kind == Kind::Changed && paths.peek().is_some() && paths.all(|path| of(&path))
    };
    if all(of_clip) {
        return Shows::Clip;
    }
    if all(|path| matches!(path, [_, "fx" | "blend", ..] | [_, "p", "opacity", ..])) {
        return Shows::Look;
    }
    Shows::Picture
}
/// Adds what isn't said yet.
fn each(said: &mut Vec<String>, more: impl Iterator<Item = String>) {
    for one in more {
        if !said.contains(&one) {
            said.push(one);
        }
    }
}
fn line(kind: Kind, name: &str, said: &[String]) -> String {
    match kind {
        Kind::Added => format!("{name} added"),
        Kind::Removed => format!("{name} removed"),
        Kind::Changed => words::line(name, said),
    }
}
fn kind_of(sides: Sides<'_>) -> Kind {
    match sides {
        [None, _] => Kind::Added,
        [_, None] => Kind::Removed,
        _ => Kind::Changed,
    }
}
/// The middle of what a layer covers in one version and not in the other, or
/// the first keyframe that differs, or the middle of the layer.
fn moment(spans: &[[f64; 2]], values: Sides<'_>, found: &[(Vec<String>, Part)]) -> f64 {
    let middle = |[from, to]: [f64; 2]| from + (to - from) / 2.;
    let Some(now) = spans.last().copied() else {
        return 0.;
    };
    if let [was, is] = spans
        && was != is
    {
        let apart = was[1] <= is[0] || is[1] <= was[0];
        let ends = [[was[0].min(is[0]), was[0].max(is[0])], [was[1].min(is[1]), was[1].max(is[1])]];
        let widest = if ends[0][1] - ends[0][0] > ends[1][1] - ends[1][0] { ends[0] } else { ends[1] };
        return middle(if apart { *is } else { widest });
    }
    let key = found.iter().find_map(|(path, _)| {
        let path: Vec<PathPart> = path.iter().skip(1).map(|part| PathPart::from(part.as_str())).collect();
        let keys = |side: Option<&Value>| {
            let keys = merge::value_at(side?, &path)?.get("kf")?.as_array().cloned();
            keys.map(|keys| keys.into_iter().collect::<Vec<_>>())
        };
        let (was, is) = (keys(values[0]).unwrap_or_default(), keys(values[1]).unwrap_or_default());
        let new = is.iter().find(|key| !was.contains(key)).or_else(|| was.iter().find(|key| !is.contains(key)));
        number(new, "t")
    });
    key.map(|t| now[0] + t).filter(|at| (now[0]..now[1]).contains(at)).unwrap_or_else(|| middle(now))
}
/// Fonts every Mac has, which a text asks for unasked: after its own, for what
/// that doesn't have.
const SYSTEM_FONTS: [&str; 20] = [
    "system-ui", "ui-sans-serif", "ui-serif", "ui-monospace", "ui-rounded", "Helvetica", "Helvetica Neue", "Lucida Grande", "Arial", "Times",
    "Times New Roman", "Courier", "Courier New", "Menlo", "Monaco", "Geneva", "Georgia", "Verdana", "Apple Symbols", "Apple Color Emoji",
];
/// What differs between two locks: which extensions, or which font families.
fn entries(sides: Sides<'_>, member: &'static str, about: About) -> impl Iterator<Item = Change> {
    let all = sides.map(|file| file.and_then(|file| file.get(member)?.as_object().cloned()).unwrap_or_default());
    let mut keys: Vec<String> = vec![];
    for key in all.iter().flat_map(|entries| entries.iter().map(|(key, _)| key.to_string_lossy())) {
        if !keys.contains(&key) {
            keys.push(key);
        }
    }
    keys.into_iter().filter_map(move |key| {
        let found = [all[0].get(key.as_str()), all[1].get(key.as_str())];
        // The rest of an entry is what it needs and who has it.
        let same = |entry: &Value| match about {
            About::Extensions => ["tree", "held", "version", "release"].map(|part| entry.get(part).cloned()).to_vec(),
            _ => vec![Some(entry.clone())],
        };
        if found[0].map(same) == found[1].map(same) {
            return None;
        }
        if about == About::Fonts && SYSTEM_FONTS.iter().any(|font| font.eq_ignore_ascii_case(&key)) {
            return None;
        }
        let id = text(found[1].or(found[0]), "id").filter(|_| about == About::Extensions);
        let name = id.map_or_else(|| key.clone(), |id| project_merge::words(&id));
        let kind = kind_of(found);
        let done = match kind {
            Kind::Added => "added",
            Kind::Removed => "removed",
            Kind::Changed => "updated",
        };
        Some(Change { kind, about, layer_type: None, id: key, line: format!("{name} {done}"), name, said: vec![], parts: vec![], place: None, spans: [None; 2], shows: Shows::Picture })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_model::{json::parse, shared_tree::split};
    use serde_json::{Value as Json, json};

    fn layer(id: &str, kind: &str, from: f64, dur: f64, d: Json) -> Json {
        let opacity = json!({ "v": 100, "kf": [], "expr": null });
        json!({ "id": id, "type": kind, "name": id, "from": from, "dur": dur, "on": true,
            "p": { "opacity": opacity, "position.x": opacity, "position.y": opacity }, "fx": [], "d": d })
    }
    fn project() -> Json {
        json!({
            "id": "P", "name": "Spring", "compId": "main",
            "assets": { "tour": { "id": "tour", "kind": "video", "name": "Tour.mp4", "dur": 30 },
                "logo": { "id": "logo", "kind": "image", "name": "Logo.png" } },
            "comps": {
                "main": { "id": "main", "name": "Main", "created": 1, "w": 1920, "h": 1080, "fps": 30, "dur": 20, "layers": [
                    layer("Title", "text", 2., 4., json!({ "text": { "v": "Hello", "kf": [], "expr": null } })),
                    layer("Tour", "video", 0., 10., json!({ "asset": "tour", "trim": 0 })),
                    layer("Logo", "image", 0., 20., json!({ "asset": "logo" })),
                ] },
                "intro": { "id": "intro", "name": "Intro", "created": 2, "w": 100, "h": 100, "fps": 30, "dur": 5, "layers": [] },
            },
        })
    }
    fn tree(project: &Json) -> Files {
        split(&parse(&project.to_string()).unwrap()).unwrap().files
    }
    fn after(edit: impl FnOnce(&mut Json)) -> Vec<Change> {
        let mut project = project();
        let was = tree(&project);
        edit(&mut project);
        between(&was, &tree(&project)).unwrap()
    }
    fn said_of(edit: impl FnOnce(&mut Json)) -> Vec<String> {
        after(edit).into_iter().map(|change| change.line).collect()
    }
    /// The layer at `n` in Main.
    fn at(project: &mut Json, n: usize) -> &mut Json {
        &mut project["comps"]["main"]["layers"][n]
    }

    #[test]
    fn one_change_reads_as_an_editor_says_it() {
        assert_eq!(after(|_| {}), vec![]);
        assert_eq!(said_of(|p| at(p, 0)["d"]["text"]["v"] = json!("Goodbye")), ["Title: new text"]);
        assert_eq!(said_of(|p| at(p, 1)["dur"] = json!(8)), ["Tour: 2 s shorter"]);
        // As loud as an editor counts it.
        let gain = |was: f64, is: Json| {
            let mut project = project();
            at(&mut project, 1)["d"]["gain"] = json!({ "v": was, "kf": [], "expr": null });
            let before = tree(&project);
            at(&mut project, 1)["d"]["gain"] = is;
            between(&before, &tree(&project)).unwrap().remove(0).line
        };
        assert_eq!(gain(1., json!({ "v": 0.5, "kf": [], "expr": null })), "Tour: 6 dB quieter");
        assert_eq!(gain(0.5, json!(0.8)), "Tour: 4.1 dB louder");
        assert_eq!(gain(1., json!(0)), "Tour silent");
        assert_eq!(gain(1., json!({ "v": 1, "kf": [{ "t": 0, "v": 0 }, { "t": 1, "v": 1 }], "expr": null })), "Tour: volume animated");
        assert_eq!(said_of(|p| at(p, 1)["dur"] = json!(10.2)), ["Tour: 6 frames longer"]);
        assert_eq!(said_of(|p| at(p, 1)["from"] = json!(3)), ["Tour moved 3 s later"]);
        // Cut from the front: it ends where it did.
        let front = |p: &mut Json| {
            at(p, 1)["from"] = json!(4);
            at(p, 1)["dur"] = json!(6);
        };
        assert_eq!(said_of(front), ["Tour: 4 s shorter"]);
        assert_eq!(after(front)[0].spans, [Some([0., 10.]), Some([4., 10.])]);
        assert_eq!(said_of(|p| at(p, 0)["on"] = json!(false)), ["Title hidden"]);
        // By its picture, but for what the picture says nothing of.
        assert_eq!(after(front)[0].shows, Shows::Clip);
        assert_eq!(after(|p| at(p, 1)["d"]["trim"] = json!(2))[0].shows, Shows::Clip);
        assert_eq!(after(|p| at(p, 0)["on"] = json!(false))[0].shows, Shows::Picture);
        assert_eq!(after(|p| at(p, 0)["p"]["opacity"]["v"] = json!(50))[0].shows, Shows::Look);
        assert_eq!(after(|p| at(p, 0)["p"]["position.x"]["v"] = json!(50))[0].shows, Shows::Picture);
        assert_eq!(said_of(|p| at(p, 0)["name"] = json!("Headline")), ["Headline renamed from Title"]);
        assert_eq!(said_of(|p| at(p, 0)["p"]["opacity"]["v"] = json!(50)), ["Title: opacity down to 50%"]);
        assert_eq!(said_of(|p| p["comps"]["main"]["layers"].as_array_mut().unwrap().swap(0, 2)), ["Main: layers in another order"]);
        assert_eq!(said_of(|p| p["comps"]["main"]["dur"] = json!(25)), ["Main: 5 s longer"]);
        assert_eq!(said_of(|p| p["assets"]["tour"]["name"] = json!("Station.mp4")), ["Station.mp4 renamed from Tour.mp4"]);
        assert_eq!(said_of(|p| p["name"] = json!("Summer")), ["Project renamed to Summer"]);
        let blur = json!([{ "id": "f", "type": "blur", "on": true, "p": {} }]);
        assert_eq!(said_of(|p| at(p, 0)["fx"] = blur), ["Title: Gaussian Blur added"]);
        // One line of a layer that a person changed twice.
        let both = after(|p| {
            at(p, 0)["d"]["text"]["v"] = json!("Goodbye");
            at(p, 0)["p"]["position.x"]["v"] = json!(3);
            at(p, 0)["p"]["position.y"]["v"] = json!(4);
        });
        assert_eq!(both[0].line, "Title: new text and moved up and left");
        let part = |name: &str| both[0].parts.iter().find(|part| part.name == name).unwrap().values.clone().unwrap();
        assert_eq!(part("Text"), ["Hello", "Goodbye"]);
        assert_eq!(part("Position"), ["100, 100", "3, 4"]);
    }
    #[test]
    fn no_change_reads_like_a_field_and_two_numbers() {
        let line = |edit: &dyn Fn(&mut Json)| said_of(edit).join("; ");
        let still = |v: Json| json!({ "v": v, "kf": [], "expr": null });
        let p = |key: &'static str, was: f64, is: f64| {
            let mut project = project();
            at(&mut project, 0)["p"][key] = still(json!(was));
            let before = tree(&project);
            at(&mut project, 0)["p"][key] = still(json!(is));
            between(&before, &tree(&project)).unwrap().remove(0).line
        };
        assert_eq!(p("position.y", 975., 1006.), "Title moved down");
        assert_eq!(p("position.x", 975., 900.), "Title moved left");
        assert_eq!(p("scale.x", 100., 120.), "Title: 20% wider");
        assert_eq!(p("rotation", 0., -12.), "Title rotated 12°");
        assert_eq!(p("opacity", 40., 80.), "Title: opacity up to 80%");
        assert_eq!(p("anchor.x", 0., 80.), "Title: anchor point moved");
        // Hardly sideways is down.
        let slanted = |p: &mut Json| {
            at(p, 0)["p"]["position.x"]["v"] = json!(102);
            at(p, 0)["p"]["position.y"]["v"] = json!(400);
        };
        assert_eq!(line(&slanted), "Title moved down");
        let keys = json!({ "v": 100, "kf": [{ "i": "k", "t": 0, "v": 0 }], "expr": null });
        assert_eq!(line(&|p| at(p, 0)["p"]["position.x"] = keys.clone()), "Title: position animated");
        assert_eq!(line(&|p| at(p, 0)["d"]["size"] = still(json!(90))), "Title: size changed");
        let d = |n: usize, key: &'static str, was: Json, is: Json| {
            let mut project = project();
            at(&mut project, n)["d"][key] = still(was);
            let before = tree(&project);
            at(&mut project, n)["d"][key] = still(is);
            between(&before, &tree(&project)).unwrap().remove(0).line
        };
        assert_eq!(d(0, "size", json!(170), json!(190)), "Title: larger text");
        assert_eq!(d(0, "tracking", json!(12), json!(0)), "Title: letters closer together");
        assert_eq!(d(0, "color", json!("#ffffff"), json!("#ff0000")), "Title: new color");
        assert_eq!(d(1, "speed", json!(1), json!(2)), "Tour: 200% speed");
        assert_eq!(d(1, "trim", json!(0), json!(2)), "Tour slipped 2 s");
        assert_eq!(d(1, "fadeIn", json!(0), json!(1.5)), "Tour fades in over 1.5 s");
        // Effects by their name, and a dial by its own.
        let blur = |on: bool, radius: i64| json!([{ "id": "f", "type": "blur", "on": on, "p": { "radius": still(json!(radius)), "other": still(json!(radius)) } }]);
        let fx = |was: Json, is: Json| {
            let mut project = project();
            at(&mut project, 0)["fx"] = was;
            let before = tree(&project);
            at(&mut project, 0)["fx"] = is;
            between(&before, &tree(&project)).unwrap().remove(0).line
        };
        assert_eq!(fx(blur(true, 4), blur(false, 4)), "Title: Gaussian Blur off");
        assert_eq!(fx(blur(true, 4), blur(true, 9)), "Title: Gaussian Blur adjusted");
        let one = |radius: i64| json!([{ "id": "f", "type": "blur", "on": true, "p": { "radius": still(json!(radius)) } }]);
        assert_eq!(fx(one(4), one(9)), "Title: Gaussian Blur radius up");
        assert_eq!(line(&|p| p["comps"]["main"]["w"] = json!(1080)), "Main now 1080 × 1080");
        assert_eq!(line(&|p| p["comps"]["main"]["fps"] = json!(25)), "Main now 25 fps");
        // What has no words of its own: what the app calls it, and no numbers.
        assert_eq!(line(&|p| at(p, 0)["matteMode"] = json!("luma")), "Title: matte mode changed");
        assert_eq!(line(&|p| at(p, 0)["d"]["fit"] = json!(true)), "Title: fit in box on");
        assert_eq!(line(&|p| at(p, 0)["mblur"] = json!(true)), "Title: motion blur on");
    }
    #[test]
    fn a_layer_s_own_changes_come_along_the_timeline_then_the_rest() {
        let changes = after(|p| {
            p["assets"].as_object_mut().unwrap().remove("logo");
            p["comps"]["main"]["layers"].as_array_mut().unwrap().remove(2);
            at(p, 0)["d"]["text"]["v"] = json!("Goodbye");
            at(p, 1)["d"]["asset"] = json!("other");
            p["comps"]["intro"]["layers"] = json!([layer("Dot", "solid", 0., 1., json!({}))]);
            p["comps"]["end"] = json!({ "id": "end", "name": "End", "created": 3, "dur": 2, "layers": [layer("Bye", "solid", 0., 1., json!({}))] });
        });
        let lines: Vec<&str> = changes.iter().map(|change| change.line.as_str()).collect();
        // A new composition brings its layers with it, and one line.
        assert_eq!(lines, ["Tour replaced with other", "Logo removed", "Title: new text", "Dot added", "End added", "Logo.png removed"]);
        let place = changes[3].place.as_ref().unwrap();
        assert_eq!((place.composition.as_str(), place.composition_name.as_str()), ("intro", "Intro"));
        assert_eq!(changes[0].parts[0].values.as_ref().unwrap()[0], "Tour.mp4");
        assert!(changes[5].place.is_none());
    }
    #[test]
    fn a_layer_taken_to_another_composition_is_one_change() {
        let changes = after(|p| {
            let title = p["comps"]["main"]["layers"].as_array_mut().unwrap().remove(0);
            p["comps"]["intro"]["layers"] = json!([title]);
        });
        assert_eq!(changes.len(), 1, "{changes:?}");
        assert_eq!((changes[0].line.as_str(), changes[0].kind), ("Title moved to Intro", Kind::Changed));
        assert_eq!(changes[0].place.as_ref().unwrap().composition, "intro");
    }
    #[test]
    fn the_moment_shows_what_differs() {
        let moment = |edit: fn(&mut Json)| after(edit)[0].place.as_ref().unwrap().at;
        // The two seconds that were cut off, not the middle of what stayed.
        assert_eq!(moment(|p| at(p, 1)["dur"] = json!(8)), 9.);
        assert_eq!(moment(|p| at(p, 0)["d"]["text"]["v"] = json!("Goodbye")), 4.);
        // Moved clear of where it was: where it is now.
        assert_eq!(moment(|p| at(p, 0)["from"] = json!(10)), 12.);
        let keys = json!([{ "i": "k", "t": 1.5, "v": 0 }]);
        let mut project = project();
        at(&mut project, 0)["p"]["opacity"]["kf"] = keys;
        let changes = between(&tree(&self::project()), &tree(&project)).unwrap();
        assert_eq!(changes[0].place.as_ref().unwrap().at, 3.5);
        // Where the title above it, new too, doesn't stand.
        let both = after(|p| {
            at(p, 0)["d"]["text"]["v"] = json!("Goodbye");
            at(p, 1)["p"]["opacity"]["v"] = json!(50);
        });
        let of = |name: &str| both.iter().find(|change| change.name == name).unwrap();
        let (title, tour) = (of("Title"), of("Tour"));
        assert_eq!(title.place.as_ref().unwrap().at, 4.);
        let ([_, Some(under)], [_, Some(over)]) = (tour.spans, title.spans) else { panic!("{both:?}") };
        let at = tour.place.as_ref().unwrap().at;
        assert!((under[0]..under[1]).contains(&at) && !(over[0]..over[1]).contains(&at), "{at} {under:?} {over:?}");
        assert_eq!(changes[0].parts[0].values.as_ref().unwrap()[1], "1 keyframe");
    }
    #[test]
    fn a_small_space_counts_what_came_and_went() {
        let changes = after(|p| {
            at(p, 0)["d"]["text"]["v"] = json!("Goodbye");
            at(p, 1)["dur"] = json!(8);
            let layers = p["comps"]["main"]["layers"].as_array_mut().unwrap();
            layers.push(layer("One", "solid", 0., 1., json!({})));
            layers.push(layer("Two", "solid", 1., 1., json!({})));
        });
        assert_eq!(lines(&changes, 5), ["Tour: 2 s shorter", "2 layers added", "Title: new text"]);
        assert_eq!(lines(&changes, 2), ["Tour: 2 s shorter", "3 more"]);
    }
    #[test]
    fn a_file_that_came_with_its_layer_is_one_change() {
        let file = |id: &str| json!({ "id": id, "kind": "video", "name": format!("{id}.mp4"), "dur": 5 });
        let adds = |p: &mut Json, shown: Option<&str>| {
            p["assets"]["walk"] = file("walk");
            if let Some(asset) = shown {
                let clip = layer("walk.mp4", "video", 0., 5., json!({ "asset": { "v": asset, "kf": [], "expr": null } }));
                p["comps"]["main"]["layers"].as_array_mut().unwrap().push(clip);
            }
        };
        assert_eq!(lines(&after(|p| adds(p, Some("walk"))), 9), ["walk.mp4 added"]);
        // One that nothing shows yet is news, and so is one put to a clip.
        assert_eq!(lines(&after(|p| adds(p, None)), 9), ["walk.mp4 added"]);
        assert_eq!(after(|p| adds(p, None))[0].about, About::File);
        assert_eq!(lines(&after(|p| adds(p, Some("tour"))), 9), ["walk.mp4 added"; 2]);
    }
    #[test]
    fn locks_and_comments_say_what_happened() {
        let mut project = project();
        let message = json!({ "id": "m", "at": 1, "text": "Louder here", "author": "Ana" });
        project["comments"] = json!([{ "id": "c", "comp": "main", "t": 7, "status": "open", "messages": [message] }]);
        let was = tree(&project);
        let mut is = was.clone();
        let lock = |tree: &str| json!({ "extensions": { "ext_1": { "id": "deep-glow", "tree": tree } } }).to_string().into_bytes();
        let (mut before, comment) = (was.clone(), is.keys().find(|path| path.starts_with("comments/")).cloned().unwrap());
        before.insert("extensions.lock".into(), lock("a"));
        is.insert("extensions.lock".into(), lock("b"));
        // A text brings the fonts behind its own, which nobody chose.
        let fonts = |all: Json| json!({ "fonts": all }).to_string().into_bytes();
        before.insert("fonts.lock".into(), fonts(json!({})));
        is.insert("fonts.lock".into(), fonts(json!({ "Lucida Grande": {}, "helvetica": {}, "Druk": {} })));
        let resolved = String::from_utf8(is[&comment].clone()).unwrap().replace("\"open\"", "\"resolved\"");
        is.insert(comment, resolved.into_bytes());
        let changes = between(&before, &is).unwrap();
        assert_eq!(changes.iter().map(|change| change.line.as_str()).collect::<Vec<_>>(), ["Comment resolved: “Louder here”", "Deep Glow updated", "Druk added"]);
        assert_eq!(changes[0].place.as_ref().unwrap().at, 7.);
    }
}
