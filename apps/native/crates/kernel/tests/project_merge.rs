//! Merging two copies of a project the kernel edited.

mod common;
#[path = "project_merge/cuts.rs"]
mod cuts;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Instant;

use pm_kernel::commands::comments::{CommentAuthor, NewComment};
use pm_kernel::commands::comps::{CompCommand, NewComp, PrecomposeMode};
use pm_kernel::commands::content::ContentCommand;
use pm_kernel::commands::effects::{AddEffect, EffectDefinition, EffectPatch, ParamDefinition};
use pm_kernel::commands::keyframes::KeyframeCommand;
use pm_kernel::commands::layers::{AddLayer, LayerPatch, ParentChange};
use pm_kernel::commands::media::MediaCommand;
use pm_kernel::commands::properties::{PropertyCommand, SetProperty};
use pm_kernel::commands::vector::VectorCommand;
use pm_kernel::project_merge::{Choice, Conflict, ConflictKind, Merged, alike, common, merge};
use pm_kernel::{
    Command, CommentCommand, DocumentStore, EffectCommand, GroupCommand, LayerCommand, Origin,
};
use pm_model::json::{Value, parse, parse_bytes, to_canonical_string};
use pm_model::merge::{align, value_at};
use pm_model::shared_tree::{Files, join, split};
use pm_model::{Map, PathPart, canonical::project_of};

const PROJECT: &str = r##"{
  "id": "P", "name": "Test", "compId": "main", "created": 1,
  "assets": {"pic": {"id": "pic", "kind": "image", "name": "Pic", "w": 10, "h": 10, "fingerprint": "x"}},
  "assetFolders": {"f": {"id": "f", "name": "F", "parent": null}, "g": {"id": "g", "name": "G", "parent": null}},
  "comps": {
    "main": {"id": "main", "name": "Main", "w": 200, "h": 100, "fps": 30, "dur": 10, "bg": "#000000", "markers": [], "layers": []},
    "inner": {"id": "inner", "name": "Inner", "w": 200, "h": 100, "fps": 30, "dur": 10, "bg": "#000000", "markers": [], "layers": []},
    "other": {"id": "other", "name": "Other", "w": 200, "h": 100, "fps": 30, "dur": 10, "bg": "#000000", "markers": [], "layers": []}
  }
}"##;

fn add(comp: &str, id: &str, kind: &str, content: &str) -> Command {
    let Ok(Value::Object(content)) = parse(content) else {
        panic!("{content}")
    };
    LayerCommand::Add(Box::new(AddLayer {
        id: id.into(),
        layer_type: kind.into(),
        comp: Some(comp.into()),
        name: Some(id.to_uppercase()),
        from: Some(0.),
        duration: Some(5.),
        content,
        properties: Map::new(),
        color: None,
        index: None,
        parent: None,
        blend: None,
        motion_blur: None,
        visible: None,
        shy: None,
        collapsed: None,
        track: None,
        time: 0.,
    }))
    .into()
}

