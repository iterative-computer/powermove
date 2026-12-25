//! Merging a shared project, so that the result is one the app accepts.
//!
//! [`pm_model::merge`] merges files, fields and lists. This is the same
//! merge with what only the kernel knows on top: that what a layer refers to
//! is there, that parents, groups, mattes, followed paths and compositions
//! don't lead back to themselves, and that the 3D data reads. Each side is a
//! project the app made, so a rule only breaks where a change of ours meets
//! one of theirs; those two changes become a conflict, held as ours like any
//! other.
//!
//! What broke is a set of [`Fact`]s, each a field or an object. A choice
//! sets them all to one side, where the rule held. That can meet another
//! change of the other side's: then its facts join the conflict, so the last
//! resort is all of one side, which is a whole project.
//!
//! What meets what depends on which side the open conflicts are held as. The
//! rules are asked of the merge held as ours and held as theirs, so both
//! people are asked the same questions.
//!
//! What a cut and a ripple mean on the timeline is worked out before any
//! field is merged ([`cuts`], [`ripple`]).

mod cuts;
mod ripple;

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use pm_model::json::{JsonSlice, parse};
use pm_model::merge::{self, File, Loses, Object, REFERENCES};
use pm_model::parallel;
use pm_model::shared_tree::{Files, encode_name};
use pm_model::{JsString, Map, PathPart, Value};

pub use pm_model::merge::{Choice, Conflict, ConflictKind, MergeError, Merged};

use crate::commands::hierarchy::Hierarchy;
use crate::commands::{groups, layers, properties, scene3d, track, values, vector};

const PROJECT: &str = "project.json";

/// Merges `theirs` into `ours`; `base` is the last version both had. The
/// result holds ours where a conflict is open, and is always a project the
/// app opens. `choices` are answers to conflicts of an earlier run, by id.
pub fn merge(
    base: &Files,
    ours: &Files,
    theirs: &Files,
    choices: &BTreeMap<String, Choice>,
) -> Result<Merged, MergeError> {
    let whole = |files: &Files| {
        Ok(Merged {
            files: files.clone(),
            conflicts: Vec::new(),
        })
    };
    if ours == theirs || theirs == base {
        return whole(ours);
    }
    if ours == base {
        return whole(theirs);
    }
    let sides = merge::align(base, ours, theirs)?;
    let mut cut = cuts::align(base, &sides[0], &sides[1], choices)?;
    let open = cut.open.iter().flat_map(|open| &open.layers);
    let open = open.cloned().collect();
    let trees = [&mut cut.base, &mut cut.ours, &mut cut.theirs];
    let gaps = ripple::settle(trees, &open, choices)?;
    let (base, ours, theirs) = (&*cut.base, &*cut.ours, &*cut.theirs);
    let mut check = Check::new([base, ours, theirs], cut.open, cut.deleted);
    // The questions first, then what the answers to some of them do.
    if !choices.is_empty() {
        check.run(&BTreeMap::new())?;
    }
    let merged = check.run(choices)?;
    let mut merged = check.finish(merged)?;
    merged.conflicts.extend(gaps);
    ripple::apart(&sides, &mut merged.files)?;
    merge::name(base, ours, theirs, &mut merged.conflicts)?;
    // The others say it themselves.
    let plain = |conflict: &&mut Conflict| conflict.said == [None, None];
    for conflict in merged.conflicts.iter_mut().filter(plain) {
        conflict.property = property(conflict, [ours, theirs, base])?;
        if conflict.kind == ConflictKind::Moved {
            moved(conflict, [ours, theirs, base])?;
        } else {
            conflict.said = said(conflict, [ours, theirs, base])?;
        }
    }
    Ok(merged)
}

/// One version to merge `sides` from, out of two that both of them go on from:
/// `one` and `other`, which last had `was` in common. Where those two can't be
/// brought together and the sides differ, it has what neither side has, so
/// that the person is asked: no side's answer is taken back without a word.
/// It is only for that merge, and need not be a project the app opens.
pub fn common(
    was: &Files,
    one: &Files,
    other: &Files,
    sides: [&Files; 2],
) -> Result<Files, MergeError> {
    let Merged {
        mut files,
        conflicts,
    } = merge(was, one, other, &BTreeMap::new())?;
    for conflict in conflicts {
        let at = |files: &Files| -> Result<Option<Value>, MergeError> {
            let file = merge::read(files, &conflict.file)?;
            Ok(file.and_then(|file| merge::value_at(&file, &conflict.path).cloned()))
        };
        // One that says more than a value is as `one` has it.
        if at(one)? != conflict.ours || at(other)? != conflict.theirs {
            continue;
        }
        let now = [at(sides[0])?, at(sides[1])?];
        let had = [&conflict.base, &conflict.ours, &conflict.theirs];
        let value = neither(had.map(Option::as_ref), now.each_ref().map(Option::as_ref));
        let file = match conflict.path[..] {
            [] => value,
            _ => merge::read(&files, &conflict.file)?.map(|mut file| {
                merge::put_at(&mut file, &conflict.path, value);
                file
            }),
        };
        match file {
            Some(file) => files.insert(conflict.file, merge::write(&file)),
            None => files.remove(&conflict.file),
        };
    }
    Ok(files)
}

/// [`common`], of what isn't here: `one` and `other` each took it in with
/// changes of their own, and `was` is from before. What they have alike was in
/// it. Nobody can tell what else was, so the person is asked wherever the
/// sides differ in that.
pub fn alike(
    was: &Files,
    one: &Files,
    other: &Files,
    sides: [&Files; 2],
) -> Result<Files, MergeError> {
    let mut files = Files::new();
    for path in one.keys().chain(other.keys()) {
        let same = one.get(path) == other.get(path);
        // A merge takes each side's records of the originals.
        if same || File::of(path) == Some(File::MediaVersions) {
            files.extend(
                one.get_key_value(path)
                    .map(|(path, file)| (path.clone(), file.clone())),
            );
            continue;
        }
        let read = |files: &Files| merge::read(files, path);
        let had = [read(was)?, read(one)?, read(other)?];
        let now = [read(sides[0])?, read(sides[1])?];
        let had = had.each_ref().map(Option::as_ref);
        let Some(mut file) = neither(had, now.each_ref().map(Option::as_ref)) else {
            continue;
        };
        // What is in a list of files follows from the files.
        for list in ["layers", "assets"] {
            if let Some(order) = had.into_iter().flatten().find_map(|file| file.get(list)) {
                merge::put_at(&mut file, &[list.into()], Some(order.clone()));
            }
        }
        files.insert(path.clone(), merge::write(&file));
    }
    Ok(files)
}

/// What two sides last had in common where they have the same `now`, or the
/// last two of those it `had` agree. Where they don't, something else than
/// either side has: one of those it had, or what no project has.
fn neither(had: [Option<&Value>; 3], now: [Option<&Value>; 2]) -> Option<Value> {
    if now[0] == now[1] {
        return now[0].cloned();
    }
    if had[1] == had[2] {
        return had[1].cloned();
    }
    if let [Some(ours), Some(theirs)] = now
        && let (Some(in_ours), Some(in_theirs)) = (members(ours), members(theirs))
        && ours.as_array().is_some() == theirs.as_array().is_some()
    {
        let old = had.into_iter().flatten().filter_map(members).flatten();
        let (mut seen, mut both) = (HashSet::new(), Vec::new());
        for key in old.chain(in_ours).chain(in_theirs) {
            if !seen.insert(key) {
                continue;
            }
            let path = [PathPart::Key(key.clone())];
            let had = had.map(|value| merge::value_at(value?, &path));
            let now = now.map(|value| merge::value_at(value?, &path));
            if let Some(value) = neither(had, now) {
                both.push((key.clone(), value));
            }
        }
        return Some(match ours {
            Value::Array(_) => Value::Array(both.into_iter().map(|(_, item)| item).collect()),
            _ => Value::Object(both.into_iter().collect()),
        });
    }
    let other = had
        .into_iter()
        .flatten()
        .find(|value| !now.contains(&Some(value)));
    if let Some(other) = other {
        return Some(other.clone());
    }
    match now {
        // It is there, and not as it is now.
        [Some(Value::Object(there)), None] | [None, Some(Value::Object(there))] => {
            let mut there = there.clone();
            there.insert("?", Value::Bool(true));
            Some(Value::Object(there))
        }
        _ if now
            .iter()
            .any(|value| value.is_none_or(|value| value.as_array().is_some())) =>
        {
            Some(Value::Object(Map::new()))
        }
        _ => None,
    }
}

/// The names of an object's members, or the ids of a list's items where each
/// has one.
fn members(value: &Value) -> Option<Vec<&JsString>> {
    match value {
        Value::Object(object) => Some(object.keys().collect()),
        Value::Array(items) => items
            .iter()
            .map(|item| item.get("id").or_else(|| item.get("i"))?.as_js_string())
            .collect(),
        _ => None,
    }
}

/// Something a rule depends on.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Fact {
    /// A member of an object.
    Field(Thing, Vec<String>),
    /// Whether an object is there, in which composition, and its type.
    There(Thing),
    /// Everything about an object.
    Whole(Thing),
}

/// A file of the tree, by a name it keeps when it moves to another
/// composition.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Thing {
    Project,
    /// By the layer's file name, or by its path where an old project has one
    /// id in several compositions.
    Layer(String),
    Comp(String),
    Asset(String),
}

