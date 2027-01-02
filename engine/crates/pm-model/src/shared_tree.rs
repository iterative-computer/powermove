//! The form of a project that is shared: one small file per object.
//!
//! ```text
//! project.json                     root settings, folders, asset order
//! comps/<compId>/comp.json         composition fields and ordered layer ids
//! comps/<compId>/layers/<id>.json  one layer
//! assets/<assetId>.json            asset record and what its bytes are
//! comments/<threadId>.json         one viewer comment thread
//! media-versions.json              originals in current use
//! ```
//!
//! [`split`] takes a project apart and [`join`] puts it together again.
//! Nothing in the tree depends on which composition is open. What may leave
//! this Mac is decided by one table ([`fields`]); the rest comes back as
//! [`Split::local`].
//!
//! Every file is one line of canonical JSON, `{"format", "id", "kind", …,
//! "value"}`, where `value` is the document's own record. `kind` says what a
//! file holds without looking at its path, and `format` is [`FORMAT`].
//!
//! # Image sequences
//!
//! A sequence read in place keeps, as its original, a small file that names
//! its folder. That file never travels: `assets/<id>.json` carries a
//! [`Sequence`] instead, and the original's record stays in `local`. A Mac that
//! has the frames writes its own such file and admits it under the asset's
//! `originalVersion`, which every Mac shares.

pub mod fields;
mod ids;
mod names;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt;
use std::rc::Rc;

use crate::canonical::{canonical_project, project_of};
use crate::json::write::{Sink, push_quoted, write_canonical};
use crate::json::{JsString, Map, Value, parse_bytes, to_canonical_string};
use crate::parallel;
use fields::{Record, Rule};

pub use ids::{assign_ids, claim_comments};
pub use names::encode as encode_name;

/// Path in the tree -> bytes. JSON files are canonical JSON and one newline.
pub type Files = BTreeMap<String, Vec<u8>>;

/// The one format number a project's files carry. An app that knows a lower
/// one still opens its own `.pmv`, and neither pushes nor pulls.
pub const FORMAT: u32 = 1;

/// Files a push adds that belong to others; [`join`] leaves them alone.
pub const LOCKS: [&str; 2] = ["extensions.lock", "fonts.lock"];

pub const PROJECT: &str = "project.json";
const VERSIONS: &str = "media-versions.json";
const VERSIONS_FIELD: &str = "nativeMediaVersions";

/// A project taken apart.
#[derive(Clone, Debug, PartialEq)]
pub struct Split {
    pub files: Files,
    /// What stays on this Mac, in the shape [`join`] puts back:
    /// `{ "values": [{ "at": [step…], "value", "with"? }] }`. A step is a
    /// member's name, a position in a list, or `{ "<key>": id }` for a record
    /// in one. `with` holds what the record it belongs to said beside it.
    pub local: Value,
    /// Fields the table doesn't know, named for the push sheet.
    pub unknown: Vec<String>,
}

/// Why a project can't be shared, or a tree can't be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TreeError {
    /// Written by a newer version of the app.
    Newer(u32),
    /// A name no version of the app writes.
    Name(String),
    /// A file that doesn't hold what its place says.
    Malformed { file: String, why: &'static str },
    /// The document isn't a project the app can take apart.
    Project(&'static str),
}

impl fmt::Display for TreeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TreeError::Newer(_) => {
                f.write_str("This project was saved by a newer version of Powermove.")
            }
            TreeError::Name(name) => {
                write!(f, "The shared project has a file it shouldn't: {name}")
            }
            TreeError::Malformed { file, why } => write!(f, "{file} can't be read: {why}"),
            TreeError::Project(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for TreeError {}

fn malformed(file: &str, why: &'static str) -> TreeError {
    TreeError::Malformed {
        file: file.to_owned(),
        why,
    }
}

/// The bytes behind an asset.
#[derive(Clone, Debug, PartialEq)]
pub enum Media {
    Bytes { sha256: String, length: u64 },
    Sequence(Sequence),
}

/// An image sequence without the folder it is in.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sequence {
    /// File names are `prefix`, the number padded to `padding` digits (0:
    /// not padded), and `suffix`.
    pub prefix: String,
    pub suffix: String,
    pub padding: u32,
    pub first: i64,
    pub last: i64,
    /// Frames per second, `[num, den]`.
    pub rate: [u32; 2],
    /// Each numbered file there is: its number and bytes. A number between
    /// `first` and `last` that isn't here is a missing frame.
    pub frames: Vec<(i64, String, u64)>,
}

/// What the document doesn't say about the bytes it names.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Facts {
    /// The id the others know the project by ([`id`]), where the document has
    /// this Mac's own.
    pub id: Option<String>,
    /// By asset id. The document's own record of an original is used where
    /// it has one, so only what it lacks need be here.
    pub assets: BTreeMap<String, Media>,
    /// By asset id: the SHA-256 and length of the small copy of what the
    /// asset is made of now. Only the caller knows them: what a pulled tree
    /// says ([`proxies`]) is handed back here, or the next one lacks it.
    pub proxies: BTreeMap<String, (String, u64)>,
    /// By the path a comment's file is kept at: its SHA-256 and length.
    pub comment_files: BTreeMap<String, (String, u64)>,
    /// By the id of a comment's message that only says a person wrote it at
    /// this Mac: their name.
    pub comment_names: BTreeMap<String, String>,
}

/// Takes a project apart. `project` is a saved document or the project in it,
/// in either of its forms.
pub fn split(project: &Value) -> Result<Split, TreeError> {
    split_with(project, &Facts::default())
}

/// An open project as its versions hold it: `known` has what the document
/// doesn't: its id there, the hashes of the originals it links to, their
/// small copies, the hashes of its comments' files, and who wrote them.
pub fn split_known(project: &Value, known: &Files) -> Result<Split, TreeError> {
    let facts = Facts {
        id: known.get(PROJECT).and_then(|project| id(project)),
        assets: media(known)?,
        proxies: proxies(known)?,
        comment_files: comment_files(project, known),
        comment_names: comment_names(project, known),
    };
    split_with(project, &facts)
}

/// [`split`], with the hashes of bytes the document only links to.
pub fn split_with(project: &Value, facts: &Facts) -> Result<Split, TreeError> {
    let owned;
    let mut project = project_of(project);
    if !is_canonical(project) {
        owned = canonical_project(project.clone());
        project = &owned;
    }
    let named;
    if ids::needs_file_ids(project) {
        let mut copy = project.clone();
        ids::assign_file_ids(&mut copy);
        named = copy;
        project = &named;
    }
    split_canonical(project, facts)
}

/// Whether the open composition is already among the others.
fn is_canonical(project: &Value) -> bool {
    project.get("layers").is_none()
        && match (project.get("compId"), project.get("comps")) {
            (Some(Value::String(id)), Some(Value::Object(comps))) => comps.get_key(id).is_some(),
            _ => false,
        }
}

