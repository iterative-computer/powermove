//! Three-way merge of a shared project.
//!
//! The inputs are three trees of the [`shared_tree`](crate::shared_tree): the
//! last version both sides had, ours and theirs. A file changed on one side
//! takes that side. A file changed on both merges field by field, and the
//! lists whose records have ids item by item: [`fields`] says which those are,
//! and [`WITHIN`] adds the ones inside values the tree carries whole. Any
//! other list is one value. What both sides changed differently is a
//! [`Conflict`]; the result holds ours there until a [`Choice`] says
//! otherwise, and everything else is merged whatever stays open.
//!
//! The result is the same whichever side runs it: swapping the sides swaps
//! ours and theirs and nothing else. One thing depends on the side by design:
//! an id both made for different objects is renamed on theirs ([`separate`]),
//! since ours may be selected or open.
//!
//! Whether references still hold, and whether the graph they make is one the
//! app accepts, is the kernel's to say (`project_merge` in `pm-kernel`);
//! [`REFERENCES`] is the list it checks.

mod list;
mod same;
mod separate;
mod values;

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use crate::hash::sha256;
use crate::json::{JsString, Map, Value, parse_bytes, to_canonical_string};
use crate::patch::PathPart;
use crate::shared_tree::fields::{self, Record, Rule};
use crate::shared_tree::{Files, encode_name, used_versions};
use values::Values;

pub use separate::{point_layers, separate};

/// What a merge gives: the files, holding ours where a conflict is open.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Merged {
    pub files: Files,
    pub conflicts: Vec<Conflict>,
}

/// One thing both sides changed.
#[derive(Clone, Debug, PartialEq)]
pub struct Conflict {
    /// The same for the same three values, whichever side merges.
    pub id: String,
    pub kind: ConflictKind,
    /// Where the base has it; a layer may be in another composition since.
    pub file: String,
    /// Members from the file's root (`value` first, for the record's own); an
    /// item of a keyed list is named by its key. Empty for the whole object.
    pub path: Vec<PathPart>,
    /// `None` where the side does not have it.
    pub base: Option<Value>,
    pub ours: Option<Value>,
    pub theirs: Option<Value>,
    /// The name of the composition it is in.
    pub composition: Option<String>,
    /// The name of the layer, asset or composition it is about.
    pub object: Option<String>,
    /// The property as the app names it (filled in by the kernel).
    pub property: Option<String>,
    /// How the app shows ours and theirs, where a value alone doesn't say: a
    /// number has a unit, a choice a code, a layer an id, a place what it
    /// comes after (filled in by the kernel).
    pub said: [Option<String>; 2],
    /// What the merge holds until a person says otherwise, where that isn't
    /// ours whoever merges.
    pub chosen: Option<Choice>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ConflictKind {
    /// Both sides changed the value.
    Changed,
    /// One side deleted what the other changed.
    Deleted,
    /// Two different keyframes at one time.
    SameTime,
    /// Both sides moved it, to different places. The values are where it
    /// stands on each side: the item of its list it comes after, of those
    /// neither side moved (null at the front), or a composition's id.
    Moved,
    /// One side deleted what the other now refers to.
    Missing,
    /// Each side's change is fine and together they make a loop: a parent,
    /// group, matte or path that leads back, a composition inside itself.
    Cycle,
    /// The two changes make a project the app refuses.
    Invalid,
    /// One side closed or opened a gap in a composition, and the other put
    /// something after it. The value of the side that did is the gap (`at`
    /// and `by` in seconds, and how many `gaps`), and choosing that side
    /// moves what comes after it along.
    Gap,
}

/// A person's answer to a conflict.
#[derive(Clone, Debug, PartialEq)]
pub enum Choice {
    Ours,
    Theirs,
    /// Another value in the same place. Where there is only one side or the
    /// other to take (a deletion, a place in a list), it is ours unless it
    /// says what theirs does.
    Value(Value),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MergeError {
    /// A file of the tree is not JSON of the shape the tree has.
    Malformed(String),
}

impl std::fmt::Display for MergeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MergeError::Malformed(file) => write!(f, "{file} can't be read"),
        }
    }
}

impl std::error::Error for MergeError {}

// ── The tables ──────────────────────────────────────────────────────────────

/// Which file of the tree a path names.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum File {
    Project,
    Comp,
    Layer,
    Asset,
    Comment,
    MediaVersions,
    /// `extensions.lock` and `fonts.lock`: their owners merge them.
    Lock,
}