impl Fact {
    fn thing(&self) -> &Thing {
        match self {
            Fact::Field(thing, _) | Fact::There(thing) | Fact::Whole(thing) => thing,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Side {
    Ours,
    Theirs,
}

/// A tree, and where its layers are.
#[derive(Clone)]
struct Tree<'a> {
    files: Cow<'a, Files>,
    at: HashMap<String, String>,
}

/// What the rules read of a layer.
#[derive(Clone)]
struct Layer {
    comp: String,
    /// `id`, `type`, `parent`, `group`, `matteSource`, for the rules.
    head: Value,
    follows: Option<String>,
    shows: Option<String>,
    refs: Vec<Ref>,
}

/// One reference of a layer's.
#[derive(Clone)]
struct Ref {
    /// The value chosen as one, from the file's root.
    path: Vec<String>,
    to: Object,
    name: String,
    loses: Loses,
}

/// A rule that doesn't hold.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Broken {
    kind: ConflictKind,
    facts: BTreeSet<Fact>,
}

/// A conflict the facts of a group are asked as.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Ask {
    /// The field merge reports it, or this does.
    here: bool,
    id: String,
    /// Their value, as text: a person who picks it by hand picks their side.
    theirs: String,
}

/// Facts that are chosen together.
struct Group {
    facts: BTreeSet<Fact>,
    kind: ConflictKind,
    /// Empty until everything a round found is in one group or another. All
    /// those of the field merge are shown, or else the first.
    asks: BTreeSet<Ask>,
    /// Asked once more, as one, where the answers to those don't go together.
    again: Option<Ask>,
}

impl Group {
    fn asked(&self) -> bool {
        self.asks.first().is_some_and(|ask| !ask.here)
    }

    /// The side the answers pick, where there are all of them and they agree.
    fn answer(&self, choices: &BTreeMap<String, Choice>) -> Option<Side> {
        match &self.again {
            Some(again) => again.side(choices),
            None => {
                let mut sides = self.answers(choices)?.into_iter();
                let first = sides.next()?;
                sides.all(|side| side == first).then_some(first)
            }
        }
    }

    /// Every answer given to it; `None` while one is missing.
    fn answers(&self, choices: &BTreeMap<String, Choice>) -> Option<Vec<Side>> {
        let shown = if self.asked() { self.asks.len() } else { 1 };
        let mut sides = Vec::new();
        for (n, ask) in self.asks.iter().enumerate() {
            match ask.side(choices) {
                Some(side) => sides.push(side),
                None if n < shown && ask.here != self.asked() => return None,
                None => {}
            }
        }
        Some(sides)
    }

    fn disagrees(&self, choices: &BTreeMap<String, Choice>) -> bool {
        self.again.is_none()
            && self
                .answers(choices)
                .is_some_and(|sides| sides.windows(2).any(|two| two[0] != two[1]))
    }

    /// The conflict of this check that has no answer.
    fn open(&self, choices: &BTreeMap<String, Choice>) -> Option<&String> {
        let ask = match &self.again {
            Some(again) => again,
            None if self.asked() => return None,
            None => self.asks.first()?,
        };
        ask.side(choices).is_none().then_some(&ask.id)
    }
}

impl Ask {
    fn side(&self, choices: &BTreeMap<String, Choice>) -> Option<Side> {
        Some(match choices.get(&self.id)? {
            Choice::Theirs => Side::Theirs,
            Choice::Value(value) if pm_model::json::to_canonical_string(value) == self.theirs => {
                Side::Theirs
            }
            Choice::Ours | Choice::Value(_) => Side::Ours,
        })
    }
}

struct Check<'a> {
    base: Tree<'a>,
    ours: Tree<'a>,
    theirs: Tree<'a>,
    choices: BTreeMap<String, Choice>,
    /// Layers whose id is in more than one composition of one tree.
    repeated: HashSet<String>,
    /// Clips cut in different places, with their pieces: held whole.
    open: Vec<cuts::Open>,
    /// Clips one side cut and the other deleted, with their pieces.
    deleted: Vec<BTreeSet<String>>,
    groups: Vec<Group>,
    conflicts: Vec<Conflict>,
    /// The merge held as ours, and as theirs where that is another.
    held: Vec<Held>,
}

/// The merge with each open conflict as one side has it.
#[derive(Clone)]
struct Held {
    side: Side,
    out: Tree<'static>,
    /// Its layers, by path.
    layers: BTreeMap<String, Layer>,
    /// Files whose list of others may be out of date.
    relist: BTreeSet<String>,
}

fn dir_of(comp: &str) -> String {
    format!("comps/{comp}/")
}

fn comp_file(comp: &str) -> String {
    format!("comps/{comp}/comp.json")
}

/// The file whose list an object is in.
fn list_of(path: &str) -> String {
    layer_at(path).map_or_else(|| PROJECT.to_owned(), |(comp, _)| comp_file(comp))
}

/// The composition and the layer of a layer's file, as its path names them.
fn layer_at(path: &str) -> Option<(&str, &str)> {
    let (comp, layer) = path.strip_prefix("comps/")?.split_once("/layers/")?;
    Some((comp, layer.strip_suffix(".json")?))
}

fn under<'f>(files: &'f Files, dir: &str) -> impl Iterator<Item = (&'f String, &'f Vec<u8>)> {
    let dir = dir.to_owned();
    files
        .range(dir.clone()..)
        .take_while(move |(path, _)| path.starts_with(&dir))
}

fn name(id: &str) -> String {
    encode_name(&JsString::from(id))
}

fn parts(path: &[String]) -> Vec<PathPart> {
    path.iter()
        .map(|part| PathPart::from(part.as_str()))
        .collect()
}

/// `parent` or `group`, where the path is that link of a layer's.
fn hangs_by(path: &[String]) -> Option<&str> {
    match path {
        [value, link] if value == "value" => Some(link.as_str()),
        _ => None,
    }
    .filter(|link| matches!(*link, "parent" | "group"))
}

/// Whether a path is a channel that says where a layer is.
fn is_pose(path: &[String]) -> bool {
    let [value, p, channel] = path else {
        return false;
    };
    let kind = channel.split('.').next().unwrap_or_default();
    value == "value"
        && p == "p"
        && matches!(
            kind,
            "position" | "rotation" | "orientation" | "scale" | "skew"
        )
}

/// `None` where an item of the path has no id to say which it is.
fn keys(path: &[PathPart]) -> Option<Vec<String>> {
    path.iter()
        .map(|part| match part {
            PathPart::Key(key) => key.as_str().map(str::to_owned),
            PathPart::Index(_) => None,
        })
        .collect()
}

impl<'a> Tree<'a> {
    fn new(files: Cow<'a, Files>, repeated: &HashSet<String>) -> Tree<'a> {
        let layers = files.keys().filter(|path| layer_at(path).is_some());
        let at = layers
            .map(|path| (layer_name(path, repeated), path.clone()))
            .collect();
        Tree { files, at }
    }

    fn path(&self, thing: &Thing) -> Option<String> {
        let path = match thing {
            Thing::Project => PROJECT.to_owned(),
            Thing::Layer(name) => return self.at.get(name).cloned(),
            Thing::Comp(name) => comp_file(name),
            Thing::Asset(name) => format!("assets/{name}.json"),
        };
        self.files.contains_key(&path).then_some(path)
    }

    fn read(&self, thing: &Thing) -> Result<Option<Value>, MergeError> {
        match self.path(thing) {
            Some(path) => merge::read(&self.files, &path),
            None => Ok(None),
        }
    }

    /// The fact as one text; empty when there is nothing.
    fn state(&self, fact: &Fact) -> Result<String, MergeError> {
        Ok(match fact {
            Fact::Field(thing, path) => {
                let file = self.read(thing)?;
                let value = file
                    .as_ref()
                    .and_then(|file| merge::value_at(file, &parts(path)));
                match value {
                    None | Some(Value::Null) => String::new(),
                    Some(value) => pm_model::json::to_canonical_string(value),
                }
            }
            Fact::There(thing) => {
                let Some(path) = self.path(thing) else {
                    return Ok(String::new());
                };
                let kind = match thing {
                    Thing::Layer(_) => self.read(thing)?.and_then(|file| {
                        file.get("value")?.get("type")?.as_str().map(str::to_owned)
                    }),
                    _ => None,
                };
                format!("{path} {}", kind.unwrap_or_default())
            }
            Fact::Whole(thing) => self
                .path(thing)
                .map(|path| String::from_utf8_lossy(&self.files[&path]).into_owned())
                .unwrap_or_default(),
        })
    }
}

fn layer_name(path: &str, repeated: &HashSet<String>) -> String {
    match layer_at(path) {
        Some((_, layer)) if !repeated.contains(layer) => layer.to_owned(),
        _ => path.to_owned(),
    }
}

fn repeated(trees: [&Files; 3]) -> HashSet<String> {
    let mut out = HashSet::new();
    for files in trees {
        let mut seen = HashSet::new();
        for (_, layer) in files.keys().filter_map(|path| layer_at(path)) {
            if !seen.insert(layer) {
                out.insert(layer.to_owned());
            }
        }
    }
    out
}

/// The members that say how layers hang together.
const HEAD: [&str; 5] = ["id", "type", "parent", "group", "matteSource"];

/// A layer without its references, from its file's bytes: a project's layers
/// are mostly keyframes, and those of a layer no one changed aren't read.
fn skim(path: &str, bytes: &[u8]) -> Result<Layer, MergeError> {
    let read = || {
        let file = JsonSlice::of(std::str::from_utf8(bytes).ok()?);
        let mut record = Map::new();
        for (key, value) in file.enter("value")?.members()? {
            let name = key.as_str().unwrap_or_default();
            if name == "d" {
                let comp = value.members().unwrap_or_default().into_iter();
                let comp = comp.filter(|(key, _)| key == "comp");
                let comp = comp.map(|(key, comp)| Some((key, parse(comp.as_str()).ok()?)));
                record.insert(key, Value::Object(comp.collect::<Option<Map>>()?));
            } else if name == "followPath" || HEAD.contains(&name) {
                record.insert(key, parse(value.as_str()).ok()?);
            }
        }
        head(path, &Value::Object(record))
    };
    read().ok_or_else(|| MergeError::Malformed(path.to_owned()))
}

fn head(path: &str, record: &Value) -> Option<Layer> {
    let mut head = Map::new();
    for key in HEAD {
        if let Some(value) = record.get(key) {
            head.insert(key, value.clone());
        }
    }
    let text = |value: Option<&Value>| value.and_then(Value::as_str).map(name);
    Some(Layer {
        comp: layer_at(path)?.0.to_owned(),
        follows: text(record.get("followPath").and_then(|f| f.get("layerId"))),
        shows: text(record.get("d").and_then(|d| d.get("comp"))),
        head: Value::Object(head),
        refs: Vec::new(),
    })
}

fn layer(path: &str, bytes: &[u8]) -> Result<Layer, MergeError> {
    let malformed = || MergeError::Malformed(path.to_owned());
    let file = pm_model::json::parse_bytes(bytes).map_err(|_| malformed())?;
    let mut layer = file
        .get("value")
        .and_then(|record| head(path, record))
        .ok_or_else(malformed)?;
    let refs = &mut layer.refs;
    for reference in REFERENCES
        .iter()
        .filter(|r| r.file == File::Layer && r.loses != Loses::Nothing)
    {
        for path in merge::places(&file, reference.path) {
            let id = merge::value_at(&file, &path).and_then(Value::as_str);
            if let Some(id) = id.filter(|id| !id.is_empty())
                && let Some(path) = keys(&path[..path.len() - reference.inside])
            {
                refs.push(Ref {
                    path,
                    to: reference.to,
                    name: name(id),
                    loses: reference.loses,
                });
            }
        }
    }
    for (path, id) in merge::expression_layers(&file) {
        // The channel, not only its expression.
        if let Some(path) = keys(&path[..path.len() - 1]) {
            refs.push(Ref {
                path,
                to: Object::Layer,
                name: name(&id),
                loses: Loses::Reference,
            });
        }
    }
    Ok(layer)
}

impl<'a> Check<'a> {
    fn new(
        [base, ours, theirs]: [&'a Files; 3],
        open: Vec<cuts::Open>,
        deleted: Vec<BTreeSet<String>>,
    ) -> Check<'a> {
        let repeated = repeated([base, ours, theirs]);
        let tree = |files: &'a Files| Tree::new(Cow::Borrowed(files), &repeated);
        Check {
            base: tree(base),
            ours: tree(ours),
            theirs: tree(theirs),
            choices: BTreeMap::new(),
            repeated,
            open,
            deleted,
            groups: Vec::new(),
            conflicts: Vec::new(),
            held: Vec::new(),
        }
    }