fn split_canonical(project: &Value, facts: &Facts) -> Result<Split, TreeError> {
    let root = project
        .as_object()
        .ok_or(TreeError::Project("This isn't a project."))?;
    let comps = root
        .get("comps")
        .and_then(Value::as_object)
        .ok_or(TreeError::Project("The project has no compositions."))?;
    let empty = Map::new();
    let map = |key: &str| root.get(key).and_then(Value::as_object).unwrap_or(&empty);
    let assets = map("assets");

    let mut jobs = vec![Job::Project];
    for (comp_id, comp) in comps {
        let comp = comp
            .as_object()
            .ok_or(TreeError::Project("A composition isn't readable."))?;
        jobs.push(Job::Comp(comp_id, comp));
        for layer in layers(comp) {
            let id = layer
                .get("id")
                .and_then(Value::as_js_string)
                .ok_or(TreeError::Project("A layer isn't readable."))?;
            jobs.push(Job::Layer(comp_id, id, layer));
        }
    }
    let versions = root
        .get(VERSIONS_FIELD)
        .and_then(|v| Versions::of(v, assets));
    if let Some(versions) = &versions {
        jobs.push(Job::Versions(versions));
    }
    jobs.extend(assets.iter().map(|(id, asset)| Job::Asset(id, asset)));
    for thread in threads(root) {
        let id = thread
            .get("id")
            .and_then(Value::as_js_string)
            .ok_or(TreeError::Project("A comment isn't readable."))?;
        jobs.push(Job::Comment(id, thread));
    }

    let context = Context {
        root,
        versions: versions.as_ref(),
        facts,
    };
    let mut out = Split {
        files: Files::new(),
        local: Value::Null,
        unknown: Vec::new(),
    };
    let mut values = Vec::new();
    for done in parallel::map(jobs.len(), |i| jobs[i].write(&context)) {
        out.files.insert(done.path, done.bytes);
        values.extend(done.local);
        out.unknown.extend(done.unknown);
    }
    out.unknown.sort();
    out.unknown.dedup();
    out.local = object([("values", Value::Array(values))]);
    Ok(out)
}

fn layers(comp: &Map) -> &[Value] {
    comp.get("layers")
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

fn threads(root: &Map) -> &[Value] {
    root.get("comments")
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

fn object<const N: usize>(members: [(&str, Value); N]) -> Value {
    Value::Object(members.into_iter().map(|(k, v)| (k.into(), v)).collect())
}

struct Context<'a> {
    root: &'a Map,
    versions: Option<&'a Versions>,
    facts: &'a Facts,
}

/// One file to write.
enum Job<'a> {
    Project,
    Comp(&'a JsString, &'a Map),
    Layer(&'a JsString, &'a JsString, &'a Value),
    Asset(&'a JsString, &'a Value),
    Comment(&'a JsString, &'a Value),
    Versions(&'a Versions),
}

struct Done {
    path: String,
    bytes: Vec<u8>,
    local: Vec<Value>,
    unknown: Vec<String>,
}

/// Root members that are files of their own, or that a list replaces.
const APART: [&str; 5] = [
    "comps",
    "assets",
    "comments",
    VERSIONS_FIELD,
    crate::asset_order::FIELD,
];

impl Job<'_> {
    fn write(&self, context: &Context<'_>) -> Done {
        let key = |k: &str| object_step(&JsString::from(k));
        match self {
            Job::Project => {
                let order: Vec<&JsString> = crate::asset_order::ordered(context.root);
                let head = [("assets", ids_json(order.into_iter()))];
                let mut root = context.root;
                let shared;
                if let Some(id) = &context.facts.id {
                    let apart = |key: &str| APART.contains(&key);
                    let kept = root
                        .iter()
                        .filter(|(key, _)| !key.as_str().is_some_and(apart));
                    let mut all: Map = kept
                        .map(|(key, value)| (key.clone(), value.clone()))
                        .collect();
                    all.insert("id", Value::from(id.as_str()));
                    shared = all;
                    root = &shared;
                }
                write_file(
                    PROJECT.to_owned(),
                    &head,
                    "project",
                    None,
                    Source::Object(root, &APART),
                    &fields::PROJECT,
                    &[],
                )
            }
            Job::Comp(id, comp) => {
                let order = layers(comp)
                    .iter()
                    .filter_map(|l| l.get("id")?.as_js_string());
                write_file(
                    format!("comps/{}/comp.json", names::encode(id)),
                    &[],
                    "comp",
                    Some(id),
                    // Its id is the file's: the open one's record has none.
                    Source::Object(comp, &["id", "layers"]),
                    &fields::COMP,
                    &[key("comps"), object_step(id)],
                )
                .with_member("layers", &ids_json(order))
            }
            Job::Layer(comp, id, layer) => write_file(
                format!(
                    "comps/{}/layers/{}.json",
                    names::encode(comp),
                    names::encode(id)
                ),
                &[],
                "layer",
                Some(id),
                Source::Value(layer),
                &fields::LAYER,
                &[
                    key("comps"),
                    object_step(comp),
                    key("layers"),
                    record_step("id", id),
                ],
            ),
            Job::Asset(id, asset) => {
                let media = context.media(id, asset);
                let named = with_shared_version(asset);
                let done = write_file(
                    format!("assets/{}.json", names::encode(id)),
                    &[],
                    "asset",
                    Some(id),
                    Source::Value(named.as_ref().unwrap_or(asset)),
                    &fields::ASSET,
                    &[key("assets"), object_step(id)],
                );
                let Some(media) = media else { return done };
                let done = done.with_member("media", &to_canonical_string(&media.to_value()));
                match id.as_str().and_then(|id| context.facts.proxies.get(id)) {
                    Some((sha256, length)) => {
                        done.with_member("proxy", &to_canonical_string(&stored(sha256, *length)))
                    }
                    None => done,
                }
            }
            Job::Comment(id, thread) => {
                let signed = context.signed(thread);
                let thread = signed.as_ref().unwrap_or(thread);
                let hashed = context.hashed(thread);
                write_file(
                    comment_path(id),
                    &[],
                    "comment",
                    Some(id),
                    Source::Value(hashed.as_ref().unwrap_or(thread)),
                    &fields::COMMENT,
                    &[key("comments"), record_step("id", id)],
                )
            }
            Job::Versions(versions) => {
                let mut done = write_file(
                    VERSIONS.to_owned(),
                    &[],
                    "mediaVersions",
                    None,
                    Source::Value(&versions.shared),
                    &fields::MEDIA_VERSIONS,
                    &[key(VERSIONS_FIELD)],
                );
                done.local.extend(versions.kept.iter().map(|(at, value)| {
                    let at = std::iter::once(key(VERSIONS_FIELD)).chain(at.iter().map(object_step));
                    entry(at.collect(), value.clone(), None)
                }));
                done
            }
        }
    }
}

fn ids_json<'a>(ids: impl Iterator<Item = &'a JsString>) -> String {
    let mut out = String::from("[");
    for (i, id) in ids.enumerate() {
        if i > 0 {
            out.push(',');
        }
        push_quoted(id, &mut out);
    }
    out.push(']');
    out
}