fn base() -> DocumentStore {
    let mut store = DocumentStore::new_untitled(parse(PROJECT).unwrap());
    let solid = |id: &str| add("main", id, "solid", "{}");
    let edits = [
        solid("a"),
        solid("b"),
        solid("c"),
        solid("d"),
        add("main", "g1", "group", "{}"),
        add("main", "g2", "group", "{}"),
        add("main", "s1", "shape", "{}"),
        add("main", "s2", "shape", "{}"),
        add("main", "shown", "image", r#"{"asset":"pic"}"#),
        add("inner", "in", "solid", "{}"),
        add("other", "out", "solid", "{}"),
        glow("a", "fx1", None),
        set("b", "position.x", 40., 0.),
    ];
    for edit in edits {
        apply(&mut store, edit);
    }
    store
}

fn glow(layer: &str, id: &str, source: Option<&str>) -> Command {
    let param = |key: &str, kind: &str, default: Value, reference| ParamDefinition {
        key: key.into(),
        kind: kind.into(),
        default,
        min: None,
        max: None,
        reference,
    };
    let inputs = source.map(|id| {
        parse(&format!(
            r#"{{"source":{{"kind":"layer","layerId":"{id}"}}}}"#
        ))
        .unwrap()
    });
    EffectCommand::Add(Box::new(AddEffect {
        layer_id: layer.into(),
        effect_id: id.into(),
        definition: EffectDefinition {
            effect_type: "glow".into(),
            version: 2,
            label: "Glow".into(),
            params: vec![
                param("radius", "number", Value::from(10.), false),
                param("source", "layer", Value::Null, true),
            ],
            source_processing: true,
            backdrop: false,
        },
        parameters: Map::new(),
        inputs,
        open: true,
        enabled: true,
        enabled_animation: None,
        index: None,
    }))
    .into()
}

fn patch(id: &str, patch: LayerPatch) -> Command {
    LayerCommand::Set {
        layer_id: id.into(),
        patch,
    }
    .into()
}

fn parent(id: &str, to: Option<&str>) -> Command {
    let change = ParentChange {
        parent: to.map(str::to_owned),
        time: 0.,
    };
    patch(
        id,
        LayerPatch {
            parent: Some(change),
            ..LayerPatch::default()
        },
    )
}

fn matte(id: &str, to: Option<&str>) -> Command {
    patch(
        id,
        LayerPatch {
            matte_source: Some(to.map(str::to_owned)),
            ..LayerPatch::default()
        },
    )
}

fn set(id: &str, channel: &str, value: f64, time: f64) -> Command {
    PropertyCommand::Set(SetProperty::new(id, channel, value, time)).into()
}

fn rename(id: &str, name: &str) -> Command {
    patch(
        id,
        LayerPatch {
            name: Some(name.into()),
            ..LayerPatch::default()
        },
    )
}

fn into_group(id: &str, group: Option<&str>) -> Command {
    GroupCommand::MoveToGroup {
        layer_ids: vec![id.into()],
        group: group.map(str::to_owned),
        time: 0.,
    }
    .into()
}

fn delete(id: &str) -> Command {
    LayerCommand::Delete {
        layer_ids: vec![id.into()],
    }
    .into()
}

fn follow(id: &str, to: &str) -> Command {
    let binding = pm_model::schema::FollowPath {
        layer_id: Some(to.into()),
        ..Default::default()
    };
    VectorCommand::SetFollow {
        layer_id: id.into(),
        binding: Some(binding),
    }
    .into()
}

fn apply(store: &mut DocumentStore, command: Command) {
    let shown = format!("{command:?}");
    if let Err(error) = store.transact("Edit", Origin::Interface, &[command]) {
        panic!("{error:?}: {shown}");
    }
}

fn value(store: &DocumentStore) -> Value {
    project_of(&store.root().unwrap().to_value()).clone()
}

fn tree(project: &Value) -> Files {
    split(project).unwrap().files
}

struct Case {
    base: Files,
    ours: Files,
    theirs: Files,
}

impl Case {
    fn new(ours: Vec<Command>, theirs: Vec<Command>) -> Case {
        let side = |edits: Vec<Command>| {
            let mut store = base();
            edits.into_iter().for_each(|edit| apply(&mut store, edit));
            tree(&value(&store))
        };
        Case {
            base: tree(&value(&base())),
            ours: side(ours),
            theirs: side(theirs),
        }
    }

    fn swapped(&self) -> Case {
        Case {
            base: self.base.clone(),
            ours: self.theirs.clone(),
            theirs: self.ours.clone(),
        }
    }

    fn with(&self, choices: &BTreeMap<String, Choice>) -> Merged {
        merge(&self.base, &self.ours, &self.theirs, choices).unwrap()
    }

    /// Answers until nothing is asked.
    fn all(&self, choice: Choice) -> Merged {
        let mut choices = BTreeMap::new();
        for _ in 0..10 {
            let merged = self.with(&choices);
            if merged.conflicts.is_empty() {
                return merged;
            }
            choices.extend(merged.conflicts.into_iter().map(|c| (c.id, choice.clone())));
        }
        panic!("it keeps asking");
    }

    /// The merge, checked: a project the kernel takes, with no rule broken
    /// that both sides kept, and the same from the other side.
    fn check(&self) -> (Merged, Value) {
        let merged = self.with(&BTreeMap::new());
        let project = self.accept(&merged);
        let swapped = self.swapped();
        let other = swapped.with(&BTreeMap::new());
        let key = |c: &Conflict| {
            (
                c.id.clone(),
                c.kind,
                c.file.clone(),
                c.path.clone(),
                c.property.clone(),
            )
        };
        let ids = |merged: &Merged| {
            let mut ids: Vec<_> = merged.conflicts.iter().map(key).collect();
            ids.sort_by(|a, b| a.0.cmp(&b.0));
            ids
        };
        assert_eq!(ids(&merged), ids(&other));
        let theirs = other
            .conflicts
            .iter()
            .map(|c| (c.id.clone(), c.chosen.clone().unwrap_or(Choice::Theirs)))
            .collect();
        // Until its cuts are chosen a clip is as one side has it, whole.
        let cut = |c: &Conflict| c.property.as_deref() == Some("Cut");
        if !merged.conflicts.iter().any(cut) {
            let theirs = swapped.with(&theirs);
            assert_eq!(differs(&theirs.files, &merged.files), Vec::<String>::new());
        }
        let (ours, theirs) = (self.all(Choice::Ours), swapped.all(Choice::Theirs));
        assert_eq!(differs(&ours.files, &theirs.files), Vec::<String>::new());
        assert_eq!(self.with(&BTreeMap::new()), merged, "the same every time");
        (merged, project)
    }

    fn accept(&self, merged: &Merged) -> Value {
        let project = join(&merged.files, &Value::Null).expect("a whole project");
        assert_eq!(
            differs(&tree(&project), &merged.files),
            Vec::<String>::new(),
            "as the app writes it"
        );
        let mut store = DocumentStore::new_untitled(project.clone());
        let comps = project.get("comps").unwrap().as_object().unwrap();
        for (comp, _) in comps.iter() {
            let open = CompCommand::Open {
                comp_id: comp.to_string(),
            };
            store
                .transact("Open", Origin::Interface, &[open.into()])
                .expect("the kernel takes it");
        }
        let sides =
            [&self.ours, &self.theirs].map(|files| broken(&join(files, &Value::Null).unwrap()));
        let new: Vec<_> = broken(&project)
            .into_iter()
            .filter(|rule| sides.iter().all(|side| !side.contains(rule)))
            .collect();
        assert_eq!(
            new,
            Vec::<String>::new(),
            "conflicts: {:?}",
            merged.conflicts
        );
        project
    }
}

fn differs(a: &Files, b: &Files) -> Vec<String> {
    let keys: HashSet<&String> = a.keys().chain(b.keys()).collect();
    // From where the two part.
    let text = |f: &Files, k: &String| {
        let [this, a, b] = [f, a, b].map(|f| f.get(k).map_or("", |b| str::from_utf8(b).unwrap()));
        let same = a.chars().zip(b.chars()).take_while(|(a, b)| a == b).count();
        this.chars()
            .skip(same.saturating_sub(80))
            .take(200)
            .collect::<String>()
    };
    let mut out: Vec<String> = keys
        .into_iter()
        .filter(|k| a.get(*k) != b.get(*k))
        .map(|k| format!("{k}\n  {:?}\n  {:?}", text(a, k), text(b, k)))
        .collect();
    out.sort();
    out
}

/// Every rule a project breaks, found the long way round.
fn broken(project: &Value) -> HashSet<String> {
    let mut out = HashSet::new();
    let comps = project.get("comps").unwrap().as_object().unwrap();
    let assets = project.get("assets").unwrap();
    let mut shows: HashMap<String, Vec<String>> = HashMap::new();
    let mut seen = HashSet::new();
    for (comp, body) in comps.iter() {
        let layers = body.get("layers").unwrap().as_array().unwrap();
        let text =
            |layer: &Value, key: &str| layer.get(key).and_then(Value::as_str).map(str::to_owned);
        let by_id: HashMap<String, &Value> =
            layers.iter().map(|l| (text(l, "id").unwrap(), l)).collect();
        for layer in layers {
            let id = text(layer, "id").unwrap();
            if !seen.insert(id.clone()) {
                out.insert(format!("{id} is in two places"));
            }
            for key in ["parent", "group", "matteSource"] {
                let Some(to) = text(layer, key).filter(|to| !to.is_empty()) else {
                    continue;
                };
                let Some(target) = by_id.get(&to) else {
                    out.insert(format!("{id}.{key} -> {to}"));
                    continue;
                };
                if key == "group" && text(target, "type").as_deref() != Some("group") {
                    out.insert(format!("{id} is in {to}, no group"));
                }
                let (mut at, mut steps) = (Some(to), 0);
                while let Some(next) = at {
                    if next == id || steps > layers.len() {
                        out.insert(format!("{id}.{key} leads back"));
                        break;
                    }
                    steps += 1;
                    at = by_id.get(&next).and_then(|l| text(l, key));
                }
            }
            if let Some(to) = layer.get("followPath").and_then(|f| text(f, "layerId")) {
                let mut at = Some(to);
                for _ in 0..=layers.len() {
                    let Some(next) = at.clone() else { break };
                    let Some(target) = by_id.get(&next) else {
                        out.insert(format!("{id} follows {next}"));
                        break;
                    };
                    at = target.get("followPath").and_then(|f| text(f, "layerId"));
                }
                if at.is_some_and(|at| by_id.contains_key(&at)) {
                    out.insert(format!("{id} follows itself"));
                }
            }
            for (_, input) in layer
                .get("fx")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|fx| fx.get("inputs")?.as_object())
                .flat_map(Map::iter)
            {
                if let Some(to) = text(input, "layerId").filter(|to| !by_id.contains_key(to)) {
                    out.insert(format!("{id} reads {to}"));
                }
            }
            if let Some(d) = layer.get("d") {
                if let Some(to) = text(d, "comp") {
                    if comps.get(&to).is_none() {
                        out.insert(format!("{id} shows no composition {to}"));
                    }
                    shows.entry(comp.to_string()).or_default().push(to);
                }
                if let Some(to) = text(d, "asset").filter(|to| assets.get(to).is_none()) {
                    out.insert(format!("{id} shows no asset {to}"));
                }
            }
        }
    }
    for comp in shows.keys() {
        let (mut queue, mut reached) = (shows[comp].clone(), HashSet::new());
        while let Some(at) = queue.pop() {
            if at == *comp {
                out.insert(format!("{comp} is inside itself"));
                break;
            }
            if reached.insert(at.clone()) {
                queue.extend(shows.get(&at).cloned().unwrap_or_default());
            }
        }
    }
    out
}