/// How a value merges when both sides changed it.
#[derive(Clone, Copy)]
enum Shape {
    /// As one value.
    One,
    /// A constant as one value; `{ v, kf, expr }` by the record.
    Property(&'static Record),
    Record(&'static Record),
    /// An object of like members, which anyone may start.
    Members(&'static Rule),
    /// A list merged by the members that make an item's key; none when the
    /// item is the key.
    Keyed(&'static [&'static str], &'static Rule),
    /// Ids that only order other files: who is in it follows from which files
    /// the merge keeps.
    Order,
    /// The app's own 3D data, which the tree carries whole: objects by member
    /// all the way down.
    Data,
}

/// Merges finer, or coarser, than the tree's own table says. Members are
/// joined by `/`; `*` is any one member or item.
const WITHIN: &[(File, &str, Shape)] = &[
    (File::Comp, "layers", Shape::Order),
    (File::Project, "assets", Shape::Order),
    (File::Project, "value/params", Shape::Members(&Rule::Open)),
    (File::Comp, "value/params", Shape::Members(&Rule::Open)),
    (
        File::Layer,
        "value/smartControls",
        Shape::Keyed(&["layer", "path"], &Rule::Share),
    ),
    (
        File::Layer,
        "value/fx/*/inputs",
        Shape::Members(&Rule::Share),
    ),
    (
        File::Layer,
        "value/audioFx/*/inputs",
        Shape::Members(&Rule::Share),
    ),
    // Each mod's own.
    (File::Layer, "value/ext", Shape::Members(&Rule::Open)),
    (File::Asset, "value/ext", Shape::Members(&Rule::Open)),
    // A caption's words are timed inside it.
    (File::Layer, "value/d/cues/*", Shape::One),
    (
        File::Comment,
        "value/files",
        Shape::Keyed(&["sha256", "name"], &Rule::Share),
    ),
];

/// Lists kept in the order of a time member, then of their keys. The others
/// keep both sides' inserts and moves, each after the item it follows.
const IN_TIME: &[(&str, &str)] = &[
    ("kf", "t"),
    ("cues", "start"),
    ("markers", "t"),
    ("messages", "at"),
];

/// Members that say what the object is: the others' meaning follows them.
const DISCRIMINANTS: [&str; 5] = ["type", "kind", "definition", "layerId", "pathId"];

/// The 3D layers the app itself defines; any other extension's `d.data` is
/// its own, and one value.
const OWN_DATA: &str = "powermove.3d.";

/// What a person says about an asset. The rest are facts about its file, and
/// go with it when one side relinks it.
const SAID_OF_ASSET: [&str; 7] = [
    "id",
    "name",
    "folder",
    "interpret",
    "cameraLog",
    "videoColor",
    "ext",
];

/// What a reference names.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Object {
    Layer,
    Comp,
    Asset,
    Folder,
}

/// What goes when the object a reference names is gone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Loses {
    Reference,
    /// The layer: it shows nothing else.
    Layer,
    /// Nothing: the app reads past it.
    Nothing,
}

pub struct Reference {
    pub file: File,
    pub path: &'static str,
    pub to: Object,
    /// How many trailing members of `path` are inside the value that is
    /// chosen as one (a followed path, not only its layer).
    pub inside: usize,
    pub loses: Loses,
}

const fn refer(
    file: File,
    path: &'static str,
    to: Object,
    inside: usize,
    loses: Loses,
) -> Reference {
    Reference {
        file,
        path,
        to,
        inside,
        loses,
    }
}

/// Every member that names another object. Expressions name layers too, as
/// text: [`expression_layers`].
pub const REFERENCES: &[Reference] = &[
    refer(
        File::Layer,
        "value/parent",
        Object::Layer,
        0,
        Loses::Reference,
    ),
    refer(
        File::Layer,
        "value/group",
        Object::Layer,
        0,
        Loses::Reference,
    ),
    refer(
        File::Layer,
        "value/matteSource",
        Object::Layer,
        0,
        Loses::Reference,
    ),
    refer(
        File::Layer,
        "value/transitionIn/paired",
        Object::Layer,
        0,
        Loses::Nothing,
    ),
    refer(
        File::Layer,
        "value/transitionOut/paired",
        Object::Layer,
        0,
        Loses::Nothing,
    ),
    refer(
        File::Layer,
        "value/cutFrom/layer",
        Object::Layer,
        0,
        Loses::Nothing,
    ),
    refer(
        File::Layer,
        "value/followPath/layerId",
        Object::Layer,
        1,
        Loses::Reference,
    ),
    refer(
        File::Layer,
        "value/fx/*/inputs/*/layerId",
        Object::Layer,
        1,
        Loses::Reference,
    ),
    refer(
        File::Layer,
        "value/fx/*/inputs/*/assetId",
        Object::Asset,
        1,
        Loses::Reference,
    ),
    refer(
        File::Layer,
        "value/audioFx/*/inputs/*/layerId",
        Object::Layer,
        1,
        Loses::Reference,
    ),
    refer(
        File::Layer,
        "value/smartControls/*/layer",
        Object::Layer,
        0,
        Loses::Nothing,
    ),
    refer(File::Layer, "value/d/comp", Object::Comp, 0, Loses::Layer),
    refer(File::Layer, "value/d/asset", Object::Asset, 0, Loses::Layer),
    refer(
        File::Layer,
        "value/d/data/assetId",
        Object::Asset,
        1,
        Loses::Layer,
    ),
    refer(
        File::Layer,
        "value/d/data/object/source/assetId",
        Object::Asset,
        1,
        Loses::Layer,
    ),
    refer(
        File::Layer,
        "value/d/svgSourceAsset",
        Object::Asset,
        0,
        Loses::Nothing,
    ),
    refer(
        File::Asset,
        "value/folder",
        Object::Folder,
        0,
        Loses::Nothing,
    ),
    refer(
        File::Comp,
        "value/folder",
        Object::Folder,
        0,
        Loses::Nothing,
    ),
    refer(
        File::Comment,
        "value/layer",
        Object::Layer,
        0,
        Loses::Nothing,
    ),
    refer(File::Comment, "value/comp", Object::Comp, 0, Loses::Nothing),
    refer(
        File::Project,
        "value/assetFolders/*/parent",
        Object::Folder,
        0,
        Loses::Nothing,
    ),
];

const fn envelope(fields: &'static [(&'static str, Rule)]) -> Record {
    Record {
        name: "file",
        fields,
    }
}

/// A file's own members around its `value`.
fn file_record(file: File) -> &'static Record {
    macro_rules! around {
        ($record:path) => {{
            static FIELDS: [(&str, Rule); 1] = [("value", Rule::Of(&$record))];
            static FILE: Record = envelope(&FIELDS);
            &FILE
        }};
    }
    match file {
        File::Project => around!(fields::PROJECT),
        File::Comp => around!(fields::COMP),
        File::Layer => around!(fields::LAYER),
        File::Asset => around!(fields::ASSET),
        File::Comment => around!(fields::COMMENT),
        File::MediaVersions | File::Lock => around!(fields::MEDIA_VERSIONS),
    }
}