impl Done {
    /// Adds a member that sorts after all there are and before `value`.
    fn with_member(mut self, name: &str, json: &str) -> Done {
        let at = self
            .bytes
            .windows(9)
            .position(|w| w == b",\"value\":")
            .expect("every file has a value");
        let member = format!(",\"{name}\":{json}");
        self.bytes.splice(at..at, member.into_bytes());
        self
    }
}

enum Source<'a> {
    Value(&'a Value),
    /// An object without some of its members.
    Object(&'a Map, &'a [&'a str]),
}

fn write_file(
    path: String,
    head: &[(&str, String)],
    kind: &str,
    id: Option<&JsString>,
    source: Source<'_>,
    record: &'static Record,
    base: &[Value],
) -> Done {
    let mut sort = Sort::default();
    let mut out = String::from("{");
    for (name, json) in head {
        out.push_str(&format!("\"{name}\":{json},"));
    }
    out.push_str(&format!("\"format\":{FORMAT},"));
    if let Some(id) = id {
        out.push_str("\"id\":");
        push_quoted(id, &mut out);
        out.push(',');
    }
    out.push_str(&format!("\"kind\":\"{kind}\",\"value\":"));
    match source {
        Source::Value(value) => {
            sort.record(value, record);
            write_without(value, &sort.cuts, 0, &mut out);
        }
        Source::Object(map, apart) => {
            sort.members(map, record, apart);
            write_members(map, apart, &sort.cuts, 0, &mut out);
        }
    }
    out.push_str("}\n");
    let mut unknown = Vec::new();
    let local = sort
        .cuts
        .into_iter()
        .map(|cut| {
            unknown.extend(cut.unknown);
            let at = base
                .iter()
                .cloned()
                .chain(cut.at.iter().map(Step::to_value));
            let with = (!cut.with.is_empty()).then(|| {
                Value::Object(
                    cut.with
                        .into_iter()
                        .map(|(k, v)| (k.clone(), v.cloned().unwrap_or(Value::Null)))
                        .collect(),
                )
            });
            entry(at.collect(), cut.value.clone(), with)
        })
        .collect();
    Done {
        path,
        bytes: out.into_bytes(),
        local,
        unknown,
    }
}

fn entry(at: Vec<Value>, value: Value, with: Option<Value>) -> Value {
    let mut out = Map::new();
    out.insert("at", Value::Array(at));
    out.insert("value", value);
    if let Some(with) = with {
        out.insert("with", with);
    }
    Value::Object(out)
}

fn object_step(key: &JsString) -> Value {
    Value::String(key.clone())
}

fn record_step(key: &str, id: &JsString) -> Value {
    object([(key, Value::String(id.clone()))])
}

// ── what may leave ──────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug)]
enum Step<'a> {
    Key(&'a JsString),
    Item {
        index: usize,
        id: Option<(&'static str, &'a JsString)>,
    },
}

impl Step<'_> {
    fn to_value(&self) -> Value {
        match self {
            Step::Key(key) => object_step(key),
            Step::Item {
                id: Some((k, id)), ..
            } => record_step(k, id),
            Step::Item { index, .. } => Value::from(*index),
        }
    }
}

/// A value that stays on this Mac.
struct Cut<'a> {
    at: Vec<Step<'a>>,
    value: &'a Value,
    with: Vec<(JsString, Option<&'a Value>)>,
    unknown: Option<String>,
}

/// The rules for the members of every object of one shape under one record.
struct Shape {
    rules: Vec<Option<&'static Rule>>,
    /// Every member is shared as it is.
    plain: bool,
}

/// Walks a record beside the table and collects what stays.
#[derive(Default)]
struct Sort<'a> {
    at: Vec<Step<'a>>,
    cuts: Vec<Cut<'a>>,
    /// By record and key schema: a project has millions of objects and a
    /// handful of shapes.
    shapes: HashMap<(usize, usize), Rc<Shape>>,
    last: Option<((usize, usize), Rc<Shape>)>,
}

impl<'a> Sort<'a> {
    fn cut(&mut self, value: &'a Value, unknown: Option<String>) {
        self.cuts.push(Cut {
            at: self.at.clone(),
            value,
            with: Vec::new(),
            unknown,
        });
    }

    fn record(&mut self, value: &'a Value, record: &'static Record) {
        match value {
            Value::Object(map) => self.members(map, record, &[]),
            _ => self.open(value),
        }
    }

    fn value(&mut self, value: &'a Value, rule: &'static Rule) {
        match (rule, value) {
            (Rule::Share, _) => {}
            (Rule::Of(record), Value::Object(map)) => self.members(map, record, &[]),
            (Rule::Prop, Value::Object(map)) => self.members(map, &fields::CHANNEL, &[]),
            (Rule::OpenProp, Value::Object(map)) if is_channel(map) => {
                self.members(map, &fields::OPEN_CHANNEL, &[]);
            }
            (Rule::Map(of), Value::Object(map)) => {
                for (key, child) in map {
                    self.at.push(Step::Key(key));
                    self.value(child, of);
                    self.at.pop();
                }
            }
            (Rule::List { id, of }, Value::Array(items)) => {
                for (index, item) in items.iter().enumerate() {
                    let before = self.cuts.len();
                    self.at.push(Step::Item { index, id: None });
                    self.value(item, of);
                    self.at.pop();
                    if self.cuts.len() == before {
                        continue;
                    }
                    let own = |item: &'a Value| id.and_then(|key| item.get(key)?.as_js_string());
                    let first = own(item)
                        .filter(|id| !items[..index].iter().any(|item| own(item) == Some(*id)));
                    match (id, first) {
                        (Some(key), Some(id)) => self.know(before, index, (key, id)),
                        _ => self.tie(item, before),
                    }
                }
            }
            // A constant where the app writes one, or a shape it never gives
            // this member: nothing in it is known, so it is carried.
            _ => self.open(value),
        }
    }

    /// Finds what stays from a record in a list by the record's id, wherever
    /// the record moves.
    fn know(&mut self, from: usize, index: usize, id: (&'static str, &'a JsString)) {
        let depth = self.at.len();
        for cut in &mut self.cuts[from..] {
            cut.at[depth] = Step::Item {
                index,
                id: Some(id),
            };
        }
    }

    /// What stays from a record known only by its position comes back only to
    /// a record that still says the same.
    fn tie(&mut self, item: &'a Value, from: usize) {
        let Some(map) = item.as_object() else { return };
        for cut in &mut self.cuts[from..] {
            if cut.with.is_empty() && cut.at.len() == self.at.len() + 2 {
                let Some(Step::Key(own)) = cut.at.last() else {
                    continue;
                };
                cut.with = map
                    .iter()
                    .filter(|(k, v)| k != own && !matches!(v, Value::Array(_) | Value::Object(_)))
                    .map(|(k, v)| (k.clone(), Some(v)))
                    .collect();
            }
        }
    }