    /// Merges with these answers until every rule holds. Gives the field
    /// merge; where it isn't one side as it is, its files are in `held`.
    fn run(&mut self, choices: &BTreeMap<String, Choice>) -> Result<Merged, MergeError> {
        let [base, ours, theirs] = [&self.base, &self.ours, &self.theirs].map(|tree| &*tree.files);
        let mut merged = merge::fields(base, ours, theirs, choices)?;
        let swapped = if merged.conflicts.is_empty() {
            None
        } else {
            let swapped = choices.iter().map(|(id, choice)| {
                let choice = match choice {
                    Choice::Ours => Choice::Theirs,
                    Choice::Theirs => Choice::Ours,
                    Choice::Value(value) => Choice::Value(value.clone()),
                };
                (id.clone(), choice)
            });
            Some(merge::fields(base, theirs, ours, &swapped.collect())?.files)
        };
        let one_side = |files: &Files| files == ours || files == theirs;
        let known = std::mem::take(&mut self.held);
        if self.open.is_empty() && one_side(&merged.files) && swapped.as_ref().is_none_or(one_side)
        {
            return Ok(merged);
        }
        // Which cuts a clip has is asked before anything else about it.
        merged.conflicts.retain(|conflict| {
            let layer = layer_at(&conflict.file).map(|(_, layer)| layer);
            !self
                .open
                .iter()
                .any(|open| layer.is_some_and(|layer| open.layers.contains(layer)))
        });
        let files = std::mem::take(&mut merged.files);
        let changed = |path: &str| ours.get(path) != theirs.get(path);
        let held = Held::new(Side::Ours, files, &self.repeated, &changed, known.first())?;
        self.held.push(held);
        if let Some(files) = swapped {
            let held = Held::new(
                Side::Theirs,
                files,
                &self.repeated,
                &changed,
                self.held.first(),
            )?;
            self.held.push(held);
        }
        self.choices = choices.clone();
        self.seed(&merged.conflicts);
        self.settle()?;
        Ok(merged)
    }

    /// Conflicts there already are: a rule one of them breaks is part of it.
    fn seed(&mut self, conflicts: &[Conflict]) {
        for open in std::mem::take(&mut self.open) {
            let layers = open.layers.iter().cloned();
            self.groups.push(Group {
                facts: layers
                    .map(|layer| Fact::Whole(Thing::Layer(layer)))
                    .collect(),
                kind: open.conflict.kind,
                asks: BTreeSet::from([ask(&open.conflict, true)]),
                again: None,
            });
            self.conflicts.push(open.conflict);
        }
        for conflict in conflicts {
            if self
                .groups
                .iter()
                .flat_map(|group| &group.asks)
                .any(|ask| ask.id == conflict.id)
            {
                continue;
            }
            let thing = match File::of(&conflict.file) {
                Some(File::Layer) => {
                    let (_, name) = layer_at(&conflict.file).expect("a layer's file");
                    let alone = |tree: &&Tree<'_>| tree.at.contains_key(name);
                    let alone = [&self.base, &self.ours, &self.theirs].iter().any(alone);
                    Thing::Layer(if alone { name } else { &conflict.file }.to_owned())
                }
                Some(File::Comp) => Thing::Comp(
                    conflict
                        .file
                        .split('/')
                        .nth(1)
                        .unwrap_or_default()
                        .to_owned(),
                ),
                Some(File::Asset) => Thing::Asset(
                    conflict
                        .file
                        .trim_start_matches("assets/")
                        .trim_end_matches(".json")
                        .to_owned(),
                ),
                Some(File::Project) => Thing::Project,
                _ => continue,
            };
            let fact = match keys(&conflict.path) {
                Some(path) if path.is_empty() => Fact::There(thing),
                Some(path) => Fact::Field(thing, path),
                None => continue,
            };
            self.groups.push(Group {
                facts: BTreeSet::from([fact]),
                kind: conflict.kind,
                asks: BTreeSet::from([ask(conflict, false)]),
                again: None,
            });
        }
    }

    /// A field of a layer, or the layer where a side doesn't have it: what
    /// shows nothing without the field comes and goes whole.
    fn field(&self, thing: &Thing, path: &[String], loses: Loses) -> Fact {
        let both = self.ours.path(thing).is_some() && self.theirs.path(thing).is_some();
        if loses == Loses::Layer && !both {
            Fact::There(thing.clone())
        } else {
            Fact::Field(thing.clone(), path.to_vec())
        }
    }

    /// A field that names something and, where the sides have its layer in
    /// different compositions, the composition it names it in.
    fn link(&self, thing: Thing, path: &[String], loses: Loses) -> BTreeSet<Fact> {
        let field = self.field(&thing, path, loses);
        let moved = match [&self.ours, &self.theirs].map(|side| side.path(&thing)) {
            [Some(ours), Some(theirs)] => ours != theirs,
            _ => false,
        };
        [Some(field), moved.then_some(Fact::There(thing))]
            .into_iter()
            .flatten()
            .collect()
    }

    /// What `name` is called in `comp`, wherever a side has it now.
    fn target(&self, held: &Held, to: Object, name: &str, comp: &str) -> Thing {
        match to {
            Object::Comp => Thing::Comp(name.to_owned()),
            Object::Asset => Thing::Asset(name.to_owned()),
            Object::Layer | Object::Folder => {
                let path = format!("comps/{comp}/layers/{name}.json");
                let trees = [&self.ours, &self.theirs, &held.out];
                let by_path = trees.iter().any(|tree| tree.at.contains_key(&path));
                Thing::Layer(if by_path { path } else { name.to_owned() })
            }
        }
    }

    // ── The rules ───────────────────────────────────────────────────────────