impl Shape {
    fn of_file(file: File) -> Shape {
        Shape::Record(file_record(file))
    }

    fn of_rule(rule: &'static Rule) -> Shape {
        match rule {
            Rule::Share | Rule::Open | Rule::Mac | Rule::MacWhile(_) => Shape::One,
            Rule::Prop => Shape::Property(&fields::CHANNEL),
            Rule::OpenProp => Shape::Property(&fields::OPEN_CHANNEL),
            Rule::Of(record) => Shape::Record(record),
            Rule::Map(rule) => Shape::Members(rule),
            Rule::List { id: Some(id), of } => Shape::Keyed(std::slice::from_ref(id), of),
            Rule::List { id: None, .. } => Shape::One,
        }
    }

    /// The shape of the member or item at `path`, whose last part it is.
    fn inside(self, file: File, path: &[PathPart]) -> Shape {
        let named = WITHIN
            .iter()
            .find(|(f, p, _)| *f == file && matches(p, path));
        if let Some((_, _, shape)) = named {
            return *shape;
        }
        let name = match path.last() {
            Some(PathPart::Key(key)) => key.as_str().unwrap_or_default(),
            _ => "",
        };
        match self {
            Shape::One | Shape::Order => Shape::One,
            Shape::Property(record) | Shape::Record(record) => {
                record.rule(name).map_or(Shape::One, Shape::of_rule)
            }
            Shape::Members(rule) | Shape::Keyed(_, rule) => Shape::of_rule(rule),
            Shape::Data => match name {
                "slots" => Shape::Keyed(&["id"], &Rule::Open),
                "source" => Shape::One,
                _ => Shape::Data,
            },
        }
    }
}

// ── Paths ───────────────────────────────────────────────────────────────────

impl File {
    pub fn of(path: &str) -> Option<File> {
        let parts: Vec<&str> = path.split('/').collect();
        Some(match parts.as_slice() {
            ["project.json"] => File::Project,
            ["media-versions.json"] => File::MediaVersions,
            [lock] if crate::shared_tree::LOCKS.contains(lock) => File::Lock,
            ["comps", _, "comp.json"] => File::Comp,
            ["comps", _, "layers", _] => File::Layer,
            ["assets", _] => File::Asset,
            ["comments", _] => File::Comment,
            _ => return None,
        })
    }
}

fn name_of(id: &str) -> String {
    encode_name(&JsString::from(id))
}

pub fn comp_path(comp: &str) -> String {
    comp_file(&name_of(comp))
}

pub fn layer_path(comp: &str, layer: &str) -> String {
    layer_file(&name_of(comp), &name_of(layer))
}

pub fn asset_path(asset: &str) -> String {
    format!("assets/{}.json", name_of(asset))
}

fn comp_file(comp: &str) -> String {
    format!("comps/{comp}/comp.json")
}

fn layer_file(comp: &str, layer: &str) -> String {
    format!("comps/{comp}/layers/{layer}.json")
}

/// The file of the composition a path is in.
pub fn comp_file_of(path: &str) -> Option<String> {
    comp_of(path).map(comp_file)
}

/// The composition a path is in, as file names have it.
fn comp_of(path: &str) -> Option<&str> {
    path.strip_prefix("comps/")?.split('/').next()
}

/// The layer a layer's file holds, as file names have it.
fn layer_of(path: &str) -> Option<&str> {
    path.strip_prefix("comps/")?
        .split_once("/layers/")?
        .1
        .strip_suffix(".json")
}

fn matches(pattern: &str, path: &[PathPart]) -> bool {
    let mut parts = path.iter();
    let all = pattern.split('/').all(|want| match parts.next() {
        Some(PathPart::Key(key)) => want == "*" || key == want,
        Some(PathPart::Index(_)) => want == "*",
        None => false,
    });
    all && parts.next().is_none()
}

/// An item's key in its list.
fn key_of(keys: &[&str], item: &Value) -> Option<String> {
    let text = |v: &Value| v.as_str().filter(|s| !s.is_empty()).map(str::to_owned);
    match keys {
        [] => text(item),
        [one] => text(item.get(one)?),
        many => {
            let parts = many
                .iter()
                .map(|k| text(item.get(k)?))
                .collect::<Option<Vec<_>>>();
            parts.map(|parts| parts.join(" "))
        }
    }
}

/// Whether `key` is the one [`key_of`] gives the item in its own list.
fn names(item: &Value, key: &JsString) -> bool {
    let one = |k: &str| item.get(k).and_then(Value::as_js_string) == Some(key);
    one("i")
        || one("id")
        || item.as_js_string() == Some(key)
        || WITHIN.iter().any(|(_, _, shape)| match shape {
            Shape::Keyed(keys, _) if keys.len() > 1 => {
                key_of(keys, item).is_some_and(|k| key == k.as_str())
            }
            _ => false,
        })
}

fn step<'v>(value: &'v Value, part: &PathPart) -> Option<&'v Value> {
    match (value, part) {
        (Value::Object(m), PathPart::Key(k)) => m.get_key(k),
        (Value::Array(items), PathPart::Key(k)) => items.iter().find(|item| names(item, k)),
        (Value::Array(items), PathPart::Index(i)) => items.get(*i as usize),
        _ => None,
    }
}