    fn members(&mut self, map: &'a Map, record: &'static Record, apart: &[&str]) {
        let shape = self.shape(map, record);
        if shape.plain {
            return;
        }
        for ((key, value), rule) in map.iter().zip(&shape.rules) {
            if apart.iter().any(|name| *key == **name) {
                continue;
            }
            self.at.push(Step::Key(key));
            match rule {
                Some(Rule::Mac) => self.cut(value, None),
                Some(Rule::MacWhile(names)) => {
                    self.cut(value, None);
                    self.cuts.last_mut().expect("just cut").with = names
                        .iter()
                        .map(|name| (JsString::from(*name), map.get(name)))
                        .collect();
                }
                Some(rule) => self.value(value, rule),
                None => {
                    let name = format!("{}.{}", record.name, key.to_string_lossy());
                    self.cut(value, Some(name));
                }
            }
            self.at.pop();
        }
    }

    fn shape(&mut self, map: &Map, record: &'static Record) -> Rc<Shape> {
        let id = (
            std::ptr::from_ref(record) as usize,
            map.as_members().schema_id(),
        );
        // The records of a list are mostly of one shape.
        if let Some((last, shape)) = &self.last
            && *last == id
        {
            return shape.clone();
        }
        let shape = self.shapes.entry(id).or_insert_with(|| {
            let rules: Vec<_> = map.keys().map(|key| record.rule(key.as_str()?)).collect();
            let plain = rules.iter().all(|r| matches!(r, Some(Rule::Share)));
            Rc::new(Shape { rules, plain })
        });
        self.last = Some((id, shape.clone()));
        shape.clone()
    }

    /// Data the app only carries.
    fn open(&mut self, value: &'a Value) {
        match value {
            Value::String(text) if names::is_machine_path(text) => {
                let name = self.name();
                self.cut(value, Some(name));
            }
            Value::Array(items) => {
                for (index, item) in items.iter().enumerate() {
                    self.at.push(Step::Item { index, id: None });
                    self.open(item);
                    self.at.pop();
                }
            }
            Value::Object(map) => {
                for (key, child) in map {
                    self.at.push(Step::Key(key));
                    if fields::PRIVATE.iter().any(|name| *key == **name) {
                        self.cut(child, None);
                    } else {
                        self.open(child);
                    }
                    self.at.pop();
                }
            }
            _ => {}
        }
    }

    /// Where the walk is, without ids.
    fn name(&self) -> String {
        let keys = self.at.iter().filter_map(|step| match step {
            Step::Key(key) => Some(key.to_string_lossy()),
            Step::Item { .. } => None,
        });
        format!(
            "{} (a place on this {})",
            keys.collect::<Vec<_>>().join("."),
            if cfg!(target_os = "macos") { "Mac" } else { "computer" }
        )
    }
}

/// `{ v, kf, expr }`, or one of an extension's own objects.
fn is_channel(map: &Map) -> bool {
    map.get("kf").is_some_and(|kf| kf.as_array().is_some())
}

// ── writing ─────────────────────────────────────────────────────────────────

/// The canonical serialization of `value` without its cuts. A cut inside a
/// list leaves `null`, so nothing after it moves.
fn write_without<S: Sink>(value: &Value, cuts: &[Cut<'_>], depth: usize, out: &mut S) {
    match value {
        _ if cuts.is_empty() => write_canonical(value, out),
        Value::Object(map) => write_members(map, &[], cuts, depth, out),
        Value::Array(items) => {
            out.push_str("[");
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str(",");
                }
                let own = run(
                    cuts,
                    |cut| matches!(cut.at[depth], Step::Item { index, .. } if index == i),
                );
                if own.iter().any(|cut| cut.at.len() == depth + 1) {
                    out.push_str("null");
                } else {
                    write_without(item, own, depth + 1, out);
                }
            }
            out.push_str("]");
        }
        _ => unreachable!("a cut is inside an object or a list"),
    }
}

fn write_members<S: Sink>(map: &Map, apart: &[&str], cuts: &[Cut<'_>], depth: usize, out: &mut S) {
    let mut members: Vec<_> = map
        .iter()
        .filter(|(key, _)| !apart.iter().any(|name| **key == **name))
        .collect();
    members.sort_by(|a, b| a.0.cmp_utf16(b.0));
    out.push_str("{");
    let mut first = true;
    let mut quoted = String::new();
    for (key, child) in members {
        let own = run(
            cuts,
            |cut| matches!(cut.at[depth], Step::Key(k) if k == key),
        );
        if own.iter().any(|cut| cut.at.len() == depth + 1) {
            continue;
        }
        quoted.clear();
        if !std::mem::take(&mut first) {
            quoted.push(',');
        }
        push_quoted(key, &mut quoted);
        quoted.push(':');
        out.push_str(&quoted);
        write_without(child, own, depth + 1, out);
    }
    out.push_str("}");
}

/// The cuts of one member: they were collected together.
fn run<'c, 'a>(cuts: &'c [Cut<'a>], mine: impl Fn(&Cut<'a>) -> bool) -> &'c [Cut<'a>] {
    let start = cuts.iter().position(&mine).unwrap_or(cuts.len());
    let len = cuts[start..].iter().take_while(|cut| mine(cut)).count();
    &cuts[start..start + len]
}

// ── media ───────────────────────────────────────────────────────────────────

/// `nativeMediaVersions`, as what the project uses now and what is kept only
/// for this Mac's undo.
struct Versions {
    shared: Value,
    kept: Vec<(Vec<JsString>, Value)>,
}

/// The MIME type of a file that names an image sequence's folder.
pub const SEQUENCE_MIME: &str = "application/x-powermove-image-sequence";

impl Versions {
    /// `None` when there is nothing to share or keep, or the record is one
    /// this version can't read (the app won't either).
    fn of(value: &Value, assets: &Map) -> Option<Versions> {
        let map = value.as_object()?;
        let part = |key: &str| map.get(key).and_then(Value::as_object);
        let used = used_versions(value, assets);
        let mut kept = Vec::new();
        let mut shared = map.clone();
        for key in ["originals", "baselines", "owners"] {
            let Some(records) = part(key) else { continue };
            let mut now = Map::new();
            for (id, record) in records {
                let at = |id: &JsString| vec![JsString::from(key), id.clone()];
                let stays = match key {
                    "originals" => {
                        !used.originals.contains(id)
                            || id.as_str().is_some_and(|id| shared_version(id) != id)
                            || record.get("mime").and_then(Value::as_str) == Some(SEQUENCE_MIME)
                    }
                    "baselines" => !used.baselines.contains(id),
                    // Who owned what is only ever asked to undo.
                    _ => true,
                };
                if stays {
                    kept.push((at(id), record.clone()));
                } else {
                    now.insert(id.clone(), record.clone());
                }
            }
            shared.insert(key, Value::Object(now));
        }
        Some(Versions {
            shared: Value::Object(shared),
            kept,
        })
    }
}

pub(crate) struct Used {
    pub originals: HashSet<JsString>,
    pub baselines: HashSet<JsString>,
}

/// The originals the assets select now, as the app selects them: by name, or
/// by still being what the asset was before it named one.
pub(crate) fn used_versions(versions: &Value, assets: &Map) -> Used {
    let mut used = Used {
        originals: HashSet::new(),
        baselines: HashSet::new(),
    };
    for (id, asset) in assets {
        if let Some(sources) = asset.get("native3dSources").and_then(Value::as_array) {
            used.originals.extend(
                sources
                    .iter()
                    .filter_map(|s| s.get("id")?.as_js_string().cloned()),
            );
        }
        if let Some(Value::String(version)) = asset.get("originalVersion") {
            used.originals.insert(version.clone());
            continue;
        }
        let baseline = versions
            .get("baselines")
            .and_then(|b| b.as_object()?.get_key(id));
        let same = |baseline: &Value| {
            baseline
                .get("descriptor")
                .is_some_and(|d| d.identical(&descriptor(asset)))
        };
        if let Some(baseline) = baseline.filter(|b| same(b)) {
            used.baselines.insert(id.clone());
            if let Some(Value::String(original)) = baseline.get("original") {
                used.originals.insert(original.clone());
            }
        }
    }
    used
}

/// The version of its original that asset `id` of `project` uses, as the app
/// selects it.
pub fn version_of<'a>(project: &'a Value, id: &str) -> Option<&'a str> {
    let asset = project.get("assets")?.get(id)?;
    if let Some(version) = asset.get("originalVersion") {
        return version.as_str();
    }
    let baseline = project.get(VERSIONS_FIELD)?.get("baselines")?.get(id)?;
    let same = baseline.get("descriptor")?.identical(&descriptor(asset));
    same.then(|| baseline.get("original")?.as_str())?
}