    /// Every rule that doesn't hold where the two sides met.
    fn broken(&self, held: &Held) -> Result<Vec<Broken>, MergeError> {
        let mut out = Vec::new();
        let changed: Vec<(&String, &Layer)> = held
            .layers
            .iter()
            .filter(|(path, _)| self.ours.files.get(*path) != self.theirs.files.get(*path))
            .collect();
        for (path, layer) in &changed {
            self.references(held, path, layer, &mut out);
        }
        let comps: BTreeSet<&str> = changed
            .iter()
            .map(|(_, layer)| layer.comp.as_str())
            .collect();
        for comp in comps {
            if held.mixed([&self.ours, &self.theirs, &self.base], &dir_of(comp)) {
                self.loops(held, comp, &mut out);
            }
        }
        self.nesting(held, &changed, &mut out);
        self.folders(held, &mut out)?;
        // A deleted clip goes with every piece of it.
        out.extend(self.deleted.iter().map(|layers| {
            Broken {
                kind: ConflictKind::Deleted,
                facts: layers
                    .iter()
                    .map(|layer| Fact::There(Thing::Layer(layer.clone())))
                    .collect(),
            }
        }));
        for (path, _) in &changed {
            self.readable(held, path, &mut out)?;
        }
        // Each side may have been so already: only what neither side has is
        // the merge's.
        let mut met = Vec::new();
        for mut broken in out {
            let (mut like_ours, mut like_theirs) = (true, true);
            let mut apart = BTreeSet::new();
            for fact in broken.facts {
                let [now, ours, theirs] = [
                    held.out.state(&fact)?,
                    self.ours.state(&fact)?,
                    self.theirs.state(&fact)?,
                ];
                like_ours &= now == ours;
                like_theirs &= now == theirs;
                if ours != theirs {
                    apart.insert(fact);
                }
            }
            if !like_ours && !like_theirs {
                broken.facts = &apart | &self.poses(&apart)?;
                met.push(broken);
            }
        }
        Ok(met)
    }

    /// What was written with the links among `facts`: the app rewrites a
    /// layer's pose when it changes what the layer hangs from, so that it
    /// stays where it is on screen.
    fn poses(&self, facts: &BTreeSet<Fact>) -> Result<BTreeSet<Fact>, MergeError> {
        let mut out = BTreeSet::new();
        for fact in facts {
            let Fact::Field(thing, path) = fact else {
                continue;
            };
            let Some(link) = hangs_by(path) else { continue };
            let sides = [self.ours.read(thing)?, self.theirs.read(thing)?];
            let [Some(ours), Some(theirs)] = &sides else {
                continue;
            };
            let channels = [ours, theirs].into_iter().filter_map(|file| {
                let channels = file.get("value")?.get("p")?.as_object()?;
                Some(channels.keys().filter_map(JsString::as_str))
            });
            let mut written: BTreeSet<Vec<String>> = channels
                .flatten()
                .map(|channel| ["value", "p", channel].map(str::to_owned).to_vec())
                .filter(|path| is_pose(path))
                .collect();
            written.insert(vec!["value".to_owned(), format!("{link}Space")]);
            for path in written {
                let field = Fact::Field(thing.clone(), path);
                let [ours, theirs] = [self.ours.state(&field)?, self.theirs.state(&field)?];
                // Only by a side that changed the link.
                let base = self.base.state(&field)?;
                let was = self.base.state(fact)?;
                let by = |side: &Tree<'_>, now: &String| {
                    Ok::<_, MergeError>(*now != base && side.state(fact)? != was)
                };
                if ours != theirs && (by(&self.ours, &ours)? || by(&self.theirs, &theirs)?) {
                    out.insert(field);
                }
            }
        }
        Ok(out)
    }

    /// What a layer refers to is there, and can be what it is used as.
    fn references(&self, held: &Held, path: &str, layer: &Layer, out: &mut Vec<Broken>) {
        for reference in &layer.refs {
            let target = match reference.to {
                Object::Layer => format!("comps/{}/layers/{}.json", layer.comp, reference.name),
                Object::Comp => comp_file(&reference.name),
                Object::Asset => format!("assets/{}.json", reference.name),
                Object::Folder => continue,
            };
            let kind = held
                .layers
                .get(&target)
                .and_then(|layer| values::text(&layer.head, "type"));
            let usable = match reference.path.last().map(String::as_str) {
                Some("parent") => kind.is_none_or(layers::transformable),
                Some("group") => kind.is_none_or(|kind| kind == "group"),
                _ => true,
            };
            let there = held.out.files.contains_key(&target);
            if there && usable {
                continue;
            }
            let link = self.link(held.thing(path), &reference.path, reference.loses);
            let named = Fact::There(self.target(held, reference.to, &reference.name, &layer.comp));
            let kind = if there {
                ConflictKind::Invalid
            } else {
                ConflictKind::Missing
            };
            out.push(Broken {
                kind,
                facts: &link | &BTreeSet::from([named]),
            });
        }
    }

    /// Parents, groups, mattes and followed paths of one composition.
    fn loops(&self, held: &Held, comp: &str, out: &mut Vec<Broken>) {
        let here: Vec<(&String, &Layer)> = under_layers(&held.layers, comp).collect();
        let heads: Vec<Value> = here.iter().map(|(_, layer)| layer.head.clone()).collect();
        let index: HashMap<&str, usize> = heads
            .iter()
            .enumerate()
            .filter_map(|(i, head)| Some((values::text(head, "id")?, i)))
            .collect();
        let tree = Hierarchy::of_values(&heads);
        let next = |i: usize, key: &str| {
            let id = values::text(&heads[i], key).filter(|id| !id.is_empty())?;
            index.get(id).copied()
        };
        let edge = |i: usize, key: &str| {
            let path = ["value", key].map(str::to_owned);
            self.link(held.thing(here[i].0), &path, Loses::Reference)
        };
        // The fields along `key` from `from` until `to`, if it leads there.
        let walk = |from: usize, key: &str, to: usize| -> Option<BTreeSet<Fact>> {
            let (mut at, mut facts) = (from, BTreeSet::new());
            for _ in 0..=heads.len() {
                facts.extend(edge(at, key));
                at = next(at, key)?;
                if at == to {
                    return Some(facts);
                }
            }
            None
        };
        for (i, (path, layer)) in here.iter().enumerate() {
            if self.ours.files.get(*path) == self.theirs.files.get(*path) {
                continue;
            }
            let id = values::text(&layer.head, "id").unwrap_or_default();
            let mut cycle = |facts| {
                out.push(Broken {
                    kind: ConflictKind::Cycle,
                    facts,
                })
            };
            if let Some(group) = next(i, "group")
                && values::text(&layer.head, "type") == Some("group")
                && (group == i || tree.inside(group, &HashSet::from([id])))
                && let Some(facts) = walk(i, "group", i)
            {
                cycle(facts);
            }
            if let Some(parent) = next(i, "parent")
                && layers::would_cycle(
                    &heads,
                    &layer.head,
                    values::text(&heads[parent], "id").unwrap_or_default(),
                )
            {
                // Through parents alone, out of a group of its own, or into
                // the group it is in.
                let mut found = walk(i, "parent", i);
                let (mut at, mut above) = (parent, edge(i, "parent"));
                for _ in 0..heads.len() {
                    if found.is_some() {
                        break;
                    }
                    found = walk(at, "group", i).map(|facts| &facts | &above);
                    above.extend(edge(at, "parent"));
                    let Some(up) = next(at, "parent") else { break };
                    at = up;
                }
                let inside = || walk(i, "group", parent).map(|facts| &facts | &edge(i, "parent"));
                if let Some(facts) = found.or_else(inside) {
                    cycle(facts);
                }
            }
            if let Some(source) = next(i, "matteSource")
                && !layers::valid_matte_source(
                    &heads,
                    &layer.head,
                    values::text(&layer.head, "matteSource"),
                )
            {
                match walk(i, "matteSource", i) {
                    Some(facts) => cycle(facts),
                    // A layer along the way that can't be a matte.
                    None => {
                        let (mut at, mut facts) = (source, edge(i, "matteSource"));
                        for _ in 0..heads.len() {
                            facts.insert(Fact::There(held.thing(here[at].0)));
                            let Some(up) = next(at, "matteSource") else {
                                break;
                            };
                            facts.extend(edge(at, "matteSource"));
                            at = up;
                        }
                        out.push(Broken {
                            kind: ConflictKind::Invalid,
                            facts,
                        });
                    }
                }
            }
            let follows = |name: &str| {
                let (_, layer) = here
                    .iter()
                    .find(|(path, _)| layer_at(path).is_some_and(|(_, l)| l == name))?;
                layer.follows.as_deref()
            };
            let own = layer_at(path).expect("a layer's file").1;
            if let Some(target) = layer.follows.as_deref()
                && vector::follow_cycles(own, target, follows)
            {
                let (mut at, mut facts) = (own, BTreeSet::new());
                while let Some(up) = follows(at) {
                    let path = format!("comps/{comp}/layers/{at}.json");
                    let field = ["value", "followPath"].map(str::to_owned);
                    let known = facts.len();
                    facts.extend(self.link(held.thing(&path), &field, Loses::Reference));
                    if facts.len() == known {
                        break;
                    }
                    at = up;
                }
                out.push(Broken {
                    kind: ConflictKind::Cycle,
                    facts,
                });
            }
        }
    }

    /// A composition isn't inside itself. Nothing in the app refuses to open
    /// one that is, and nothing can draw it.
    fn nesting(&self, held: &Held, changed: &[(&String, &Layer)], out: &mut Vec<Broken>) {
        let mut inside: BTreeMap<&str, BTreeMap<&str, Vec<&String>>> = BTreeMap::new();
        for (path, layer) in &held.layers {
            if let Some(shown) = &layer.shows {
                inside
                    .entry(&layer.comp)
                    .or_default()
                    .entry(shown)
                    .or_default()
                    .push(path);
            }
        }
        for (_, layer) in changed {
            let Some(shown) = layer.shows.as_deref() else {
                continue;
            };
            // The way back, nearest first.
            let mut from: BTreeMap<&str, &str> = BTreeMap::new();
            let mut queue = std::collections::VecDeque::from([shown]);
            while let Some(at) = queue.pop_front() {
                if at == layer.comp {
                    break;
                }
                for next in inside.get(at).into_iter().flat_map(BTreeMap::keys) {
                    if *next != shown && !from.contains_key(next) {
                        from.insert(next, at);
                        queue.push_back(next);
                    }
                }
            }
            if shown != layer.comp && !from.contains_key(layer.comp.as_str()) {
                continue;
            }
            let mut steps = vec![(layer.comp.as_str(), shown)];
            let mut at = layer.comp.as_str();
            while at != shown {
                steps.push((from[at], at));
                at = from[at];
            }
            let field = ["value", "d", "comp"].map(str::to_owned);
            let facts = steps
                .iter()
                .flat_map(|(outer, inner)| &inside[outer][inner])
                .flat_map(|path| self.link(held.thing(path), &field, Loses::Layer))
                .collect();
            out.push(Broken {
                kind: ConflictKind::Cycle,
                facts,
            });
        }
    }