fn step_mut<'v>(value: &'v mut Value, part: &PathPart) -> Option<&'v mut Value> {
    match (value, part) {
        (Value::Object(m), PathPart::Key(k)) => m.get_key_mut(k),
        (Value::Array(items), PathPart::Key(k)) => items.iter_mut().find(|item| names(item, k)),
        (Value::Array(items), PathPart::Index(i)) => items.get_mut(*i as usize),
        _ => None,
    }
}

/// The value at a [`Conflict::path`].
pub fn value_at<'v>(value: &'v Value, path: &[PathPart]) -> Option<&'v Value> {
    path.iter().try_fold(value, step)
}

/// Writes the value at a [`Conflict::path`] (`None` removes it). Nothing
/// happens where the object that would hold it isn't there.
pub fn put_at(value: &mut Value, path: &[PathPart], new: Option<Value>) {
    let Some((last, parents)) = path.split_last() else {
        if let Some(new) = new {
            *value = new;
        }
        return;
    };
    let Some(holder) = parents.iter().try_fold(value, step_mut) else {
        return;
    };
    match (holder, last) {
        (Value::Object(m), PathPart::Key(k)) => match new {
            Some(new) => {
                m.insert(k.clone(), new);
            }
            None => {
                m.remove_key(k);
            }
        },
        (Value::Array(items), PathPart::Key(k)) => {
            match (items.iter().position(|i| names(i, k)), new) {
                (Some(at), Some(new)) => items[at] = new,
                (Some(at), None) => {
                    items.remove(at);
                }
                (None, Some(new)) => items.push(new),
                (None, None) => {}
            }
        }
        _ => {}
    }
}