/// Where the original an asset uses has frames of its own on this Mac, its
/// version is called this here: `<version>~<what the frames are>`. The same
/// version can have other frames later, rendered again in place, and Undo then
/// still finds those there were. Every tree says `<version>`.
fn own_version(asset: &Value, sequence: &Sequence) -> Option<String> {
    let version = shared_version(asset.get("originalVersion")?.as_str()?);
    let frames = to_canonical_string(&Media::Sequence(sequence.clone()).to_value());
    let hash = <sha2::Sha256 as sha2::Digest>::digest(frames);
    let hash: String = hash[..6].iter().map(|b| format!("{b:02x}")).collect();
    Some(format!("{version}~{hash}"))
}
fn shared_version(version: &str) -> &str {
    let hash = |h: &str| h.len() == 12 && h.bytes().all(|b| b.is_ascii_hexdigit());
    match version.rsplit_once('~') {
        Some((version, own)) if hash(own) => version,
        _ => version,
    }
}
fn with_shared_version(asset: &Value) -> Option<Value> {
    let version = asset.get("originalVersion")?.as_str()?;
    let shared = shared_version(version);
    (shared != version).then_some(())?;
    let mut asset = asset.clone();
    asset
        .as_object_mut()?
        .insert("originalVersion", Value::from(shared));
    Some(asset)
}
fn use_version(project: &mut Value, asset: &JsString, version: &str) {
    let assets = project
        .as_object_mut()
        .and_then(|root| root.get_mut("assets"));
    let asset =
        assets.and_then(|assets| assets.as_object_mut()?.get_key_mut(asset)?.as_object_mut());
    if let Some(asset) = asset {
        asset.insert("originalVersion", Value::from(version));
    }
}
/// Has asset `id` of `project` use the frames of `sequence` this Mac was given
/// under a version of their own: its name, for the record of where they are.
/// `None` when the asset names no version.
pub fn use_own_version(project: &mut Value, id: &str, sequence: &Sequence) -> Option<String> {
    let own = own_version(project.get("assets")?.get(id)?, sequence)?;
    use_version(project, &JsString::from(id), &own);
    Some(own)
}

/// What an asset's record says about its bytes: a name or a folder doesn't.
pub fn descriptor(asset: &Value) -> Value {
    let mut value = asset.clone();
    if let Some(m) = value.as_object_mut() {
        for key in ["id", "name", "folder"] {
            m.remove(key);
        }
    }
    value
}

impl Context<'_> {
    fn media(&self, id: &JsString, asset: &Value) -> Option<Media> {
        if let Some(known) = id.as_str().and_then(|id| self.facts.assets.get(id)) {
            return Some(known.clone());
        }
        let shared = &self.versions?.shared;
        let version = asset
            .get("originalVersion")
            .or_else(|| {
                let baselines = shared.get("baselines")?.as_object()?;
                baselines.get_key(id)?.get("original")
            })?
            .as_js_string()?;
        let record = shared.get("originals")?.as_object()?.get_key(version)?;
        Some(Media::Bytes {
            sha256: record.get("sha256")?.as_str()?.to_owned(),
            length: record.get("length")?.as_f64()? as u64,
        })
    }

    /// The thread with who wrote each message, when one doesn't say.
    fn signed(&self, thread: &Value) -> Option<Value> {
        let names = &self.facts.comment_names;
        unsigned(thread).find(|id| names.contains_key(*id))?;
        let mut thread = thread.clone();
        for message in thread.as_object_mut()?.get_mut("messages")?.as_array_mut()? {
            let id = unsigned_id(message).and_then(|id| names.get(id));
            if let Some(name) = id.cloned()
                && let Some(m) = message.as_object_mut()
            {
                m.insert("name", Value::from(name));
            }
        }
        Some(thread)
    }
    /// The thread with the hashes of its files, when it lacks one.
    fn hashed(&self, thread: &Value) -> Option<Value> {
        let missing = |file: &Value| {
            let path = file.get("path")?.as_str()?;
            file.get("sha256").is_none().then_some(())?;
            self.facts.comment_files.get(path)
        };
        let files = thread.get("files")?.as_array()?;
        files.iter().find_map(missing)?;
        let files = files
            .iter()
            .map(|file| {
                let mut file = file.clone();
                if let Some((sha256, length)) = missing(&file)
                    && let Some(m) = file.as_object_mut()
                {
                    m.insert("sha256", Value::from(sha256.as_str()));
                    m.insert("length", Value::from(*length));
                }
                file
            })
            .collect();
        let mut thread = thread.clone();
        thread.as_object_mut()?.insert("files", Value::Array(files));
        Some(thread)
    }
}