    /// Media folders don't lead back to themselves.
    fn folders(&self, held: &Held, out: &mut Vec<Broken>) -> Result<(), MergeError> {
        if !held.mixed([&self.ours, &self.theirs, &self.base], PROJECT) {
            return Ok(());
        }
        let file = held.out.read(&Thing::Project)?;
        let folders = file
            .as_ref()
            .and_then(|f| f.get("value")?.get("assetFolders")?.as_object());
        let Some(folders) = folders else {
            return Ok(());
        };
        for (id, _) in folders.iter() {
            let (mut at, mut facts) = (id, BTreeSet::new());
            while let Some(up) = folders
                .get_key(at)
                .and_then(|f| f.get("parent")?.as_js_string())
            {
                let path = [
                    "value",
                    "assetFolders",
                    at.as_str().unwrap_or_default(),
                    "parent",
                ];
                let new = facts.insert(Fact::Field(
                    Thing::Project,
                    path.map(str::to_owned).to_vec(),
                ));
                if up == id {
                    out.push(Broken {
                        kind: ConflictKind::Cycle,
                        facts,
                    });
                    break;
                }
                if !new {
                    break;
                }
                at = up;
            }
        }
        Ok(())
    }

    /// The 3D data of a layer both sides changed.
    fn readable(&self, held: &Held, path: &str, out: &mut Vec<Broken>) -> Result<(), MergeError> {
        let bytes = held.out.files.get(path);
        if [&self.ours, &self.theirs]
            .iter()
            .any(|side| side.files.get(path) == bytes)
        {
            return Ok(());
        }
        let Some(file) = merge::read(&held.out.files, path)? else {
            return Ok(());
        };
        if file
            .get("value")
            .is_some_and(|layer| scene3d::validate_layer(layer).is_err())
        {
            let whole = Fact::Whole(held.thing(path));
            out.push(Broken {
                kind: ConflictKind::Invalid,
                facts: BTreeSet::from([whole]),
            });
        }
        Ok(())
    }

    // ── Choosing ────────────────────────────────────────────────────────────

    fn settle(&mut self) -> Result<(), MergeError> {
        loop {
            self.ask()?;
            if let [held] = self.held.as_slice()
                && self
                    .groups
                    .iter()
                    .any(|group| group.answer(&self.choices).is_none())
            {
                let theirs = Held {
                    side: Side::Theirs,
                    ..held.clone()
                };
                self.held.push(theirs);
            }
            for held in &mut self.held {
                for group in &self.groups {
                    // The field merge holds what only it asks.
                    if group.asked() && group.facts.len() == 1 {
                        continue;
                    }
                    let from = match group.answer(&self.choices).unwrap_or(held.side) {
                        Side::Ours => &self.ours,
                        Side::Theirs => &self.theirs,
                    };
                    // Objects first: a field is set where its object is.
                    for fact in group.facts.iter().rev() {
                        held.set(fact, from)?;
                    }
                }
            }
            let mut broken = BTreeMap::new();
            for (i, held) in self.held.iter().enumerate() {
                broken.extend(self.broken(held)?.into_iter().map(|rule| (rule, i)));
            }
            if broken.is_empty() {
                return Ok(());
            }
            let mut grew = false;
            for rule in broken.keys() {
                grew |= self.join(rule.kind, rule.facts.clone());
            }
            if !grew {
                // The rule needs something its facts don't name: everything
                // in the compositions it is about goes with it.
                for (rule, held) in broken {
                    let facts = self.surroundings(&self.held[held], &rule.facts);
                    grew |= self.join(rule.kind, &rule.facts | &facts);
                }
            }
            if !grew {
                return Ok(());
            }
        }
    }

    fn surroundings(&self, held: &Held, facts: &BTreeSet<Fact>) -> BTreeSet<Fact> {
        let trees = [&self.ours, &self.theirs, &held.out];
        let comps: BTreeSet<String> = facts
            .iter()
            .flat_map(|fact| trees.iter().filter_map(|tree| tree.path(fact.thing())))
            .filter_map(|path| Some(path.strip_prefix("comps/")?.split('/').next()?.to_owned()))
            .collect();
        let mut out = BTreeSet::new();
        for tree in trees {
            let things = tree
                .at
                .iter()
                .filter(|(_, path)| layer_at(path).is_some_and(|(comp, _)| comps.contains(comp)));
            out.extend(things.map(|(name, _)| Fact::Whole(Thing::Layer(name.clone()))));
        }
        out
    }

    /// Adds facts to the group that has one of them, bringing groups that
    /// share one together. `false` when one group had them all.
    fn join(&mut self, kind: ConflictKind, facts: BTreeSet<Fact>) -> bool {
        // What an object is decides its fields too.
        let has = |all: &BTreeSet<Fact>, fact: &Fact| {
            all.contains(fact)
                || all.contains(&Fact::There(fact.thing().clone()))
                || all.contains(&Fact::Whole(fact.thing().clone()))
        };
        let touches = |group: &Group| {
            facts.iter().any(|fact| has(&group.facts, fact))
                || !group.asked() && group.facts.iter().any(|fact| has(&facts, fact))
        };
        let (mut together, rest): (Vec<Group>, Vec<Group>) = std::mem::take(&mut self.groups)
            .into_iter()
            .partition(touches);
        self.groups = rest;
        if let [group] = together.as_slice()
            && facts.is_subset(&group.facts)
        {
            self.groups.append(&mut together);
            return false;
        }
        // The question a person sees first is the one that stays.
        together.sort_by(|a, b| (a.asks.is_empty(), &a.asks).cmp(&(b.asks.is_empty(), &b.asks)));
        // An answer to one of them as a whole still stands where the others
        // say the same.
        let mut answers = together.iter().map(|group| group.answer(&self.choices));
        let first = answers.next().flatten();
        let agree = first.is_some() && answers.all(|answer| answer == first);
        let again = together.iter().filter(|_| agree);
        let mut group = Group {
            facts,
            kind,
            asks: BTreeSet::new(),
            again: again.filter_map(|group| group.again.clone()).next(),
        };
        for (i, other) in together.into_iter().enumerate() {
            if i == 0 && !other.asks.is_empty() {
                group.kind = other.kind;
            } else if group.asks.is_empty() {
                group.kind = group.kind.min(other.kind);
            }
            group.asks.extend(other.asks);
            group.facts.extend(other.facts);
        }
        self.groups.push(group);
        true
    }

    /// Makes each new group a conflict, and one of a group whose questions
    /// were answered differently before they were known to be one.
    fn ask(&mut self) -> Result<(), MergeError> {
        for i in 0..self.groups.len() {
            if self.groups[i].asks.is_empty() {
                let conflict = self.conflict(&self.groups[i])?;
                self.groups[i].asks.insert(ask(&conflict, true));
                self.conflicts.push(conflict);
            }
            if self.groups[i].disagrees(&self.choices) {
                let conflict = self.conflict(&self.groups[i])?;
                self.groups[i].again = Some(ask(&conflict, true));
                self.conflicts.push(conflict);
            }
        }
        Ok(())
    }

    /// Shown at its first fact: a field when there is one.
    fn conflict(&self, group: &Group) -> Result<Conflict, MergeError> {
        // The link, not the pose that was written with it.
        let shown = |fact: &&Fact| match fact {
            Fact::Field(thing, path) if is_pose(path) => !["parent", "group"].iter().any(|link| {
                let link = ["value", link].map(str::to_owned).to_vec();
                group.facts.contains(&Fact::Field(thing.clone(), link))
            }),
            _ => true,
        };
        let fact = group.facts.iter().find(shown).expect("what broke");
        let trees = [&self.base, &self.ours, &self.theirs];
        let at = trees.map(|tree| tree.path(fact.thing()));
        let [base, ours, theirs] = &at;
        let file = base
            .clone()
            .or_else(|| [ours, theirs].into_iter().flatten().min().cloned());
        let file = file.unwrap_or_else(|| PROJECT.to_owned());
        let path = match fact {
            Fact::Field(_, path) => parts(path),
            Fact::There(_) | Fact::Whole(_) => Vec::new(),
        };
        let mut texts: [String; 3] = Default::default();
        let mut values: [Option<Value>; 3] = Default::default();
        for (i, tree) in trees.into_iter().enumerate() {
            for fact in &group.facts {
                texts[i].push_str(&tree.state(fact)?);
                texts[i].push('\n');
            }
            let object = tree.read(fact.thing())?;
            values[i] = object.and_then(|object| merge::value_at(&object, &path).cloned());
        }
        let id = merge::conflict_id(group.kind, &file, &path, &texts[0], [&texts[1], &texts[2]]);
        let [base, ours, theirs] = values;
        Ok(Conflict {
            id,
            kind: group.kind,
            file,
            path,
            base,
            ours,
            theirs,
            composition: None,
            object: None,
            property: None,
            said: [None, None],
            chosen: None,
        })
    }