fn at<'v>(project: &'v Value, layer: &str) -> Option<&'v Value> {
    let comps = project.get("comps")?.as_object()?;
    comps
        .iter()
        .flat_map(|(_, comp)| comp.get("layers").and_then(Value::as_array).unwrap())
        .find(|l| l.get("id").and_then(Value::as_str) == Some(layer))
}

fn text(project: &Value, layer: &str, key: &str) -> Option<String> {
    at(project, layer)?.get(key)?.as_str().map(str::to_owned)
}

fn one(merged: &Merged) -> &Conflict {
    let [conflict] = merged.conflicts.as_slice() else {
        panic!("{:#?}", merged.conflicts)
    };
    conflict
}

fn joined(merged: &Merged) -> Value {
    join(&merged.files, &Value::Null).unwrap()
}

// ── A test for each rule ────────────────────────────────────────────────────

#[test]
fn edits_that_do_not_meet_merge_without_a_question() {
    let case = Case::new(
        vec![
            rename("a", "Sky"),
            parent("c", Some("d")),
            into_group("b", Some("g1")),
        ],
        vec![
            set("a", "opacity", 50., 0.),
            matte("d", Some("a")),
            delete("s2"),
            add("main", "new", "solid", "{}"),
        ],
    );
    let (merged, out) = case.check();
    assert_eq!(merged.conflicts, []);
    assert_eq!(text(&out, "a", "name").as_deref(), Some("Sky"));
    assert_eq!(text(&out, "d", "matteSource").as_deref(), Some("a"));
    assert_eq!(text(&out, "b", "group").as_deref(), Some("g1"));
    assert!(at(&out, "s2").is_none() && at(&out, "new").is_some());
}

#[test]
fn parents_that_would_lead_back_are_one_conflict() {
    let case = Case::new(
        vec![parent("a", Some("b"))],
        vec![parent("b", Some("c")), parent("c", Some("a"))],
    );
    let (merged, out) = case.check();
    let conflict = one(&merged);
    assert_eq!(conflict.kind, ConflictKind::Cycle);
    assert_eq!(
        (conflict.composition.as_deref(), conflict.object.as_deref()),
        (Some("Main"), Some("A"))
    );
    assert_eq!(conflict.property.as_deref(), Some("Parent"));
    assert_eq!(conflict.ours.as_ref().and_then(Value::as_str), Some("b"));
    assert_eq!(conflict.said[0].as_deref(), Some("B"));
    assert_eq!(text(&out, "a", "parent").as_deref(), Some("b"));
    assert_eq!(
        (text(&out, "b", "parent"), text(&out, "c", "parent")),
        (None, None)
    );
    let theirs = joined(&case.all(Choice::Theirs));
    assert_eq!(text(&theirs, "a", "parent"), None);
    assert_eq!(text(&theirs, "b", "parent").as_deref(), Some("c"));
    assert_eq!(text(&theirs, "c", "parent").as_deref(), Some("a"));
}

#[test]
fn a_link_that_is_not_taken_leaves_the_layer_where_it_was() {
    let case = Case::new(vec![delete("b")], vec![parent("a", Some("b"))]);
    let (merged, out) = case.check();
    let place = |project: &Value| at(project, "a").unwrap().get("p").cloned();
    let sides = [&case.ours, &case.theirs].map(|side| place(&join(side, &Value::Null).unwrap()));
    assert_ne!(sides[0], sides[1], "the kernel moved it");
    assert_eq!(one(&merged).property.as_deref(), Some("Parent"));
    assert_eq!(place(&out), sides[0]);
    assert_eq!(place(&joined(&case.all(Choice::Theirs))), sides[1]);
}

#[test]
fn groups_inside_each_other_are_one_conflict() {
    let case = Case::new(
        vec![into_group("g1", Some("g2"))],
        vec![into_group("g2", Some("g1"))],
    );
    let (merged, out) = case.check();
    assert_eq!(one(&merged).kind, ConflictKind::Cycle);
    assert_eq!(text(&out, "g1", "group").as_deref(), Some("g2"));
    assert_eq!(text(&out, "g2", "group"), None);
}

#[test]
fn mattes_that_lead_back_or_can_no_longer_be_one_are_a_conflict() {
    let (merged, _) = Case::new(vec![matte("a", Some("b"))], vec![matte("b", Some("a"))]).check();
    assert_eq!(
        (one(&merged).kind, one(&merged).property.as_deref()),
        (ConflictKind::Cycle, Some("Track Matte"))
    );
    let (merged, out) = Case::new(vec![delete("b")], vec![matte("a", Some("b"))]).check();
    assert_eq!(one(&merged).kind, ConflictKind::Missing);
    assert_eq!(text(&out, "a", "matteSource"), None);
}

#[test]
fn paths_that_follow_each_other_are_a_conflict() {
    let (merged, _) = Case::new(vec![follow("s1", "s2")], vec![follow("s2", "s1")]).check();
    assert_eq!(one(&merged).kind, ConflictKind::Cycle);
    let (merged, out) = Case::new(vec![delete("s2")], vec![follow("s1", "s2")]).check();
    assert_eq!(one(&merged).kind, ConflictKind::Missing);
    assert!(at(&out, "s1").unwrap().get("followPath").is_none());
}