impl Sequence {
    /// The name of the file numbered `number`.
    pub fn file_name(&self, number: i64) -> String {
        let width = self.padding as usize;
        format!("{}{number:0width$}{}", self.prefix, self.suffix)
    }
    /// How the bytes of such a file begin, which is what it is known by.
    pub const LOCAL: &[u8; 26] = b"{\"powermoveImageSequence\":";
    /// What the file of a sequence read in place says: the folder, and the
    /// sequence with no frames looked for yet. `None` when `bytes` are not
    /// such a file.
    pub fn from_local(bytes: &[u8]) -> Option<(String, Sequence)> {
        let value = parse_bytes(bytes).ok()?;
        (whole(&value, "powermoveImageSequence")? == 1.).then_some(())?;
        let folder = value.get("dir")?.as_str()?.to_owned();
        let mut sequence = value;
        sequence
            .as_object_mut()?
            .insert("frames", Value::Array(Vec::new()));
        match Media::from_value(&object([("sequence", sequence)]))? {
            Media::Sequence(sequence) => Some((folder, sequence)),
            Media::Bytes { .. } => None,
        }
    }
    /// The file that reads this sequence in place from `folder`. Its first
    /// member is what it is known by.
    pub fn to_local(&self, folder: &str) -> Vec<u8> {
        let quoted = |text: &str| to_canonical_string(&Value::from(text));
        let [num, den] = self.rate;
        format!(
            r#"{{"powermoveImageSequence":1,"dir":{},"prefix":{},"suffix":{},"padding":{},"first":{},"last":{},"rate":[{num},{den}]}}"#,
            quoted(folder),
            quoted(&self.prefix),
            quoted(&self.suffix),
            self.padding,
            self.first,
            self.last,
        )
        .into_bytes()
    }
}

impl Media {
    fn to_value(&self) -> Value {
        match self {
            Media::Bytes { sha256, length } => stored(sha256, *length),
            Media::Sequence(s) => {
                let frames = s.frames.iter().map(|(number, sha256, length)| {
                    object([
                        ("length", Value::from(*length)),
                        ("number", Value::from(*number)),
                        ("sha256", Value::from(sha256.as_str())),
                    ])
                });
                object([(
                    "sequence",
                    object([
                        ("first", Value::from(s.first)),
                        ("frames", Value::Array(frames.collect())),
                        ("last", Value::from(s.last)),
                        ("padding", Value::from(s.padding)),
                        ("prefix", Value::from(s.prefix.as_str())),
                        ("rate", Value::Array(s.rate.map(Value::from).to_vec())),
                        ("suffix", Value::from(s.suffix.as_str())),
                    ]),
                )])
            }
        }
    }

    fn from_value(value: &Value) -> Option<Media> {
        let Some(sequence) = value.get("sequence") else {
            let (sha256, length) = read_stored(value)?;
            return Some(Media::Bytes { sha256, length });
        };
        // The names become files in a folder the person picks.
        let part = |key: &str| {
            let part = sequence.get(key)?.as_str()?;
            (part.len() <= 255
                && !part.contains(['/', '\\', ':'])
                && !part.contains(char::is_control))
            .then(|| part.to_owned())
        };
        let rate = sequence.get("rate")?.as_array()?;
        let [num, den] = rate.as_slice() else {
            return None;
        };
        let rate = |v: &Value| {
            let n = v.as_f64()?;
            (n >= 1. && n.fract() == 0. && n <= f64::from(u32::MAX)).then_some(n as u32)
        };
        let frames = sequence.get("frames")?.as_array()?.iter().map(|frame| {
            let (sha256, length) = read_stored(frame)?;
            Some((whole(frame, "number")? as i64, sha256, length))
        });
        Some(Media::Sequence(Sequence {
            prefix: part("prefix")?,
            suffix: part("suffix")?,
            padding: whole(sequence, "padding").filter(|n| (0. ..=20.).contains(n))? as u32,
            first: whole(sequence, "first")? as i64,
            last: whole(sequence, "last")? as i64,
            rate: [rate(num)?, rate(den)?],
            frames: frames.collect::<Option<_>>()?,
        }))
    }
}

/// A file by what it holds.
fn stored(sha256: &str, length: u64) -> Value {
    object([
        ("length", Value::from(length)),
        ("sha256", Value::from(sha256)),
    ])
}

fn read_stored(value: &Value) -> Option<(String, u64)> {
    let hash = value.get("sha256")?.as_str()?;
    let hex = |b: u8| matches!(b, b'0'..=b'9' | b'a'..=b'f');
    let length = whole(value, "length").filter(|n| *n >= 0.)? as u64;
    (hash.len() == 64 && hash.bytes().all(hex)).then(|| (hash.to_owned(), length))
}

fn whole(value: &Value, key: &str) -> Option<f64> {
    let n = value.get(key)?.as_f64()?;
    (n.fract() == 0. && n.abs() <= 9_007_199_254_740_991.).then_some(n)
}

/// The bytes each asset of a tree is made of, by asset id. An asset that
/// isn't here was shared before its file had been hashed.
pub fn media(files: &Files) -> Result<BTreeMap<String, Media>, TreeError> {
    of_assets(files, |file| file.media)
}

/// The id of the project in its [`PROJECT`] file.
pub fn id(project: &[u8]) -> Option<String> {
    let file = File::read(PROJECT, project).ok()?;
    Some(file.value.get("id")?.as_str()?.to_owned())
}

/// The small copy of each asset of a tree that has one, by asset id: its
/// SHA-256 and length.
pub fn proxies(files: &Files) -> Result<BTreeMap<String, (String, u64)>, TreeError> {
    of_assets(files, |file| file.proxy)
}

/// The file of a tree the comment `id` is in.
pub fn comment_path(id: &JsString) -> String {
    format!("comments/{}.json", names::encode(id))
}

/// What the comments of a tree say of the files kept with those `project`
/// has, by the path each is kept at: its SHA-256 and length. What is kept with
/// a comment stays what it was when the comment was written.
pub fn comment_files(project: &Value, tree: &Files) -> BTreeMap<String, (String, u64)> {
    let mut out = BTreeMap::new();
    let threads = project_of(project)
        .get("comments")
        .and_then(Value::as_array);
    for thread in threads.into_iter().flatten() {
        let said = || {
            let path = comment_path(thread.get("id")?.as_js_string()?);
            File::read(&path, tree.get(&path)?).ok()
        };
        let Some(said) = said() else { continue };
        let files = |thread: &Value| thread.get("files").and_then(Value::as_array).cloned();
        let (here, there) = (
            files(thread).unwrap_or_default(),
            files(&said.value).unwrap_or_default(),
        );
        for (here, there) in here.iter().zip(&there) {
            let bytes = || {
                let sha256 = there.get("sha256")?.as_str()?.to_owned();
                Some((sha256, there.get("length")?.as_f64()? as u64))
            };
            if here.get("name") == there.get("name")
                && let Some(path) = here.get("path").and_then(Value::as_str)
                && let Some(bytes) = bytes()
            {
                out.insert(path.to_owned(), bytes);
            }
        }
    }
    out
}