    /// The merge held as ours, and what is left to answer.
    fn finish(mut self, mut merged: Merged) -> Result<Merged, MergeError> {
        if self.held.is_empty() {
            return Ok(merged);
        }
        let mut held = self.held.swap_remove(0);
        let trees = [&self.ours, &self.theirs, &self.base];
        held.follow(trees)?;
        let sides = trees.map(|tree| &*tree.files);
        for path in held.relist.iter().filter(|path| *path != PROJECT) {
            if held.out.files.contains_key(path) {
                merge::list_kept(sides, held.out.files.to_mut(), path)?;
            }
        }
        merge::list_kept(sides, held.out.files.to_mut(), PROJECT)?;
        merge::versions(sides, held.out.files.to_mut())?;
        let open: HashSet<&String> = self
            .groups
            .iter()
            .filter_map(|group| group.open(&self.choices))
            .collect();
        self.conflicts
            .retain(|conflict| open.contains(&conflict.id));
        self.conflicts
            .sort_by(|a, b| (&a.file, &a.id).cmp(&(&b.file, &b.id)));
        merged.files = held.out.files.into_owned();
        merged.conflicts.append(&mut self.conflicts);
        Ok(merged)
    }
}

fn ask(conflict: &Conflict, here: bool) -> Ask {
    let theirs = conflict
        .theirs
        .as_ref()
        .map(pm_model::json::to_canonical_string);
    Ask {
        here,
        id: conflict.id.clone(),
        theirs: theirs.unwrap_or_default(),
    }
}

impl Held {
    /// Reads the layers, the `changed` ones whole, but for those `known` has
    /// with the same bytes.
    fn new(
        side: Side,
        files: Files,
        repeated: &HashSet<String>,
        changed: &(dyn Fn(&str) -> bool + Sync),
        known: Option<&Held>,
    ) -> Result<Held, MergeError> {
        let paths: Vec<&String> = files.keys().filter(|p| layer_at(p).is_some()).collect();
        let read = parallel::map(paths.len(), |i| {
            let (path, bytes) = (paths[i], &files[paths[i]]);
            match known {
                Some(known) if known.out.files.get(path) == Some(bytes) => {
                    Ok(known.layers[path].clone())
                }
                _ if changed(path) => layer(path, bytes),
                _ => skim(path, bytes),
            }
        });
        let mut layers = BTreeMap::new();
        for (path, layer) in paths.into_iter().zip(read) {
            layers.insert(path.clone(), layer?);
        }
        Ok(Held {
            side,
            out: Tree::new(Cow::Owned(files), repeated),
            layers,
            relist: BTreeSet::new(),
        })
    }

    fn thing(&self, path: &str) -> Thing {
        let (_, name) = layer_at(path).expect("a layer's file");
        let known = self.out.at.get(name).is_some_and(|at| at == path);
        Thing::Layer(if known { name } else { path }.to_owned())
    }