/// Every place `pattern` names in `value`, as conflict paths.
pub fn places(value: &Value, pattern: &str) -> Vec<Vec<PathPart>> {
    fn walk(value: &Value, parts: &[&str], path: &mut Vec<PathPart>, out: &mut Vec<Vec<PathPart>>) {
        let Some((first, rest)) = parts.split_first() else {
            out.push(path.clone());
            return;
        };
        let mut visit = |part: PathPart, child: &Value| {
            path.push(part);
            walk(child, rest, path, out);
            path.pop();
        };
        match value {
            Value::Object(m) if *first == "*" => {
                m.iter()
                    .for_each(|(k, v)| visit(PathPart::Key(k.clone()), v));
            }
            Value::Object(m) => {
                if let Some(v) = m.get(first) {
                    visit(PathPart::from(*first), v);
                }
            }
            Value::Array(items) if *first == "*" => {
                for (i, item) in items.iter().enumerate() {
                    let part = match item.get("id").and_then(Value::as_js_string) {
                        Some(id) => PathPart::Key(id.clone()),
                        None => PathPart::Index(i as f64),
                    };
                    visit(part, item);
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(
        value,
        &pattern.split('/').collect::<Vec<_>>(),
        &mut Vec::new(),
        &mut out,
    );
    out
}

/// The strings an expression quotes: what `sample("L1", …)` and
/// `motionPath("L1", …)` name layers by.
fn quoted(source: &str) -> Vec<(usize, usize)> {
    let bytes = source.as_bytes();
    let (mut out, mut i) = (Vec::new(), 0);
    while i < bytes.len() {
        if matches!(bytes[i], b'"' | b'\'' | b'`') {
            let (quote, start) = (bytes[i], i + 1);
            i = start;
            while i < bytes.len() && bytes[i] != quote {
                i += if bytes[i] == b'\\' { 2 } else { 1 };
            }
            if i < bytes.len() {
                out.push((start, i));
            }
        }
        i += 1;
    }
    out
}

/// The texts a layer's expressions quote, each with the place of its
/// expression.
pub fn expression_layers(layer: &Value) -> Vec<(Vec<PathPart>, String)> {
    fn walk(value: &Value, path: &mut Vec<PathPart>, out: &mut Vec<(Vec<PathPart>, String)>) {
        match value {
            Value::Object(m) => {
                for (key, child) in m.iter().filter(|(key, _)| *key != "kf") {
                    path.push(PathPart::Key(key.clone()));
                    match child.as_str() {
                        Some(source) if key == "expr" => {
                            let texts = quoted(source).into_iter();
                            out.extend(texts.map(|(a, b)| (path.clone(), source[a..b].to_owned())));
                        }
                        Some(_) => {}
                        None => walk(child, path, out),
                    }
                    path.pop();
                }
            }
            Value::Array(items) => {
                for item in items {
                    if let Some(id) = item.get("id").and_then(Value::as_js_string) {
                        path.push(PathPart::Key(id.clone()));
                        walk(item, path, out);
                        path.pop();
                    }
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(layer, &mut Vec::new(), &mut out);
    out
}

// ── Reading and writing ─────────────────────────────────────────────────────

/// A file of the tree; `None` when it isn't there.
pub fn read(files: &Files, path: &str) -> Result<Option<Value>, MergeError> {
    let Some(bytes) = files.get(path) else {
        return Ok(None);
    };
    match parse_bytes(bytes) {
        Ok(value @ Value::Object(_)) => Ok(Some(value)),
        _ => Err(MergeError::Malformed(path.to_owned())),
    }
}

/// Canonical JSON and one newline, as the tree is written.
pub fn write(value: &Value) -> Vec<u8> {
    let mut text = to_canonical_string(value);
    text.push('\n');
    text.into_bytes()
}

fn same(a: Option<&Value>, b: Option<&Value>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => a.identical(b),
        _ => false,
    }
}

fn text_of(value: Option<&Value>) -> String {
    value.map(to_canonical_string).unwrap_or_default()
}

/// Each part with its length before it, so no two lists of parts read alike.
fn digest<'a>(parts: impl IntoIterator<Item = &'a [u8]>) -> String {
    let mut all = Vec::new();
    for part in parts {
        all.extend_from_slice(&(part.len() as u64).to_le_bytes());
        all.extend_from_slice(part);
    }
    sha256(&all)[..12]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The same for the two sides in either order.
pub fn conflict_id(
    kind: ConflictKind,
    file: &str,
    path: &[PathPart],
    base: &str,
    sides: [&str; 2],
) -> String {
    let kind = format!("{kind:?}");
    let keys: Vec<JsString> = path.iter().map(PathPart::property_key).collect();
    let mut sides = sides;
    sides.sort_unstable();
    let parts = [kind.as_bytes(), file.as_bytes()].into_iter();
    let parts = parts.chain(keys.iter().map(JsString::as_bytes));
    digest(parts.chain([
        &b""[..],
        base.as_bytes(),
        sides[0].as_bytes(),
        sides[1].as_bytes(),
    ]))
}

fn under<'f>(files: &'f Files, dir: &str) -> impl Iterator<Item = (&'f String, &'f Vec<u8>)> {
    let dir = dir.to_owned();
    files
        .range(dir.clone()..)
        .take_while(move |(path, _)| path.starts_with(&dir))
}

/// Which compositions each layer is in: usually one.
fn layers_in(files: &Files) -> HashMap<&str, Vec<&str>> {
    let mut out: HashMap<&str, Vec<&str>> = HashMap::new();
    for (path, _) in under(files, "comps/") {
        if let (Some(layer), Some(comp)) = (layer_of(path), comp_of(path)) {
            out.entry(layer).or_default().push(comp);
        }
    }
    out
}

fn comps_in(files: &Files) -> BTreeSet<&str> {
    under(files, "comps/")
        .filter(|(path, _)| path.ends_with("/comp.json"))
        .filter_map(|(path, _)| comp_of(path))
        .collect()
}

/// Everything in a composition, to tell versions of it apart.
fn comp_digest(files: &Files, comp: &str) -> String {
    let dir = format!("comps/{comp}/");
    digest(under(files, &dir).flat_map(|(path, bytes)| [path.as_bytes(), bytes.as_slice()]))
}

// ── The merge ───────────────────────────────────────────────────────────────

/// Merges `theirs` into `ours`. `choices` are answers to conflicts an
/// earlier run of the same three trees gave; an answered conflict isn't
/// listed again.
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
    let [ours, theirs] = align(base, ours, theirs)?;
    fields(base, &ours, &theirs, choices)
}

/// Both sides with one id for what they both made, and different ids for
/// what is different.
pub fn align<'f>(
    base: &Files,
    ours: &'f Files,
    theirs: &'f Files,
) -> Result<[Cow<'f, Files>; 2], MergeError> {
    let theirs = separate(base, ours, theirs)?;
    same::unite(base, [Cow::Borrowed(ours), theirs])
}

/// [`merge`], of sides that are [aligned](align).
pub fn fields(
    base: &Files,
    ours: &Files,
    theirs: &Files,
    choices: &BTreeMap<String, Choice>,
) -> Result<Merged, MergeError> {
    let mut run = Run {
        base,
        ours,
        theirs,
        choices,
        out: Files::new(),
        conflicts: Vec::new(),
        restack: BTreeSet::new(),
        asked: BTreeSet::new(),
    };
    let fates = run.comps()?;
    run.layers(&fates)?;
    run.files(&fates)?;
    let mut merged = Merged {
        files: run.out,
        conflicts: run.conflicts,
    };
    versions([ours, theirs, base], &mut merged.files)?;
    name(base, ours, theirs, &mut merged.conflicts)?;
    Ok(merged)
}

/// Names the composition and the object of each conflict, as ours has them.
pub fn name(
    base: &Files,
    ours: &Files,
    theirs: &Files,
    conflicts: &mut [Conflict],
) -> Result<(), MergeError> {
    let mut known: HashMap<String, Option<String>> = HashMap::new();
    let mut of = |path: String| -> Result<Option<String>, MergeError> {
        if let Some(name) = known.get(&path) {
            return Ok(name.clone());
        }
        let mut name = None;
        for files in [ours, theirs, base] {
            if let Some(file) = read(files, &path)? {
                let known = file
                    .get("value")
                    .and_then(|v| v.get("name")?.as_js_string());
                name = known.map(JsString::to_string_lossy);
                break;
            }
        }
        known.insert(path, name.clone());
        Ok(name)
    };
    for conflict in conflicts {
        conflict.composition = comp_file_of(&conflict.file)
            .map(&mut of)
            .transpose()?
            .flatten();
        conflict.object = of(conflict.file.clone())?;
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Side {
    Ours,
    Theirs,
}

/// What becomes of a composition one side deleted.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Fate {
    Gone,
    /// It stays as this side has it.
    Whole(Side),
}

struct Run<'a> {
    base: &'a Files,
    ours: &'a Files,
    theirs: &'a Files,
    choices: &'a BTreeMap<String, Choice>,
    out: Files,
    conflicts: Vec<Conflict>,
    /// Compositions whose layer list may not match the layers kept.
    restack: BTreeSet<String>,
    /// The layers and assets that are where they are, or there at all, by a
    /// person's answer, as file names have them.
    asked: BTreeSet<String>,
}

impl<'a> Run<'a> {
    fn side(&self, side: Side) -> &'a Files {
        match side {
            Side::Ours => self.ours,
            Side::Theirs => self.theirs,
        }
    }

    /// One side or the other, by the answer there is; ours, and a conflict,
    /// without one.
    fn decide(
        &mut self,
        kind: ConflictKind,
        file: String,
        texts: [&str; 3],
        values: [Option<Value>; 3],
    ) -> Side {
        let id = conflict_id(kind, &file, &[], texts[0], [texts[1], texts[2]]);
        let [base, ours, theirs] = values;
        match self.choices.get(&id) {
            Some(Choice::Theirs) => return Side::Theirs,
            Some(Choice::Value(value)) if same(Some(value), theirs.as_ref()) => {
                return Side::Theirs;
            }
            Some(_) => return Side::Ours,
            None => {}
        }
        self.conflicts.push(Conflict {
            id,
            kind,
            file,
            path: Vec::new(),
            base,
            ours,
            theirs,
            composition: None,
            object: None,
            property: None,
            said: [None, None],
            chosen: None,
        });
        Side::Ours
    }

    /// The compositions one side deleted, which stay or go as one.
    fn comps(&mut self) -> Result<HashMap<&'a str, Fate>, MergeError> {
        let mut fates = HashMap::new();
        for comp in comps_in(self.base) {
            let path = comp_file(comp);
            let keeper = match (
                self.ours.contains_key(&path),
                self.theirs.contains_key(&path),
            ) {
                (true, false) => Side::Ours,
                (false, true) => Side::Theirs,
                (true, true) => continue,
                (false, false) => {
                    fates.insert(comp, Fate::Gone);
                    continue;
                }
            };
            let deleter = if keeper == Side::Ours {
                Side::Theirs
            } else {
                Side::Ours
            };
            let (kept, moved) = (self.side(keeper), layers_in(self.side(deleter)));
            if !self.edited(comp, kept, &moved)? {
                fates.insert(comp, Fate::Gone);
                continue;
            }
            let digests = [self.base, self.ours, self.theirs].map(|f| comp_digest(f, comp));
            let values = [
                read(self.base, &path)?,
                read(self.ours, &path)?,
                read(self.theirs, &path)?,
            ];
            let holds = self.decide(
                ConflictKind::Deleted,
                path,
                digests.each_ref().map(String::as_str),
                values,
            );
            fates.insert(
                comp,
                if holds == keeper {
                    Fate::Whole(keeper)
                } else {
                    Fate::Gone
                },
            );
        }
        self.keep_one(&mut fates);
        Ok(fates)
    }

    /// A project has a composition: when each side deleted the ones the
    /// other kept, one side's stay.
    fn keep_one(&mut self, fates: &mut HashMap<&'a str, Fate>) {
        let (ours, theirs) = (comps_in(self.ours), comps_in(self.theirs));
        if ours
            .union(&theirs)
            .any(|c| fates.get(c) != Some(&Fate::Gone))
        {
            return;
        }
        let base = comps_in(self.base);
        let list = |comps: &BTreeSet<&str>| comps.iter().copied().collect::<Vec<_>>().join(" ");
        let texts = [&base, &ours, &theirs].map(list);
        let values = [&base, &ours, &theirs].map(|comps| {
            Some(Value::Array(
                comps.iter().copied().map(Value::from).collect(),
            ))
        });
        let holds = self.decide(
            ConflictKind::Invalid,
            "project.json".to_owned(),
            texts.each_ref().map(String::as_str),
            values,
        );
        for comp in if holds == Side::Ours { ours } else { theirs } {
            fates.insert(comp, Fate::Whole(holds));
        }
    }

    /// Whether `kept` changed a composition, leaving out layers the other
    /// side, which deleted it, has elsewhere: those merge there.
    fn edited(
        &self,
        comp: &str,
        kept: &Files,
        moved: &HashMap<&str, Vec<&str>>,
    ) -> Result<bool, MergeError> {
        let dir = format!("comps/{comp}/");
        let elsewhere = |layer: &str| {
            moved.contains_key(layer) && self.base.contains_key(&layer_file(comp, layer))
        };
        let mut files = under(self.base, &dir)
            .chain(under(kept, &dir))
            .map(|(path, _)| path);
        if files.any(|path| {
            layer_of(path).is_some_and(|l| !elsewhere(l)) && self.base.get(path) != kept.get(path)
        }) {
            return Ok(true);
        }
        let path = comp_file(comp);
        if self.base.get(&path) == kept.get(&path) {
            return Ok(false);
        }
        let without = |files: &Files| -> Result<Option<Value>, MergeError> {
            let mut file = read(files, &path)?;
            if let Some(layers) = file.as_mut().and_then(|f| order_of(f, "layers")) {
                layers.retain(|l| l.as_js_string().is_none_or(|l| !elsewhere(&encode_name(l))));
            }
            Ok(file)
        };
        Ok(!same(without(self.base)?.as_ref(), without(kept)?.as_ref()))
    }

    /// Every layer, wherever each side has it: a layer moved into another
    /// composition is still that layer.
    fn layers(&mut self, fates: &HashMap<&'a str, Fate>) -> Result<(), MergeError> {
        let (b, o, t) = (
            layers_in(self.base),
            layers_in(self.ours),
            layers_in(self.theirs),
        );
        let ids: BTreeSet<&str> = b.keys().chain(o.keys()).chain(t.keys()).copied().collect();
        let none: Vec<&str> = Vec::new();
        for id in ids {
            let [b, o, t] = [&b, &o, &t].map(|m| m.get(id).unwrap_or(&none));
            if b.len() <= 1 && o.len() <= 1 && t.len() <= 1 {
                self.layer(id, [b, o, t].map(|l| l.first().copied()), fates)?;
                continue;
            }
            // An old project can hold one id in several compositions.
            let comps: BTreeSet<&str> = b.iter().chain(o).chain(t).copied().collect();
            for comp in comps {
                self.layer(
                    id,
                    [b, o, t].map(|l| l.iter().copied().find(|c| *c == comp)),
                    fates,
                )?;
            }
        }
        Ok(())
    }

    /// One layer, and the composition each version has it in.
    fn layer(
        &mut self,
        id: &str,
        comps: [Option<&'a str>; 3],
        fates: &HashMap<&'a str, Fate>,
    ) -> Result<(), MergeError> {
        let [base, ours, theirs] = comps;
        // It goes, or stays, with its composition.
        for (comp, other, side) in [(ours, theirs, Side::Ours), (theirs, ours, Side::Theirs)] {
            if let (Some(comp), None) = (comp, other)
                && let Some(fate) = fates.get(comp)
            {
                if *fate == Fate::Whole(side) {
                    let path = layer_file(comp, id);
                    self.out
                        .insert(path.clone(), self.side(side)[&path].clone());
                }
                return Ok(());
            }
        }
        let [pb, po, pt] = comps.map(|comp| comp.map(|c| layer_file(c, id)));
        let bytes = |files: &'a Files, path: &Option<String>| files.get(path.as_ref()?);
        let (vb, vo, vt) = (
            bytes(self.base, &pb),
            bytes(self.ours, &po),
            bytes(self.theirs, &pt),
        );
        let parsed = || -> Result<[Option<Value>; 3], MergeError> {
            let read = |files, path: &Option<String>| match path {
                Some(path) => read(files, path),
                None => Ok(None),
            };
            Ok([
                read(self.base, &pb)?,
                read(self.ours, &po)?,
                read(self.theirs, &pt)?,
            ])
        };

        let (Some(vo), Some(vt)) = (vo, vt) else {
            let Some(kept) = vo.or(vt) else { return Ok(()) };
            let place = po.clone().or_else(|| pt.clone()).expect("one side has it");
            if vb.is_none() {
                self.out.insert(place, kept.clone());
            } else if vb != Some(kept) || pb.as_ref() != Some(&place) {
                let [b, o, t] = parsed()?;
                let file = pb.clone().expect("it was in the base");
                let mut values = Values::new(self.choices, &file, None);
                let merged =
                    values.clash(ConflictKind::Deleted, [b.as_ref(), o.as_ref(), t.as_ref()]);
                self.conflicts.append(&mut values.conflicts);
                self.asked.insert(id.to_owned());
                self.restack
                    .extend(comps.into_iter().flatten().map(str::to_owned));
                if let Some(value) = merged {
                    self.out.insert(place, write(&value));
                }
            }
            return Ok(());
        };

        // Conflicts say where it was, wherever each side moved it.
        let named = pb
            .as_ref()
            .or(po.as_ref().min(pt.as_ref()))
            .cloned()
            .expect("a side has it");
        let comp = if ours == theirs || theirs == base {
            ours
        } else if ours == base {
            theirs
        } else {
            self.asked.insert(id.to_owned());
            let texts = comps.map(Option::unwrap_or_default);
            match self.decide(
                ConflictKind::Moved,
                named.clone(),
                texts,
                comps.map(|c| c.map(Value::from)),
            ) {
                Side::Ours => ours,
                Side::Theirs => theirs,
            }
        };
        let stays = |c: &Option<&str>| c.is_some_and(|c| fates.get(c) != Some(&Fate::Gone));
        let Some(comp) = [comp, ours, theirs].into_iter().find(stays).flatten() else {
            return Ok(());
        };
        if ours != theirs {
            self.restack
                .extend(comps.into_iter().flatten().map(str::to_owned));
        }
        let path = layer_file(comp, id);
        let merged = if vo == vt || Some(vt) == vb {
            vo.clone()
        } else if Some(vo) == vb {
            vt.clone()
        } else {
            let [b, o, t] = parsed()?;
            let mut values = Values::new(self.choices, &named, None);
            let value = values.value(
                Shape::of_file(File::Layer),
                [b.as_ref(), o.as_ref(), t.as_ref()],
            );
            self.conflicts.append(&mut values.conflicts);
            write(&value.expect("both sides have it"))
        };
        self.out.insert(path, merged);
        Ok(())
    }

    /// Everything else. The project, which orders the assets, goes last.
    fn files(&mut self, fates: &HashMap<&'a str, Fate>) -> Result<(), MergeError> {
        let (base, ours, theirs) = (self.base, self.ours, self.theirs);
        let paths: BTreeSet<&String> = base
            .keys()
            .chain(ours.keys())
            .chain(theirs.keys())
            .collect();
        let mut files = Vec::new();
        for path in paths {
            match File::of(path).ok_or_else(|| MergeError::Malformed(path.clone()))? {
                File::Layer | File::MediaVersions => {}
                file => files.push((file == File::Project, path, file)),
            }
        }
        files.sort_by_key(|(last, ..)| *last);
        for (_, path, file) in files {
            if let Some(fate) = comp_of(path).and_then(|comp| fates.get(comp)) {
                if let Fate::Whole(side) = fate {
                    self.out
                        .insert(path.clone(), self.side(*side)[path].clone());
                    self.restack(file, path)?;
                }
                continue;
            }
            let (b, o, t) = (base.get(path), ours.get(path), theirs.get(path));
            let bytes = if o == t || t == b || (file == File::Lock && o != b) {
                o.cloned()
            } else if o == b {
                t.cloned()
            } else {
                let sides = [read(base, path)?, read(ours, path)?, read(theirs, path)?];
                if file == File::Asset && (o.is_none() || t.is_none()) {
                    let name = &path["assets/".len()..path.len() - ".json".len()];
                    self.asked.insert(name.to_owned());
                }
                let kept = Some((&self.out, &self.asked));
                let mut values = Values::new(self.choices, path, kept);
                let sides = sides.each_ref().map(Option::as_ref);
                let value = match file {
                    File::Asset => values.asset(sides),
                    _ => values.value(Shape::of_file(file), sides),
                };
                let mut found = values.conflicts;
                self.conflicts.append(&mut found);
                value.as_ref().map(write)
            };
            if let Some(bytes) = bytes {
                self.out.insert(path.clone(), bytes);
                self.restack(file, path)?;
            }
        }
        Ok(())
    }

    fn restack(&mut self, file: File, path: &str) -> Result<(), MergeError> {
        let stale = match file {
            File::Project => true,
            File::Comp => comp_of(path).is_some_and(|c| self.restack.contains(c)),
            _ => false,
        };
        if stale {
            list_kept([self.ours, self.theirs, self.base], &mut self.out, path)
        } else {
            Ok(())
        }
    }
}

/// Makes an ordering file of `out` (a composition's, or the project's) name
/// exactly the files there are: one that came back goes where the side that
/// kept it has it.
pub fn list_kept(sides: [&Files; 3], out: &mut Files, path: &str) -> Result<(), MergeError> {
    let list = if comp_of(path).is_some() {
        "layers"
    } else {
        "assets"
    };
    let mut value = read(out, path)?.expect("just written");
    let Some(items) = order_of(&mut value, list) else {
        return Err(MergeError::Malformed(path.to_owned()));
    };
    let kept = ordered_files(out, path);
    let before = items.len();
    items.retain(|i| {
        i.as_js_string()
            .is_some_and(|i| kept.contains(&encode_name(i)))
    });
    let listed: HashSet<String> = items
        .iter()
        .filter_map(Value::as_js_string)
        .map(encode_name)
        .collect();
    if items.len() == before && listed.len() == kept.len() {
        return Ok(());
    }
    // Back where the side that kept it had it.
    for name in kept.difference(&listed.into_iter().collect()) {
        let object = path.replace("comp.json", &format!("layers/{name}.json"));
        let object = if object == path {
            format!("assets/{name}.json")
        } else {
            object
        };
        let id = read(out, &object)?.and_then(|o| o.get("id").cloned());
        let id = id.ok_or(MergeError::Malformed(object))?;
        let mut at = items.len();
        for files in sides {
            let Some(mut file) = read(files, path)? else {
                continue;
            };
            let order = order_of(&mut file, list)
                .map(std::mem::take)
                .unwrap_or_default();
            if let Some(place) = order.iter().position(|i| *i == id) {
                let mut before = order[..place].iter().rev();
                at = before
                    .find_map(|b| items.iter().position(|i| i == b))
                    .map_or(0, |i| i + 1);
                break;
            }
        }
        items.insert(at, id);
    }
    out.insert(path.to_owned(), write(&value));
    Ok(())
}

/// The originals the kept assets are made of, from whichever side has their
/// records: which are in use follows from the assets.
pub fn versions([ours, theirs, base]: [&Files; 3], out: &mut Files) -> Result<(), MergeError> {
    const PATH: &str = "media-versions.json";
    let mut records = Vec::new();
    for files in [ours, theirs, base] {
        records.extend(read(files, PATH)?);
    }
    if !ours.contains_key(PATH) && !theirs.contains_key(PATH) {
        return Ok(());
    }
    // Ours first would depend on whose is whose.
    records.sort_by_cached_key(to_canonical_string);
    let mut assets = Map::new();
    for (path, _) in under(out, "assets/") {
        let mut file = read(out, path)?.expect("listed");
        if let Some(file) = file.as_object_mut()
            && let (Some(Value::String(id)), Some(asset)) =
                (file.remove("id"), file.remove("value"))
        {
            assets.insert(id, asset);
        }
    }
    let used: Vec<_> = records
        .iter()
        .filter_map(|file| file.get("value"))
        .map(|versions| (versions, used_versions(versions, &assets)))
        .collect();
    let mut merged = records[0].clone();
    let Some(value) = merged
        .as_object_mut()
        .and_then(|m| m.get_mut("value")?.as_object_mut())
    else {
        return Err(MergeError::Malformed(PATH.to_owned()));
    };
    for part in ["originals", "baselines"] {
        let mut kept = Map::new();
        for (versions, used) in &used {
            let of = versions.get(part).and_then(Value::as_object);
            for (id, record) in of.into_iter().flat_map(Map::iter) {
                let using = if part == "originals" {
                    &used.originals
                } else {
                    &used.baselines
                };
                if using.contains(id) && kept.get_key(id).is_none() {
                    kept.insert(id.clone(), record.clone());
                }
            }
        }
        if value.contains_key(part) || !kept.is_empty() {
            value.insert(part, Value::Object(kept));
        }
    }
    out.insert(PATH.to_owned(), write(&merged));
    Ok(())
}

/// The ordered ids of a project's or a composition's file.
fn order_of<'v>(file: &'v mut Value, list: &str) -> Option<&'v mut Vec<Value>> {
    file.as_object_mut()?.get_mut(list)?.as_array_mut()
}

/// The names of the files `path` orders.
fn ordered_files(files: &Files, path: &str) -> BTreeSet<String> {
    let dir = match comp_of(path) {
        Some(comp) => format!("comps/{comp}/layers/"),
        None => "assets/".to_owned(),
    };
    under(files, &dir)
        .filter_map(|(path, _)| path[dir.len()..].strip_suffix(".json").map(str::to_owned))
        .collect()
}