fn unsigned_id(message: &Value) -> Option<&str> {
    let agents = message.get("author").and_then(Value::as_str) == Some("agent");
    let id = message.get("id")?.as_str()?;
    let named = message.get("name").and_then(Value::as_str).is_some_and(|name| !name.is_empty());
    (!agents && !named).then_some(id)
}
/// The ids of the messages of a comment that don't say which person wrote them.
pub fn unsigned(thread: &Value) -> impl Iterator<Item = &str> {
    let messages = thread.get("messages").and_then(Value::as_array);
    messages.into_iter().flatten().filter_map(unsigned_id)
}
/// The ids of the messages in one comment's file of a tree.
pub fn message_ids(thread: &[u8]) -> Vec<String> {
    let thread = parse_bytes(thread).ok();
    let messages = thread.as_ref().and_then(|file| file.get("value")?.get("messages")?.as_array());
    let id = |message: &Value| Some(message.get("id")?.as_str()?.to_owned());
    messages.into_iter().flatten().filter_map(id).collect()
}
/// Who wrote those of `project` that don't say, as the comments of a tree
/// have it: by the message's id.
pub fn comment_names(project: &Value, tree: &Files) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let threads = project_of(project).get("comments").and_then(Value::as_array);
    for thread in threads.into_iter().flatten() {
        let there = || {
            unsigned(thread).next()?;
            let path = comment_path(thread.get("id")?.as_js_string()?);
            File::read(&path, tree.get(&path)?).ok()
        };
        let Some(there) = there() else { continue };
        let said = there.value.get("messages").and_then(Value::as_array);
        let ids: BTreeSet<_> = unsigned(thread).collect();
        for message in said.into_iter().flatten() {
            let text = |key| message.get(key).and_then(Value::as_str).filter(|text| !text.is_empty());
            if let (Some(id), Some(name)) = (text("id"), text("name"))
                && ids.contains(id)
            {
                out.insert(id.to_owned(), name.to_owned());
            }
        }
    }
    out
}

fn of_assets<T>(
    files: &Files,
    part: impl Fn(File) -> Option<T>,
) -> Result<BTreeMap<String, T>, TreeError> {
    let mut out = BTreeMap::new();
    for (path, bytes) in files
        .range("assets/".to_owned()..)
        .take_while(|(p, _)| p.starts_with("assets/"))
    {
        let file = File::read(path, bytes)?;
        let id = file
            .id
            .as_ref()
            .and_then(|id| id.as_str())
            .map(str::to_owned);
        if let Some(id) = id
            && let Some(part) = part(file)
        {
            out.insert(id, part);
        }
    }
    Ok(out)
}

// ── joining ─────────────────────────────────────────────────────────────────

/// What a file is, from its own words.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Project,
    Comp,
    Layer,
    Asset,
    Comment,
    Versions,
}

struct File {
    kind: Kind,
    id: Option<JsString>,
    /// The ordered ids a project or a composition holds.
    order: Vec<JsString>,
    media: Option<Media>,
    proxy: Option<(String, u64)>,
    value: Value,
}

impl File {
    fn read(path: &str, bytes: &[u8]) -> Result<File, TreeError> {
        let bad = |why| malformed(path, why);
        let Ok(Value::Object(mut map)) = parse_bytes(bytes) else {
            return Err(bad("it isn't JSON"));
        };
        match map.get("format").and_then(Value::as_f64) {
            Some(n) if n > f64::from(FORMAT) => return Err(TreeError::Newer(n as u32)),
            Some(n) if n >= 1. && n.fract() == 0. => {}
            _ => return Err(bad("it has no format")),
        }
        let kind = match map.get("kind").and_then(Value::as_str) {
            Some("project") => Kind::Project,
            Some("comp") => Kind::Comp,
            Some("layer") => Kind::Layer,
            Some("asset") => Kind::Asset,
            Some("comment") => Kind::Comment,
            Some("mediaVersions") => Kind::Versions,
            _ => return Err(bad("it has no kind")),
        };
        let id = match map.remove("id") {
            Some(Value::String(id)) => Some(id),
            None => None,
            Some(_) => return Err(bad("its id isn't text")),
        };
        let order = match kind {
            Kind::Project => map.remove("assets"),
            Kind::Comp => map.remove("layers"),
            _ => Some(Value::Array(Vec::new())),
        };
        let Some(Value::Array(order)) = order else {
            return Err(bad("its order is missing"));
        };
        let order = order
            .into_iter()
            .map(|id| match id {
                Value::String(id) => Ok(id),
                _ => Err(bad("its order isn't a list of ids")),
            })
            .collect::<Result<_, _>>()?;
        let media = match (kind, map.get("media")) {
            (Kind::Asset, Some(media)) => {
                Some(Media::from_value(media).ok_or_else(|| bad("its media isn't readable"))?)
            }
            _ => None,
        };
        let proxy = match (kind, map.get("proxy")) {
            (Kind::Asset, Some(proxy)) => {
                Some(read_stored(proxy).ok_or_else(|| bad("its proxy isn't readable"))?)
            }
            _ => None,
        };
        let value = map.remove("value").ok_or_else(|| bad("it has no value"))?;
        Ok(File {
            kind,
            id,
            order,
            media,
            proxy,
            value,
        })
    }

    /// The table for this file's value.
    fn record(&self) -> &'static Record {
        match self.kind {
            Kind::Project => &fields::PROJECT,
            Kind::Comp => &fields::COMP,
            Kind::Layer => &fields::LAYER,
            Kind::Asset => &fields::ASSET,
            Kind::Comment => &fields::COMMENT,
            Kind::Versions => &fields::MEDIA_VERSIONS,
        }
    }

    /// Whether `path` is the one place this file can be. A name is never
    /// taken from the path, only compared, so no path can name another place.
    fn belongs(&self, path: &str) -> bool {
        let named = |folder: &str| {
            self.id
                .as_ref()
                .is_some_and(|id| path == format!("{folder}/{}.json", names::encode(id)))
        };
        match self.kind {
            Kind::Project => path == PROJECT,
            Kind::Versions => path == VERSIONS,
            Kind::Asset => named("assets"),
            Kind::Comment => named("comments"),
            Kind::Comp => self
                .id
                .as_ref()
                .is_some_and(|id| path == format!("comps/{}/comp.json", names::encode(id))),
            Kind::Layer => {
                comp_folder(path).is_some_and(|comp| named(&format!("comps/{comp}/layers")))
            }
        }
    }
}

/// `<comp>` of `comps/<comp>/…`.
fn comp_folder(path: &str) -> Option<&str> {
    path.strip_prefix("comps/")?.split('/').next()
}

/// Checks that this version of the app may push onto or pull `files`.
pub fn check_format(files: &Files) -> Result<(), TreeError> {
    let project = files
        .get(PROJECT)
        .ok_or_else(|| malformed(PROJECT, "it is missing"))?;
    File::read(PROJECT, project).map(|_| ())
}