    /// Whether the merge has something of both sides under `dir`.
    fn mixed(&self, [ours, theirs, _]: [&Tree<'_>; 3], dir: &str) -> bool {
        [ours, theirs]
            .iter()
            .all(|side| !under(&side.files, dir).eq(under(&self.out.files, dir)))
    }

    fn set(&mut self, fact: &Fact, from: &Tree<'_>) -> Result<(), MergeError> {
        if self.out.state(fact)? == from.state(fact)? {
            return Ok(());
        }
        match fact {
            Fact::Field(thing, path) => {
                let Some(at) = self.out.path(thing) else {
                    return Ok(());
                };
                let Some(mut file) = self.out.read(thing)? else {
                    return Ok(());
                };
                let there = from.read(thing)?;
                let path = parts(path);
                let value = match &there {
                    Some(there) => merge::value_at(there, &path).cloned(),
                    None => without(merge::value_at(&file, &path), &path),
                };
                merge::put_at(&mut file, &path, value);
                self.write(at, merge::write(&file))
            }
            Fact::There(thing) => self.place(thing, from),
            Fact::Whole(thing) => {
                self.place(thing, from)?;
                match from.path(thing) {
                    Some(path) => self.write(path.clone(), from.files[&path].clone()),
                    None => Ok(()),
                }
            }
        }
    }

    fn write(&mut self, path: String, bytes: Vec<u8>) -> Result<(), MergeError> {
        if layer_at(&path).is_some() {
            self.layers.insert(path.clone(), layer(&path, &bytes)?);
        }
        self.out.files.to_mut().insert(path, bytes);
        Ok(())
    }

    /// Puts an object where one side has it, or nowhere.
    fn place(&mut self, thing: &Thing, from: &Tree<'_>) -> Result<(), MergeError> {
        let (now, then) = (self.out.path(thing), from.path(thing));
        if let Thing::Comp(name) = thing {
            if then.is_some() {
                return self.place_comp(name, from);
            }
            for path in keys_under(&self.out.files, &dir_of(name)) {
                let was = self.drop_file(&path);
                let thing = layer_at(&path).map(|(_, layer)| Thing::Layer(layer.to_owned()));
                // A layer that side keeps elsewhere.
                if let Some(thing) = thing
                    && let Some(then) = from.path(&thing)
                {
                    self.put(&thing, was, then, from)?;
                }
            }
            return Ok(());
        }
        let was = now.and_then(|now| {
            self.relist.insert(list_of(&now));
            self.drop_file(&now)
        });
        match then {
            Some(then) => self.put(thing, was, then, from),
            None => Ok(()),
        }
    }

    /// An object at `path`, where `from` has it: what it `was`, or the copy
    /// there where it wasn't or was another type of layer.
    fn put(
        &mut self,
        thing: &Thing,
        was: Option<Vec<u8>>,
        path: String,
        from: &Tree<'_>,
    ) -> Result<(), MergeError> {
        if let Some((comp, _)) = layer_at(&path) {
            self.place_comp(comp, from)?;
        }
        let there = &from.files[&path];
        let mut bytes = there.clone();
        if let Some(was) = was {
            let kind = |bytes| Ok::<_, MergeError>(layer(&path, bytes)?.head.get("type").cloned());
            if layer_at(&path).is_some() && kind(&was)? == kind(there)? {
                bytes = was;
            }
        }
        if let Thing::Layer(name) = thing {
            self.out.at.insert(name.clone(), path.clone());
        }
        self.relist.insert(list_of(&path));
        self.write(path, bytes)
    }

    /// A composition that isn't there, as one side has it: with its layers,
    /// but for those that are elsewhere now.
    fn place_comp(&mut self, comp: &str, from: &Tree<'_>) -> Result<(), MergeError> {
        if self.out.files.contains_key(&comp_file(comp)) {
            return Ok(());
        }
        for path in keys_under(&from.files, &dir_of(comp)) {
            let bytes = from.files[&path].clone();
            if let Some((_, layer)) = layer_at(&path) {
                if self.out.at.contains_key(layer) {
                    continue;
                }
                let by_name = from.at.get(layer) == Some(&path);
                let name = if by_name {
                    layer.to_owned()
                } else {
                    path.clone()
                };
                self.out.at.insert(name, path.clone());
            }
            self.write(path, bytes)?;
        }
        self.relist.insert(comp_file(comp));
        Ok(())
    }

    fn drop_file(&mut self, path: &str) -> Option<Vec<u8>> {
        self.layers.remove(path);
        self.out.at.retain(|_, at| at != path);
        self.out.files.to_mut().remove(path)
    }

    /// What the app keeps true after every edit, where both sides edited:
    /// groups stand above their members, a group publishes only its own
    /// members' controls, and automatic eases follow their neighbours.
    fn follow(&mut self, sides: [&Tree<'_>; 3]) -> Result<(), MergeError> {
        let comps: BTreeSet<String> = self
            .layers
            .values()
            .map(|layer| layer.comp.clone())
            .collect();
        for comp in comps {
            let dir = dir_of(&comp);
            if !self.mixed(sides, &dir) {
                continue;
            }
            let path = comp_file(&comp);
            if self.relist.remove(&path) {
                merge::list_kept(
                    sides.map(|side| &*side.files),
                    self.out.files.to_mut(),
                    &path,
                )?;
            }
            self.stack(&comp, &path)?;
            self.controls(&comp)?;
        }
        let both: Vec<String> = self
            .layers
            .keys()
            .filter(|path| {
                let now = self.out.files.get(*path);
                sides[..2].iter().all(|side| side.files.get(*path) != now)
            })
            .cloned()
            .collect();
        for path in both {
            self.eases(sides, &path)?;
        }
        Ok(())
    }

    fn stack(&mut self, comp: &str, path: &str) -> Result<(), MergeError> {
        let Some(mut file) = merge::read(&self.out.files, path)? else {
            return Ok(());
        };
        let at = [PathPart::from("layers")];
        let Some(order) = merge::value_at(&file, &at).and_then(Value::as_array) else {
            return Ok(());
        };
        let heads: Vec<Value> = order
            .iter()
            .filter_map(Value::as_js_string)
            .filter_map(|id| {
                self.layers
                    .get(&format!("comps/{comp}/layers/{}.json", encode_name(id)))
            })
            .map(|layer| layer.head.clone())
            .collect();
        let stacked = layers::normalize_group_stack(heads);
        let next: Vec<Value> = stacked
            .iter()
            .filter_map(|head| head.get("id").cloned())
            .collect();
        if next != *order {
            merge::put_at(&mut file, &at, Some(Value::Array(next)));
            self.out
                .files
                .to_mut()
                .insert(path.to_owned(), merge::write(&file));
        }
        Ok(())
    }

    fn controls(&mut self, comp: &str) -> Result<(), MergeError> {
        let mut pruned = Vec::new();
        {
            let here: Vec<&Layer> = under_layers(&self.layers, comp)
                .map(|(_, layer)| layer)
                .collect();
            let heads = here.iter().map(|layer| &layer.head);
            let parents: HashMap<&str, &str> = heads
                .filter_map(|head| Some((values::text(head, "id")?, values::text(head, "group")?)))
                .collect();
            for (path, layer) in under_layers(&self.layers, comp) {
                if values::text(&layer.head, "type") != Some("group") {
                    continue;
                }
                let Some(mut file) = merge::read(&self.out.files, path)? else {
                    continue;
                };
                let at = ["value", "smartControls"].map(PathPart::from);
                let list = merge::value_at(&file, &at).and_then(Value::as_array);
                let Some(mut list) = list.cloned() else {
                    continue;
                };
                let owner = values::text(&layer.head, "id").unwrap_or_default();
                if groups::retain_members_controls(&mut list, owner, &parents) {
                    merge::put_at(&mut file, &at, Some(Value::Array(list)));
                    pruned.push((path.clone(), merge::write(&file)));
                }
            }
        }
        pruned
            .into_iter()
            .try_for_each(|(path, bytes)| self.write(path, bytes))
    }

    fn eases(&mut self, sides: [&Tree<'_>; 3], path: &str) -> Result<(), MergeError> {
        let Some(mut file) = merge::read(&self.out.files, path)? else {
            return Ok(());
        };
        let thing = self.thing(path);
        let sides = [sides[0].read(&thing)?, sides[1].read(&thing)?];
        if refresh_eases(&mut file, &sides.each_ref().map(Option::as_ref)) {
            self.write(path.to_owned(), merge::write(&file))?;
        }
        Ok(())
    }
}

fn under_layers<'l>(
    layers: &'l BTreeMap<String, Layer>,
    comp: &str,
) -> impl Iterator<Item = (&'l String, &'l Layer)> {
    let dir = dir_of(comp);
    layers
        .range(dir.clone()..)
        .take_while(move |(path, _)| path.starts_with(&dir))
}

fn keys_under(files: &Files, dir: &str) -> Vec<String> {
    under(files, dir).map(|(path, _)| path.clone()).collect()
}

/// A reference field of a layer one side doesn't have, without the
/// reference.
fn without(value: Option<&Value>, path: &[PathPart]) -> Option<Value> {
    if let Some(Value::Object(channel)) = value
        && channel.contains_key("expr")
    {
        let mut channel = channel.clone();
        channel.insert("expr", Value::Null);
        return Some(Value::Object(channel));
    }
    let plain = matches!(path.last(), Some(PathPart::Key(key)) if key == "parent" || key == "group" || key == "matteSource");
    plain.then_some(Value::Null)
}

/// Eases every keyframe list that is neither side's own again.
fn refresh_eases(value: &mut Value, sides: &[Option<&Value>; 2]) -> bool {
    let mut changed = false;
    match value {
        Value::Object(members) => {
            for (key, child) in members.iter_mut() {
                let there = sides.map(|side| side.and_then(|s| s.as_object()?.get_key(key)));
                if there.iter().flatten().any(|side| side.identical(child)) {
                    continue;
                }
                if key == "kf"
                    && let Some(keys) = child.as_array_mut()
                {
                    let before = keys.clone();
                    track::refresh_auto_bezier(keys);
                    changed |= *keys != before;
                } else {
                    changed |= refresh_eases(child, &there);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                let id = item.get("id").cloned();
                let same = |side: &Value| {
                    let items = side.as_array()?;
                    items
                        .iter()
                        .position(|i| id.is_some() && i.get("id") == id.as_ref())
                };
                let there = sides.map(|side| side.and_then(|s| s.as_array()?.get(same(s)?)));
                if !there.iter().flatten().any(|side| side.identical(item)) {
                    changed |= refresh_eases(item, &there);
                }
            }
        }
        _ => {}
    }
    changed
}

/// What the app calls the property a conflict is about; `None` for a whole
/// object.
fn property(conflict: &Conflict, sides: [&Files; 3]) -> Result<Option<String>, MergeError> {
    let Some(path) = keys(&conflict.path) else {
        return Ok(None);
    };
    let path: Vec<&str> = path.iter().map(String::as_str).collect();
    let mut objects = Vec::new();
    for files in sides {
        objects.extend(merge::read(files, &conflict.file)?);
    }
    Ok(called(&path, &objects.iter().collect::<Vec<_>>()))
}
/// What the app calls what `path` leads to in a file, of which `objects` are
/// versions; `None` for the whole of it.
fn called(path: &[&str], objects: &[&Value]) -> Option<String> {
    // What a member is, by the first side that has it.
    let kind = |at: &[&str]| {
        let at: Vec<PathPart> = at.iter().map(|part| PathPart::from(*part)).collect();
        let kind = |file: &&'_ Value| merge::value_at(file, &at)?.get("type")?.as_str().map(str::to_owned);
        objects.iter().find_map(kind).unwrap_or_default()
    };
    // An effect as the app lists it, with the parameter.
    let effect = |list: &str, id: &str, key: Option<&str>| {
        let known = pm_fx_defs::builtins().effect(&kind(&["value", list, id]));
        let name = known.map_or("Effect", |def| def.label.as_str());
        let param = |key: &str| {
            let found = known.and_then(|def| def.params.iter().find(|p| p.k == key));
            found.map_or_else(|| properties::channel_label(key), |p| p.label.clone())
        };
        match key {
            Some(key) => format!("{name}: {}", param(key)),
            None => name.to_owned(),
        }
    };
    Some(match path {
        [] => return None,
        ["layers" | "assets", ..] => "Order".to_owned(),
        ["media"] => "File".to_owned(),
        ["value", "p", channel, ..] => properties::channel_label(channel),
        ["value", "d", "gain", ..] => "Volume".to_owned(),
        ["value", "d", key, ..] => properties::content_label(&kind(&["value"]), key)
            .map_or_else(|| properties::channel_label(key), str::to_owned),
        [
            "value",
            list @ ("fx" | "audioFx"),
            id,
            "p" | "inputs",
            key,
            ..,
        ] => effect(list, id, Some(key)),
        ["value", list @ ("fx" | "audioFx"), id, ..] => effect(list, id, None),
        ["value", "masks", _, "p", key, ..] => format!("Mask: {}", properties::channel_label(key)),
        ["value", "masks", ..] => "Mask".to_owned(),
        ["value", key, ..] => properties::layer_label(key)
            .or_else(|| label(key))
            .map_or_else(|| properties::channel_label(key), str::to_owned),
        [key, ..] => properties::channel_label(key),
    })
}
/// What the app calls a member of a layer, a composition or a project that no
/// row of Properties shows.
fn label(key: &str) -> Option<&'static str> {
    Some(match key {
        "from" => "Start",
        "dur" => "Duration",
        "on" => "Visibility",
        "followPath" => "Follow Path",
        "smartControls" => "Smart Controls",
        "transitionIn" => "Transition In",
        "transitionOut" => "Transition Out",
        "audioRole" => "Audio Role",
        "labelColor" => "Label Color",
        "w" => "Width",
        "h" => "Height",
        "fps" | "fpsRational" => "Frame Rate",
        "bg" | "backgroundFill" => "Background",
        "work" => "Work Area",
        "shutter" | "motionBlurSamples" => "Motion Blur",
        "audioGain" => "Volume",
        "audioLimit" => "Limiter",
        "audioSampleRate" => "Sample Rate",
        "studioQuality" | "render3d" => "3D Quality",
        "exportDefaults" => "Export Settings",
        "colorDepth" => "Color Depth",
        "assetFolders" => "Folders",
        "interpret" => "Interpretation",
        "cameraLog" | "videoColor" => "Color",
        _ => return None,
    })
}
/// What differs between two versions of a layer's file, as the app calls it.
pub fn differs(was: &Value, is: &Value) -> Vec<String> {
    let mut said: Vec<String> = vec![];
    for path in differing(was, is) {
        let path: Vec<&str> = path.iter().map(String::as_str).collect();
        if let Some(name) = called(&path, &[is, was])
            && !said.contains(&name)
        {
            said.push(name);
        }
    }
    said
}
/// The property `path` leads to in a file and how the app shows both of its
/// values; `sides` has the older version first.
pub(crate) fn shown(
    file: &str,
    path: &[String],
    values: [Option<&Value>; 2],
    sides: [&Files; 2],
) -> Result<(Option<String>, [Option<String>; 2]), MergeError> {
    let of = Conflict {
        id: String::new(),
        kind: ConflictKind::Changed,
        file: file.to_owned(),
        path: path.iter().map(|part| PathPart::from(part.as_str())).collect(),
        base: None,
        ours: values[0].cloned(),
        theirs: values[1].cloned(),
        composition: None,
        object: None,
        property: None,
        said: [None, None],
        chosen: None,
    };
    let sides = [sides[1], sides[0], sides[0]];
    Ok((property(&of, sides)?, said(&of, sides)?))
}
/// The path of every property that two versions of a file differ in.
pub(crate) fn differing(was: &Value, is: &Value) -> Vec<Vec<String>> {
    fn walk<'a>(was: &'a Value, is: &'a Value, path: &mut Vec<&'a str>, out: &mut Vec<Vec<&'a str>>) {
        // As deep as a property goes: past it are its value and keyframes.
        let on = match path.as_slice() {
            [] | ["value"] | ["value", "p" | "d" | "fx" | "audioFx" | "masks"] => true,
            ["value", "fx" | "audioFx" | "masks", _] => true,
            ["value", "fx" | "audioFx" | "masks", _, last] => matches!(*last, "p" | "inputs"),
            _ => false,
        };
        fn members(of: &Value) -> Option<Vec<(&str, &Value)>> {
            match of {
                Value::Object(all) => all.iter().map(|(key, one)| Some((key.as_str()?, one))).collect(),
                Value::Array(all) => all.iter().map(|one| Some((one.get("id")?.as_str()?, one))).collect(),
                _ => None,
            }
        }
        let (Some(was), Some(is)) = (members(was).filter(|_| on), members(is).filter(|_| on)) else {
            return out.push(path.clone());
        };
        let find = |all: &[(&'a str, &'a Value)], key: &str| all.iter().find(|(k, _)| *k == key).map(|(_, one)| *one);
        let gone = was.iter().filter(|(key, _)| find(&is, key).is_none());
        for (key, _) in is.iter().chain(gone) {
            path.push(key);
            match (find(&was, key), find(&is, key)) {
                (Some(was), Some(is)) if was == is => {}
                (Some(was), Some(is)) => walk(was, is, path, out),
                _ => out.push(path.clone()),
            }
            path.pop();
        }
    }
    let mut paths = vec![];
    walk(was, is, &mut vec![], &mut paths);
    paths.into_iter().map(|path| path.into_iter().map(str::to_owned).collect()).collect()
}

/// The name of what `path` holds, by the first side that has it.
fn name_in(sides: [&Files; 3], path: &str) -> Result<Option<String>, MergeError> {
    for files in sides {
        if let Some(file) = merge::read(files, path)? {
            let name = file.get("value").and_then(|value| value.get("name")?.as_js_string());
            return Ok(name.map(JsString::to_string_lossy));
        }
    }
    Ok(None)
}
/// What moved, and what it stands after on each side, by their names.
fn moved(conflict: &mut Conflict, sides: [&Files; 3]) -> Result<(), MergeError> {
    let values = [conflict.ours.clone(), conflict.theirs.clone()];
    let path = keys(&conflict.path).unwrap_or_default();
    let of = |id: &str| -> Result<Option<String>, MergeError> {
        match path.as_slice() {
            // From one composition to another.
            [] => name_in(sides, &comp_file(id)),
            [list, _] if list == "layers" => {
                let dir = conflict.file.strip_suffix("comp.json").unwrap_or_default();
                name_in(sides, &format!("{dir}layers/{}.json", encode_name(&JsString::from(id))))
            }
            [list, _] if list == "assets" => name_in(sides, &merge::asset_path(id)),
            [list @ .., _] => {
                let mut beside = conflict.clone();
                beside.path = list.iter().map(String::as_str).chain([id]).map(PathPart::from).collect();
                property(&beside, sides)
            }
        }
    };
    let layers = path.first().is_some_and(|list| list == "layers");
    let mut said = [None, None];
    for (said, value) in said.iter_mut().zip(&values) {
        *said = Some(match value.as_ref().and_then(Value::as_str) {
            None if layers => "At the front".to_owned(),
            None => "First".to_owned(),
            Some(id) => {
                let other = if path.is_empty() { "another composition" } else { "another" };
                let name = of(id)?.unwrap_or_else(|| other.to_owned());
                if path.is_empty() { format!("In {name}") } else { format!("After {name}") }
            }
        });
    }
    match path.as_slice() {
        [] => conflict.property = Some("Composition".to_owned()),
        // The layer itself, not the composition whose list it is in.
        [_, id] => conflict.object = of(id)?,
        _ => conflict.property = conflict.property.take().map(|name| format!("{name}: Order")),
    }
    conflict.said = said;
    Ok(())
}

/// How a value is shown.
enum Shown<'a> {
    Unit(&'a str),
    /// How loud a sound plays.
    Level,
    /// Named by the effect's own list.
    Choice(&'a [serde_json::Value]),
    /// A word of the app's own, as `color-dodge`.
    Word,
    /// A layer of the same composition, by its id.
    Layer,
}
/// [`Conflict::said`]; `sides` with ours and theirs first.
fn said(conflict: &Conflict, sides: [&Files; 3]) -> Result<[Option<String>; 2], MergeError> {
    let none = Ok([None, None]);
    let Some(path) = keys(&conflict.path) else {
        return none;
    };
    let path: Vec<&str> = path.iter().map(String::as_str).collect();
    let (at, key) = match path.iter().position(|part| *part == "kf") {
        Some(n) => (&path[..n], Some(&path[n + 1..])),
        None => (path.strip_suffix(&["v"]).unwrap_or(&path), None),
    };
    let unit = |channel: &str| match channel {
        "opacity" | "scale" | "scale.x" | "scale.y" | "scale.z" => Some(Shown::Unit("%")),
        "rotation" | "rotation.x" | "rotation.y" | "rotation.z" | "skew" => Some(Shown::Unit("°")),
        _ => Some(Shown::Unit("")),
    };
    let shown = match at {
        ["value", "p", channel] => unit(values::channel_key(channel)),
        ["value", "masks", _, "p", key] => unit(key),
        ["value", list @ ("fx" | "audioFx"), id, "p", key] => {
            let mut kind = None;
            for files in sides {
                let file = merge::read(files, &conflict.file)?;
                let effect = ["value", list, id, "type"].map(PathPart::from);
                let found = file.as_ref().and_then(|file| merge::value_at(file, &effect)?.as_str());
                kind = kind.or(found.map(str::to_owned));
            }
            let known = kind.and_then(|kind| pm_fx_defs::builtins().effect(&kind));
            let param = known.and_then(|def| def.params.iter().find(|p| p.k == *key));
            param.map(|param| match param.presentation.get("options") {
                Some(serde_json::Value::Array(options)) => Shown::Choice(options),
                _ => Shown::Unit(param.presentation.get("unit").and_then(|u| u.as_str()).unwrap_or("")),
            })
        }
        ["value", "parent" | "matteSource" | "group"] => Some(Shown::Layer),
        ["value", "blend" | "matteMode"] | ["value", "d", "align" | "shape" | "fit"] => Some(Shown::Word),
        ["value", "from" | "dur"] => Some(Shown::Unit("s")),
        ["value", "d", "gain" | "audioGain"] => Some(Shown::Level),
        _ => None,
    };
    let Some(shown) = shown else {
        return none;
    };
    let one = |value: &Value| -> Result<Option<String>, MergeError> {
        Ok(match &shown {
            Shown::Unit(unit) => value.as_f64().map(|n| with_unit(n, unit)),
            Shown::Level => value.as_f64().map(|gain| match (200. * gain.log10()).round() / 10. {
                db if db.is_finite() => with_unit(db, "dB").replace('-', "−"),
                _ => "Silent".to_owned(),
            }),
            Shown::Choice(options) => {
                let same = |v: &serde_json::Value| {
                    v.as_f64().is_some_and(|v| Some(v) == value.as_f64())
                        || v.as_str().is_some_and(|v| Some(v) == value.as_str())
                };
                let named = options.iter().find(|option| same(&option["v"]));
                named.and_then(|option| option["label"].as_str()).map(str::to_owned)
            }
            Shown::Word => value.as_str().map(words),
            Shown::Layer if matches!(value, Value::Null) => Some("None".to_owned()),
            Shown::Layer => {
                let Some((layers, id)) = conflict.file.rsplit_once('/').zip(value.as_js_string()) else {
                    return Ok(None);
                };
                let file = format!("{}/{}.json", layers.0, encode_name(id));
                Some(name_in(sides, &file)?.unwrap_or_else(|| "Another layer".to_owned()))
            }
        })
    };
    let side = |value: &Option<Value>| -> Result<Option<String>, MergeError> {
        let Some(value) = value else {
            return Ok(None);
        };
        let seconds = |t: Option<&Value>| t.and_then(Value::as_f64).map(|t| with_unit(t, "s"));
        match key {
            Some([_]) => {
                let v = value.get("v").map(one).transpose()?.flatten();
                Ok(v.zip(seconds(value.get("t"))).map(|(v, t)| format!("{v} at {t}")))
            }
            Some([_, "t"]) => Ok(seconds(Some(value))),
            Some([_, "v"]) => one(value),
            Some(_) => Ok(None),
            None => match value.get("v") {
                Some(_) if value.get("expr").is_some_and(|e| !matches!(e, Value::Null)) => Ok(None),
                Some(_) if value.get("kf").and_then(Value::as_array).is_some_and(|kf| !kf.is_empty()) => Ok(None),
                Some(v) => one(v),
                None => one(value),
            },
        }
    };
    Ok([side(&conflict.ours)?, side(&conflict.theirs)?])
}
/// `80%`, `12°`, `1.5 s`; pixels need no unit, as in Properties.
pub(crate) fn with_unit(n: f64, unit: &str) -> String {
    // Never `-0`.
    let n = (n * 100.).round() / 100. + 0.;
    match unit {
        "" | "px" => n.to_string(),
        "%" | "°" => format!("{n}{unit}"),
        _ => format!("{n} {unit}"),
    }
}
/// `color-dodge` as `Color Dodge`.
pub(crate) fn words(code: &str) -> String {
    let word = |word: &str| {
        let mut rest = word.chars();
        rest.next().map(|first| first.to_uppercase().chain(rest).collect::<String>())
    };
    let all: Vec<String> = code.split(['-', '_', ' ']).filter_map(word).collect();
    all.join(" ")
}