#[test]
fn deleting_what_the_other_side_now_uses_is_a_conflict_and_theirs_brings_it_back() {
    for uses in [
        parent("a", Some("b")),
        glow("a", "fx2", Some("b")),
        PropertyCommand::SetExpression {
            layer_id: "a".into(),
            channel: "opacity".into(),
            expression: Some("sample(\"b\", \"opacity\")".into()),
        }
        .into(),
    ] {
        let case = Case::new(vec![delete("b")], vec![uses]);
        let (merged, out) = case.check();
        assert_eq!(one(&merged).kind, ConflictKind::Missing);
        assert!(at(&out, "b").is_none());
        let used = to_canonical_string(at(&out, "a").unwrap());
        assert!(!used.contains(r#""b""#), "{used}");
        let theirs = joined(&case.all(Choice::Theirs));
        assert!(at(&theirs, "b").is_some());
        let used = to_canonical_string(at(&theirs, "a").unwrap());
        assert!(
            used.contains(r#""b""#) || used.contains(r#"\"b\""#),
            "{used}"
        );
    }
}

#[test]
fn a_group_dissolved_while_a_layer_went_in_is_a_conflict() {
    let ungroup = GroupCommand::Ungroup {
        group_ids: vec!["g1".into()],
        time: 0.,
    };
    let mut start = vec![into_group("a", Some("g1"))];
    let case = Case::new(vec![start[0].clone(), ungroup.into()], {
        start.push(into_group("b", Some("g1")));
        start
    });
    let (merged, _) = case.check();
    assert!(!merged.conflicts.is_empty());
}

#[test]
fn an_asset_or_composition_deleted_while_it_was_used_is_a_conflict() {
    let case = Case::new(
        vec![
            MediaCommand::RemoveAsset {
                asset_id: "pic".into(),
            }
            .into(),
        ],
        vec![add("other", "more", "image", r#"{"asset":"pic"}"#)],
    );
    let (merged, out) = case.check();
    assert_eq!(one(&merged).kind, ConflictKind::Missing);
    assert!(at(&out, "more").is_none());
    let theirs = joined(&case.all(Choice::Theirs));
    assert!(at(&theirs, "more").is_some() && theirs.get("assets").unwrap().get("pic").is_some());

    let case = Case::new(
        vec![
            CompCommand::Delete {
                comp_id: "inner".into(),
                fallback: None,
            }
            .into(),
        ],
        vec![add("main", "nest", "precomp", r#"{"comp":"inner"}"#)],
    );
    let (merged, out) = case.check();
    assert_eq!(one(&merged).kind, ConflictKind::Missing);
    assert!(at(&out, "nest").is_none() && at(&out, "in").is_none());
    let theirs = joined(&case.all(Choice::Theirs));
    assert!(at(&theirs, "nest").is_some() && at(&theirs, "in").is_some());
}

#[test]
fn a_composition_inside_itself_is_a_conflict() {
    let case = Case::new(
        vec![add("inner", "x", "precomp", r#"{"comp":"other"}"#)],
        vec![
            add("other", "y", "precomp", r#"{"comp":"inner"}"#),
            rename("a", "Kept"),
        ],
    );
    let (merged, out) = case.check();
    assert_eq!(one(&merged).kind, ConflictKind::Cycle);
    assert!(at(&out, "x").is_some() && at(&out, "y").is_none());
    assert_eq!(text(&out, "a", "name").as_deref(), Some("Kept"));
    let theirs = joined(&case.all(Choice::Theirs));
    assert!(at(&theirs, "x").is_none() && at(&theirs, "y").is_some());
}

fn precompose(id: &str) -> Command {
    CompCommand::Precompose {
        layer_ids: vec![id.into()],
        new_comp_id: "made".into(),
        precomp_layer_id: "holder".into(),
        name: None,
        mode: PrecomposeMode::MoveAll,
        adjust_duration: false,
        size_to_selection: false,
        time: 0.,
    }
    .into()
}

#[test]
fn a_layer_precomposed_while_another_took_it_as_parent_is_a_conflict() {
    let case = Case::new(
        vec![precompose("b")],
        vec![parent("a", Some("b")), rename("b", "Bee")],
    );
    let (merged, out) = case.check();
    assert_eq!(one(&merged).kind, ConflictKind::Missing);
    let name = text(&out, "b", "name");
    assert_eq!(name.as_deref(), Some("Bee"), "an edit follows the layer");
    assert_eq!(text(&out, "a", "parent"), None);
}

#[test]
fn a_layer_precomposed_while_it_took_a_parent_is_a_conflict_that_keeps_its_other_edits() {
    let case = Case::new(
        vec![rename("a", "Sky"), precompose("a")],
        vec![parent("a", Some("b"))],
    );
    let (merged, out) = case.check();
    assert_eq!(
        (one(&merged).kind, one(&merged).property.as_deref()),
        (ConflictKind::Missing, Some("Parent"))
    );
    assert_eq!(text(&out, "a", "parent"), None);
    let theirs = joined(&case.all(Choice::Theirs));
    assert_eq!(text(&theirs, "a", "parent").as_deref(), Some("b"));
    assert_eq!(text(&theirs, "a", "name").as_deref(), Some("Sky"));
}

#[test]
fn the_names_are_the_ones_the_app_shows() {
    let set = |channel: &str, value: f64| set("a", channel, value, 0.);
    let case = Case::new(
        vec![
            set("position.x", 1.),
            set("fx1.radius", 1.),
            rename("a", "Ours"),
        ],
        vec![
            set("position.x", 2.),
            set("fx1.radius", 2.),
            rename("a", "Theirs"),
        ],
    );
    let (merged, _) = case.check();
    let mut names: Vec<_> = merged
        .conflicts
        .iter()
        .map(|c| c.property.clone().unwrap())
        .collect();
    names.sort();
    assert_eq!(names, ["Glow: Radius", "Name", "Position X"]);
}

#[test]
fn a_value_is_said_as_the_app_shows_it() {
    let case = Case::new(
        vec![set("a", "opacity", 80., 0.), set("a", "rotation", 5., 0.)],
        vec![set("a", "opacity", 45., 0.), set("a", "rotation", 12., 0.)],
    );
    let (merged, _) = case.check();
    let mut said: Vec<_> = (merged.conflicts.iter())
        .map(|c| {
            (
                c.property.clone().unwrap(),
                c.said.clone().map(Option::unwrap),
            )
        })
        .collect();
    said.sort();
    let both = |a: &str, b: &str| [a.to_owned(), b.to_owned()];
    assert_eq!(
        said,
        [
            ("Opacity".to_owned(), both("80%", "45%")),
            ("Rotation".to_owned(), both("5°", "12°"))
        ]
    );
}

#[test]
fn how_loud_a_sound_is_is_said_in_decibels() {
    let with = |gain: Option<f64>| {
        let mut store = base();
        apply(&mut store, add("main", "sound", "audio", r#"{"asset":"pic"}"#));
        if let Some(gain) = gain {
            let mut patch = Map::new();
            patch.insert("gain", Value::from(gain));
            let layer_id = "sound".into();
            let time = 0.;
            apply(&mut store, ContentCommand::Set { layer_id, patch, time }.into());
        }
        tree(&value(&store))
    };
    let said = |ours: f64, theirs: f64| {
        let (base, ours, theirs) = (with(None), with(Some(ours)), with(Some(theirs)));
        let (merged, _) = Case { base, ours, theirs }.check();
        let conflict = one(&merged);
        assert_eq!(conflict.property.as_deref(), Some("Volume"));
        conflict.said.clone().map(Option::unwrap)
    };
    assert_eq!(said(0.501, 1.396), ["\u{2212}6 dB", "2.9 dB"]);
    assert_eq!(said(0., 0.99999), ["Silent", "0 dB"], "never minus nothing");
}

#[test]
fn a_place_is_said_by_what_it_comes_after() {
    let to = |index: usize| {
        let layer_id = "c".to_owned();
        vec![
            LayerCommand::Reorder {
                layer_id,
                index,
                time: 0.,
            }
            .into(),
        ]
    };
    let case = Case::new(to(0), to(3));
    let (merged, _) = case.check();
    let [conflict] = merged.conflicts.as_slice() else {
        panic!("{:?}", merged.conflicts)
    };
    let there = parse_bytes(&case.theirs[&conflict.file]).unwrap();
    let there = there.get("layers").unwrap();
    let there: Vec<_> = there
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let at = there.iter().position(|id| *id == "c").unwrap();
    let before = there[at - 1].to_uppercase();
    assert_eq!(
        (
            conflict.object.as_deref(),
            conflict.composition.as_deref(),
            conflict.property.as_deref()
        ),
        (Some("C"), Some("Main"), Some("Order"))
    );
    assert_eq!(
        conflict.said,
        [
            Some("At the front".to_owned()),
            Some(format!("After {before}"))
        ]
    );
}

#[test]
fn an_id_made_on_both_sides_is_two_layers() {
    let case = Case::new(
        vec![add("main", "new", "solid", "{}"), rename("new", "Ours")],
        vec![
            add("main", "new", "solid", "{}"),
            rename("new", "Theirs"),
            parent("c", Some("new")),
        ],
    );
    let merged = case.with(&BTreeMap::new());
    assert_eq!(merged.conflicts, []);
    let out = case.accept(&merged);
    let theirs = text(&out, "c", "parent").unwrap();
    assert!(theirs != "new");
    assert_eq!(text(&out, &theirs, "name").as_deref(), Some("Theirs"));
    assert_eq!(text(&out, "new", "name").as_deref(), Some("Ours"));
}

// ── Random edits ────────────────────────────────────────────────────────────

struct Dice(u64);

impl Dice {
    fn roll(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((z ^ (z >> 31)) % n.max(1) as u64) as usize
    }

    fn pick(&mut self, list: &[String]) -> String {
        list.get(self.roll(list.len())).cloned().unwrap_or_default()
    }
}

/// One command a person could have made next; the kernel may refuse it.
fn edit(project: &Value, dice: &mut Dice) -> Command {
    let comps: Vec<String> = project
        .get("comps")
        .and_then(Value::as_object)
        .unwrap()
        .iter()
        .map(|(id, _)| id.to_string())
        .collect();
    let comp = dice.pick(&comps);
    let empty = Vec::new();
    let layers = project
        .get("comps")
        .and_then(|c| c.get(&comp)?.get("layers")?.as_array())
        .unwrap_or(&empty);
    let ids: Vec<String> = layers
        .iter()
        .filter_map(|l| Some(l.get("id")?.as_str()?.to_owned()))
        .collect();
    let named = |kind: &str| -> Vec<String> {
        let of = layers
            .iter()
            .filter(|l| l.get("type").and_then(Value::as_str) == Some(kind));
        of.filter_map(|l| Some(l.get("id")?.as_str()?.to_owned()))
            .collect()
    };
    let (layer, other) = (dice.pick(&ids), dice.pick(&ids));
    let new = |dice: &mut Dice| format!("n{:x}", dice.roll(usize::MAX));
    let time = dice.roll(8) as f64 * 0.5;
    let channel = ["position.x", "position.y", "opacity", "rotation"][dice.roll(4)].to_owned();
    let keys: Vec<String> = layers
        .iter()
        .find(|l| l.get("id").and_then(Value::as_str) == Some(layer.as_str()))
        .and_then(|l| l.get("p")?.get(&channel)?.get("kf")?.as_array())
        .into_iter()
        .flatten()
        .filter_map(|k| Some(k.get("i")?.as_str()?.to_owned()))
        .collect();
    let threads: Vec<String> = project
        .get("comments")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|t| Some(t.get("id")?.as_str()?.to_owned()))
        .collect();
    match dice.roll(26) {
        0 => rename(&layer, &new(dice)),
        1 | 2 => set(&layer, &channel, dice.roll(100) as f64, time),
        3..=5 => KeyframeCommand::Add {
            layer_id: layer,
            channel,
            time,
            key_id: new(dice),
            value: Some(Value::from(dice.roll(100) as f64)),
        }
        .into(),
        6 => KeyframeCommand::Delete {
            key_ids: vec![dice.pick(&keys)],
        }
        .into(),
        7 => KeyframeCommand::Move {
            key_ids: vec![dice.pick(&keys)],
            delta: 0.5,
        }
        .into(),
        8 => {
            let kind = ["solid", "group", "shape", "null", "audio"][dice.roll(5)];
            add(&comp, &new(dice), kind, "{}")
        }
        9 | 10 => delete(&layer),
        11 | 12 => parent(&layer, (dice.roll(5) > 0).then_some(other.as_str())),
        13 => matte(&layer, (dice.roll(5) > 0).then_some(other.as_str())),
        14 => GroupCommand::Group {
            layer_ids: vec![layer, other],
            group_id: new(dice),
            name: None,
            time,
        }
        .into(),
        15 | 16 => into_group(&layer, Some(&dice.pick(&named("group")))),
        17 => LayerCommand::Reorder {
            layer_id: layer,
            index: dice.roll(ids.len()),
            time,
        }
        .into(),
        18 => CompCommand::Precompose {
            layer_ids: vec![layer, other],
            new_comp_id: new(dice),
            precomp_layer_id: new(dice),
            name: None,
            mode: PrecomposeMode::MoveAll,
            adjust_duration: false,
            size_to_selection: false,
            time,
        }
        .into(),
        19 => add(
            &comp,
            &new(dice),
            "precomp",
            &format!(r#"{{"comp":"{}"}}"#, dice.pick(&comps)),
        ),
        20 => PropertyCommand::SetExpression {
            layer_id: layer,
            channel,
            expression: Some(format!("sample(\"{other}\", \"opacity\")")),
        }
        .into(),
        21 => match dice.roll(4) {
            0 => CompCommand::Delete {
                comp_id: comp,
                fallback: None,
            }
            .into(),
            1 => MediaCommand::RemoveAsset {
                asset_id: "pic".into(),
            }
            .into(),
            2 => add(&comp, &new(dice), "image", r#"{"asset":"pic"}"#),
            _ => CompCommand::Settings {
                comp_id: comp,
                settings: NewComp {
                    name: Some(new(dice)),
                    ..NewComp::default()
                },
            }
            .into(),
        },
        22 => glow(&layer, &new(dice), Some(&other)),
        23 => EffectCommand::Set {
            layer_id: "a".into(),
            effect: "fx1".into(),
            patch: EffectPatch {
                enabled: Some(dice.roll(2) == 0),
                ..EffectPatch::default()
            },
        }
        .into(),
        24 => {
            let shapes = named("shape");
            follow(&dice.pick(&shapes), &dice.pick(&shapes))
        }
        _ if threads.is_empty() => CommentCommand::Add(Box::new(NewComment {
            id: new(dice),
            message_id: new(dice),
            comp: Some(comp),
            time,
            area: [0.; 4],
            layer: Some(layer),
            anchor: None,
            place: None,
            text: "Look".into(),
            author: CommentAuthor::person(),
            at: dice.roll(1000) as f64,
            ink: Vec::new(),
            files: Vec::new(),
        }))
        .into(),
        _ => match dice.roll(2) {
            0 => CommentCommand::Reply {
                id: dice.pick(&threads),
                message_id: new(dice),
                text: "Yes".into(),
                author: CommentAuthor::person(),
                at: dice.roll(1000) as f64,
                files: Vec::new(),
            }
            .into(),
            _ => CommentCommand::SetResolved {
                id: dice.pick(&threads),
                resolved: dice.roll(3) > 0,
                author: CommentAuthor::person(),
                at: dice.roll(1000) as f64,
            }
            .into(),
        },
    }
}

/// Makes up to `count` edits the kernel takes.
fn edits(store: &mut DocumentStore, dice: &mut Dice, count: usize) {
    let mut project = value(store);
    let mut made = 0;
    for _ in 0..count * 6 {
        let command = edit(&project, dice);
        if store
            .transact("Edit", Origin::Interface, &[command])
            .is_err()
        {
            continue;
        }
        made += 1;
        if made == count {
            return;
        }
        project = value(store);
    }
}

fn walk(value: &Value, path: &str, out: &mut BTreeMap<String, String>) {
    match value {
        Value::Object(m) => {
            let auto = m.get("autoBezier").and_then(Value::as_bool) == Some(true);
            for (key, child) in m.iter() {
                if !(auto && (key == "inEase" || key == "outEase")) {
                    walk(child, &format!("{path}/{key}"), out);
                }
            }
        }
        Value::Array(items) => {
            let id = |item: &Value| {
                item.get("id")
                    .or(item.get("i"))?
                    .as_str()
                    .map(str::to_owned)
            };
            if items.iter().all(|item| id(item).is_some()) {
                for item in items {
                    walk(item, &format!("{path}/{}", id(item).unwrap()), out);
                }
            } else if !path.ends_with("/layers") && !path.ends_with("/assets") {
                out.insert(path.to_owned(), to_canonical_string(value));
            }
        }
        _ => {
            out.insert(path.to_owned(), to_canonical_string(value));
        }
    }
}

/// Moves layers about in the open composition, as both sides then do.
fn reorders(store: &mut DocumentStore, dice: &mut Dice, count: usize) {
    for _ in 0..count {
        let project = value(store);
        let comp = project.get("compId").and_then(Value::as_str).unwrap();
        let layers = project.get("comps").unwrap().get(comp).unwrap();
        let layers = layers.get("layers").and_then(Value::as_array).unwrap();
        if layers.is_empty() {
            return;
        }
        let layer = layers[dice.roll(layers.len())].get("id").unwrap();
        let reorder = LayerCommand::Reorder {
            layer_id: layer.as_str().unwrap().to_owned(),
            index: dice.roll(layers.len()),
            time: 0.,
        };
        // Refused where the layer's group doesn't let it go there.
        let _ = store.transact("Reorder", Origin::Interface, &[reorder.into()]);
    }
}

/// A project's values by where they are, records by their id. What follows
/// from the rest (an automatic ease, the order of a list) is left out.
fn leaves(files: &Files) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for (path, bytes) in files {
        // A layer is the same one in another composition.
        let name = match path.split_once("/layers/") {
            Some((_, layer)) => layer,
            None => path,
        };
        walk(&pm_model::json::parse_bytes(bytes).unwrap(), name, &mut out);
        if path != name {
            out.insert(format!("{name}/in"), path.clone());
        }
    }
    out
}

/// What only `side` changed is in the merge. A thread resolved while it was
/// answered is open, and a clip that would be over another gets its own track.
fn nothing_lost(base: &Files, [side, other]: [&Files; 2], merged: &Files) {
    let [b, s, o, m] = [base, side, other, merged].map(leaves);
    let paths: HashSet<&String> = b.keys().chain(s.keys()).chain(o.keys()).collect();
    for path in paths {
        let [b, s, o, m] = [&b, &s, &o, &m].map(|side| side.get(path));
        let status = path.starts_with("comments/")
            && (path.contains("/status") || path.contains("/resolved"));
        let track = path.ends_with(".json/value/track");
        if (s == o || o == b) && !status && !track {
            assert_eq!(m, s, "{path}");
        }
    }
}

/// What was asked about is in `done` as it is on `side`.
fn as_asked(open: &Merged, done: &Files, files: &Files, side: fn(&Conflict) -> &Option<Value>) {
    // A layer is the same one in another composition.
    let named = |files: &Files, file: &str| -> Option<(String, Value)> {
        let own = file.rsplit_once("/layers/").map(|(_, own)| own);
        let (path, bytes) =
            files
                .iter()
                .find(|(path, _)| match (path.rsplit_once("/layers/"), own) {
                    (Some((_, layer)), Some(own)) => layer == own,
                    _ => *path == file,
                })?;
        Some((path.clone(), pm_model::json::parse_bytes(bytes).unwrap()))
    };
    // Compared as `nothing_lost` does.
    let plain = |value: Option<&Value>| {
        let mut out = BTreeMap::new();
        if let Some(value) = value {
            walk(value, "", &mut out);
        }
        out.remove("/value/track");
        out
    };
    let mut places: Vec<(&str, &[PathPart], HashSet<String>)> = Vec::new();
    for conflict in &open.conflicts {
        let value = side(conflict);
        let held = named(done, &conflict.file);
        let at = |path: &[PathPart]| value_at(&held.as_ref()?.1, path).cloned();
        match (conflict.kind, conflict.path.split_last()) {
            (ConflictKind::Moved, None) => {
                let comp = value.as_ref().and_then(Value::as_str).unwrap();
                let (path, _) = held.expect("a layer that moved");
                assert!(path.starts_with(&format!("comps/{comp}/")), "{conflict:#?}");
            }
            (ConflictKind::Moved, Some((id, list))) => {
                let found = places
                    .iter()
                    .position(|(file, at, _)| *file == conflict.file && *at == list);
                let place = found.unwrap_or_else(|| {
                    places.push((&conflict.file, list, HashSet::new()));
                    places.len() - 1
                });
                let named = &mut places[place].2;
                named.insert(id.property_key().as_str().unwrap().to_owned());
                let beside = [&conflict.ours, &conflict.theirs].into_iter().flatten();
                named.extend(beside.filter_map(|v| v.as_str().map(str::to_owned)));
            }
            (ConflictKind::SameTime, Some((_, list))) => {
                let keys = |value: &Option<Value>| match value {
                    Some(Value::Array(keys)) => keys.clone(),
                    value => value.iter().cloned().collect(),
                };
                let id = |key: &Value| PathPart::from(key.get("i").unwrap().as_str().unwrap());
                let wanted = keys(value);
                for key in [&conflict.ours, &conflict.theirs]
                    .into_iter()
                    .flat_map(keys)
                {
                    let path = [list, &[id(&key)]].concat();
                    let want = wanted.iter().find(|k| id(k) == id(&key));
                    assert_eq!(plain(at(&path).as_ref()), plain(want), "{conflict:#?}");
                }
            }
            _ => assert_eq!(
                plain(at(&conflict.path).as_ref()),
                plain(value.as_ref()),
                "{conflict:#?}"
            ),
        }
    }
    for (file, list, names) in places {
        let [done, side] = [done, files].map(|files| {
            let (_, file) = named(files, file).unwrap();
            let items = value_at(&file, list).unwrap().as_array().unwrap().iter();
            let id = |item: &Value| {
                let id = item.get("id").and_then(Value::as_str);
                id.or(item.as_str()).unwrap().to_owned()
            };
            // A group stands with what is in it, whatever was asked.
            let grouped = |id: &String| {
                let layer = named(files, &format!("/layers/{id}.json"));
                layer.is_some_and(|(_, layer)| {
                    let text = |key: &str| layer.get("value")?.get(key)?.as_str();
                    text("type") == Some("group") || text("group").is_some_and(|g| !g.is_empty())
                })
            };
            items.map(id).filter(|id| !grouped(id)).collect::<Vec<_>>()
        });
        let both = |list: &[String]| -> Vec<String> {
            let named =
                |id: &&String| names.contains(*id) && done.contains(id) && side.contains(id);
            list.iter().filter(named).cloned().collect()
        };
        assert_eq!(both(&done), both(&side), "{file}: {names:?}");
    }
}

fn random(
    seeds: std::ops::Range<u64>,
    start: &DocumentStore,
    most: usize,
    moves: usize,
) -> (usize, usize, usize) {
    let (mut clean, mut asked, mut places) = (0, 0, 0);
    let from = value(start);
    for seed in seeds {
        let mut dice = Dice(seed);
        let mut base = DocumentStore::new_untitled(from.clone());
        edits(&mut base, &mut dice, most);
        let base = value(&base);
        let [ours, theirs] = [1, 2].map(|side| {
            let mut store = DocumentStore::new_untitled(base.clone());
            let mut dice = Dice(seed.wrapping_mul(1_000_003).wrapping_add(side));
            let count = 1 + dice.roll(most);
            edits(&mut store, &mut dice, count);
            reorders(&mut store, &mut dice, moves);
            tree(&value(&store))
        });
        let case = Case {
            base: tree(&base),
            ours,
            theirs,
        };
        let started = Instant::now();
        case.with(&BTreeMap::new());
        println!("seed {seed} merged in {:?}", started.elapsed());
        let result = std::panic::catch_unwind(|| {
            let (merged, _) = case.check();
            let (ours, theirs) = (case.all(Choice::Ours), case.all(Choice::Theirs));
            case.accept(&ours);
            case.accept(&theirs);
            as_asked(&merged, &merged.files, &case.ours, |c| &c.ours);
            as_asked(&merged, &ours.files, &case.ours, |c| &c.ours);
            as_asked(&merged, &theirs.files, &case.theirs, |c| &c.theirs);
            // What both added alike has one id.
            let sides = align(&case.base, &case.ours, &case.theirs).unwrap();
            nothing_lost(&case.base, [&sides[0], &sides[1]], &merged.files);
            nothing_lost(&case.base, [&sides[0], &sides[1]], &ours.files);
            nothing_lost(&case.base, [&sides[1], &sides[0]], &theirs.files);
            let mixed = merged.conflicts.iter().enumerate();
            let mixed = mixed.map(|(i, c)| {
                (
                    c.id.clone(),
                    if i % 2 == 0 {
                        Choice::Theirs
                    } else {
                        Choice::Ours
                    },
                )
            });
            case.accept(&case.with(&mixed.collect()));
            let place = |c: &&Conflict| c.kind == ConflictKind::Moved && !c.path.is_empty();
            let places = merged.conflicts.iter().filter(place).count();
            (merged.conflicts.is_empty(), places)
        });
        match result {
            Ok((true, _)) => clean += 1,
            Ok((false, more)) => {
                asked += 1;
                places += more;
            }
            Err(_) => panic!("seed {seed}"),
        }
    }
    (clean, asked, places)
}

macro_rules! random_edits {
    ($($name:ident: $seeds:expr, $most:expr, $moves:expr;)*) => {$(
        #[test]
        fn $name() {
            let (clean, asked, places) = random($seeds, &base(), $most, $moves);
            assert!(clean > 0 && asked > 0, "{clean} without a question, {asked} with");
            assert!($moves == 0 || places > 10, "{places} places");
        }
    )*};
}

// Apart, so they run at the same time.
random_edits! {
    random_few_edits_a: 0..60, 3, 0;
    random_few_edits_b: 1000..1060, 3, 0;
    random_edits_a: 2000..2040, 10, 0;
    random_edits_b: 3000..3040, 10, 0;
    random_many_edits_a: 4000..4015, 40, 0;
    random_many_edits_b: 5000..5015, 40, 0;
    random_moves_a: 6000..6060, 2, 3;
    random_moves_b: 7000..7040, 6, 8;
}

/// Copies of real projects, in the folder `PM_MERGE_PROJECTS` names.
#[test]
#[ignore = "needs PM_MERGE_PROJECTS, a folder of copied projects"]
fn real_projects_edited_on_both_sides() {
    let dir = std::env::var("PM_MERGE_PROJECTS").expect("PM_MERGE_PROJECTS");
    let mut paths: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    paths.sort();
    std::thread::scope(|scope| {
        for path in &paths {
            scope.spawn(move || {
                let store = common::open_store(path);
                let mut project = value(&store);
                pm_model::shared_tree::assign_ids(&mut project);
                let store = DocumentStore::new_untitled(project);
                let (clean, asked, places) = random(0..3, &store, 6, 4);
                println!(
                    "{}: {clean} without a question, {asked} with, {places} places",
                    path.display()
                );
            });
        }
    });
}

/// Both sides have two versions that were brought together before, by each in
/// its own way: whatever they did, one is never taken over the other unasked.
#[test]
fn two_versions_both_have_never_settle_what_the_sides_differ_in() {
    let named = |name: Option<&str>| {
        let mut store = base();
        apply(
            &mut store,
            name.map_or_else(|| delete("b"), |name| rename("b", name)),
        );
        tree(&value(&store))
    };
    let was = tree(&value(&base()));
    for (one, other) in [
        (Some("One"), Some("Other")),
        (None, Some("Other")),
        (Some("One"), None),
    ] {
        let all = [one, other, Some("B"), Some("New")];
        for (ours, theirs) in all
            .iter()
            .flat_map(|ours| all.map(|theirs| (*ours, theirs)))
        {
            let sides = [&named(ours), &named(theirs)];
            let had = common(&was, &named(one), &named(other), sides).unwrap();
            let merged = merge(&had, sides[0], sides[1], &BTreeMap::new()).unwrap();
            let asked = merged.conflicts.len();
            assert_eq!(
                asked,
                usize::from(ours != theirs),
                "{one:?} {other:?}: {ours:?} {theirs:?}"
            );
            assert_eq!(&merged.files, sides[0]);
        }
    }
    // Where the two go together, there is nothing to ask.
    let mut other = base();
    apply(&mut other, rename("a", "Theirs"));
    let other = tree(&value(&other));
    let had = common(&was, &named(Some("One")), &other, [&was, &other]).unwrap();
    assert_eq!(
        had,
        merge(&was, &named(Some("One")), &other, &BTreeMap::new())
            .unwrap()
            .files
    );
}

/// Two versions that took in the same thing, which isn't here, with changes of
/// their own: only what they have alike was surely in it.
#[test]
fn what_nobody_can_tell_was_in_common_is_asked_about() {
    let named = |name: Option<&str>| {
        let mut store = base();
        apply(
            &mut store,
            name.map_or_else(|| delete("b"), |name| rename("b", name)),
        );
        tree(&value(&store))
    };
    let was = tree(&value(&base()));
    let all = [None, Some("B"), Some("One"), Some("Other")].map(|name| (name, named(name)));
    let pairs = || {
        all.iter()
            .flat_map(|one| all.iter().map(move |other| (one, other)))
    };
    for (one, other) in pairs().filter(|(one, other)| (one.0, other.0) != (None, None)) {
        for (ours, theirs) in pairs() {
            let sides = [&ours.1, &theirs.1];
            let had = alike(&was, &one.1, &other.1, sides).unwrap();
            let merged = merge(&had, sides[0], sides[1], &BTreeMap::new()).unwrap();
            let names = format!("{:?} {:?}: {:?} {:?}", one.0, other.0, ours.0, theirs.0);
            let settled = one == other && (ours == one || theirs == one);
            let asked = usize::from(ours != theirs && !settled);
            assert_eq!(merged.conflicts.len(), asked, "{names}");
            let now = if settled && ours == one {
                sides[1]
            } else {
                sides[0]
            };
            assert_eq!(&merged.files, now, "{names}");
        }
    }
}

/// The same with an effect of a layer, which is in a list.
#[test]
fn what_nobody_can_tell_is_asked_about_by_each_thing_in_a_list() {
    let with = |effects: &[&str]| {
        let mut store = base();
        effects
            .iter()
            .for_each(|id| apply(&mut store, glow("a", id, None)));
        tree(&value(&store))
    };
    let (was, more, less) = (with(&[]), with(&["x", "y"]), with(&["x"]));
    for sides in [[&more, &less], [&less, &more]] {
        let had = alike(&was, &more, &less, sides).unwrap();
        let merged = merge(&had, sides[0], sides[1], &BTreeMap::new()).unwrap();
        let conflict = one(&merged);
        assert_eq!(
            (conflict.kind, conflict.path.last()),
            (ConflictKind::Deleted, Some(&"y".into()))
        );
    }
}

/// Whatever the four are, there is a version to merge from, and what the two
/// have alike and only one side has another way now is as that side has it.
#[test]
fn what_nobody_can_tell_never_stops_a_merge() {
    let mut asked = 0;
    for seed in 0..40 {
        let mut dice = Dice(seed);
        let was = base();
        let mut made = |from: &DocumentStore, count: usize| {
            let mut store = DocumentStore::new_untitled(value(from));
            edits(&mut store, &mut dice, count);
            store
        };
        let hidden = made(&was, 4);
        let (one, other) = (made(&hidden, 3), made(&hidden, 3));
        let (ours, theirs) = (made(&one, 3), made(&other, 3));
        let [was, one, other, ours, theirs] =
            [&was, &one, &other, &ours, &theirs].map(|store| tree(&value(store)));
        let had = alike(&was, &one, &other, [&ours, &theirs]).unwrap();
        let merged = merge(&had, &ours, &theirs, &BTreeMap::new()).unwrap();
        joined(&merged);
        let turned = alike(&was, &one, &other, [&theirs, &ours]).unwrap();
        assert_eq!(had, turned, "{seed}");
        let answers = merged
            .conflicts
            .iter()
            .map(|conflict| (conflict.id.clone(), Choice::Theirs));
        joined(&merge(&had, &ours, &theirs, &answers.collect()).unwrap());
        asked += merged.conflicts.len();
    }
    assert!(asked > 10, "{asked}");
}