/// Puts a project together: the canonical form, with the composition this Mac
/// had open. `local` may come from another version of the project: what no
/// longer has a place is dropped.
pub fn join(files: &Files, local: &Value) -> Result<Value, TreeError> {
    let read: Vec<(&String, &Vec<u8>)> = files
        .iter()
        .filter(|(path, _)| !LOCKS.contains(&path.as_str()))
        .collect();
    let read = parallel::map(read.len(), |i| {
        let (path, bytes) = read[i];
        let mut file = File::read(path, bytes)?;
        if !file.belongs(path) {
            return Err(TreeError::Name(path.clone()));
        }
        check_value(path, &mut file)?;
        Ok((path, file))
    });

    let mut root = None;
    let mut order = Vec::new();
    let mut comps: BTreeMap<&str, (JsString, Vec<JsString>, Map)> = BTreeMap::new();
    let mut layers: BTreeMap<&str, HashMap<JsString, Value>> = BTreeMap::new();
    let mut assets = Map::new();
    let mut comments = Vec::new();
    let mut versions = None;
    let mut sequences = Vec::new();
    for file in read {
        let (path, file) = file?;
        let id = file.id.unwrap_or_default();
        match (file.kind, file.value) {
            (Kind::Project, Value::Object(value)) => {
                order = file.order;
                root = Some(value);
            }
            (Kind::Comp, Value::Object(value)) => {
                let folder = comp_folder(path).expect("checked by belongs");
                comps.insert(folder, (id, file.order, value));
            }
            (Kind::Layer, value) => {
                let folder = comp_folder(path).expect("checked by belongs");
                layers.entry(folder).or_default().insert(id, value);
            }
            (Kind::Asset, value) => {
                if let Some(Media::Sequence(sequence)) = &file.media {
                    sequences.extend(own_version(&value, sequence).map(|own| (id.clone(), own)));
                }
                assets.insert(id, value);
            }
            (Kind::Comment, value) => comments.push(value),
            (Kind::Versions, value) => versions = Some(value),
            _ => return Err(malformed(path, "its value isn't an object")),
        }
    }
    let mut root = root.ok_or_else(|| malformed(PROJECT, "it is missing"))?;

    let mut whole = Map::new();
    for (folder, (id, order, mut comp)) in comps {
        let path = || format!("comps/{folder}/comp.json");
        let mut own = layers.remove(folder).unwrap_or_default();
        let list = order
            .iter()
            .map(|id| own.remove(id))
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| malformed(&path(), "it names a layer that isn't there"))?;
        if !own.is_empty() {
            return Err(malformed(&path(), "it doesn't name every layer"));
        }
        comp.insert("id", Value::String(id.clone()));
        comp.insert("layers", Value::Array(list));
        whole.insert(id, Value::Object(comp));
    }
    if let Some(folder) = layers.keys().next() {
        return Err(malformed(
            &format!("comps/{folder}/comp.json"),
            "it is missing",
        ));
    }
    if whole.is_empty() {
        return Err(malformed(PROJECT, "it has no compositions"));
    }
    if order.len() != assets.len()
        || order.iter().collect::<HashSet<_>>().len() != order.len()
        || !order.iter().all(|id| assets.get_key(id).is_some())
    {
        return Err(malformed(PROJECT, "it doesn't name every asset once"));
    }
    root.insert("comps", Value::Object(whole));
    root.insert("assets", Value::Object(assets));
    if let Some(versions) = versions {
        root.insert(VERSIONS_FIELD, versions);
    }
    if !comments.is_empty() {
        root.insert("comments", Value::Array(in_time_order(comments)));
    }
    let mut project = Value::Object(root);
    crate::asset_order::adopt(&mut project, Some(order));
    put_back(&mut project, local);
    for (asset, own) in sequences {
        let there = project
            .get(VERSIONS_FIELD)
            .and_then(|v| v.get("originals")?.get(&own));
        if there.is_some() {
            use_version(&mut project, &asset, &own);
        }
    }
    open_a_comp(&mut project);
    Ok(project)
}

/// A tree comes from someone else: a member that never travels (a path that
/// would open a file here) is refused, and so is one this version would lose.
fn check_value(path: &str, file: &mut File) -> Result<(), TreeError> {
    let mut sort = Sort::default();
    sort.record(&file.value, file.record());
    if !sort.cuts.is_empty() {
        return Err(malformed(path, "it holds something that isn't shared"));
    }
    if file.kind == Kind::Layer || file.kind == Kind::Comment {
        let own = file.value.get("id").and_then(Value::as_js_string);
        if own != file.id.as_ref() {
            return Err(malformed(path, "its id isn't its own"));
        }
    }
    Ok(())
}

/// Comments are listed in the order they were made.
fn in_time_order(mut threads: Vec<Value>) -> Vec<Value> {
    let made = |t: &Value| t.get("createdAt").and_then(Value::as_f64).unwrap_or(0.);
    threads.sort_by(|a, b| {
        let id = |t: &Value| t.get("id").and_then(Value::as_js_string).cloned();
        made(a).total_cmp(&made(b)).then_with(|| id(a).cmp(&id(b)))
    });
    threads
}

/// Leaves `compId` on a composition there is. Without one of this Mac's, the
/// main one: the largest that no other shows inside itself.
fn open_a_comp(project: &mut Value) {
    let comps = project
        .get("comps")
        .and_then(Value::as_object)
        .expect("joined");
    if let Some(Value::String(open)) = project.get("compId")
        && comps.get_key(open).is_some()
    {
        return;
    }
    let nested: HashSet<&JsString> = comps
        .values()
        .filter_map(Value::as_object)
        .flat_map(layers)
        .filter_map(|layer| layer.get("d")?.get("comp")?.as_js_string())
        .collect();
    let size = |comp: &Value| comp.as_object().map_or(0, |c| layers(c).len());
    let main = comps
        .iter()
        .rev()
        .max_by_key(|(id, comp)| (!nested.contains(id), size(comp)))
        .map(|(id, _)| id.clone())
        .expect("a tree has a composition");
    let root = project.as_object_mut().expect("joined");
    root.insert("compId", Value::String(main));
}

/// Puts each value of `local` where it was, if that is still there.
fn put_back(project: &mut Value, local: &Value) {
    let values = local.get("values").and_then(Value::as_array);
    for entry in values.into_iter().flatten() {
        let (Some(at), Some(value)) = (
            entry.get("at").and_then(Value::as_array),
            entry.get("value"),
        ) else {
            continue;
        };
        let Some((last, parents)) = at.split_last() else {
            continue;
        };
        let parent = parents.iter().try_fold(&mut *project, step_into);
        let Some(parent) = parent else { continue };
        if let Some(Value::Object(with)) = entry.get("with")
            && !with.iter().all(|(k, v)| {
                parent
                    .as_object()
                    .and_then(|p| p.get_key(k))
                    .unwrap_or(&Value::Null)
                    == v
            })
        {
            continue;
        }
        match (parent, last) {
            (Value::Object(map), Value::String(key)) if map.get_key(key).is_none() => {
                map.insert(key.clone(), value.clone());
            }
            (Value::Array(items), Value::Number(index)) => {
                if let Some(slot @ Value::Null) = items.get_mut(*index as usize) {
                    *slot = value.clone();
                }
            }
            _ => {}
        }
    }
}

fn step_into<'v>(at: &'v mut Value, step: &Value) -> Option<&'v mut Value> {
    match (at, step) {
        (Value::Object(map), Value::String(key)) => map.get_key_mut(key),
        (Value::Array(items), Value::Number(index)) => items.get_mut(*index as usize),
        (Value::Array(items), Value::Object(record)) => {
            let (key, id) = record.iter().next()?;
            items
                .iter_mut()
                .find(|item| item.as_object().and_then(|m| m.get_key(key)) == Some(id))
        }
        _ => None,
    }
}
