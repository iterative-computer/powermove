//! The three-way merge, one rule at a time. Every case is also merged from
//! the other side ([`run`]): nothing but whose is whose may differ.

use std::collections::BTreeMap;

use pm_model::PathPart;
use pm_model::json::{Value, parse};
use pm_model::merge::{Choice, ConflictKind, Merged, merge, put_at, separate, value_at};
use pm_model::shared_tree::{Files, join, split};

const PROJECT: &str = r##"{
  "id": "p", "name": "Film", "compId": "main", "created": 1,
  "params": {"speed": 1, "tint": 2},
  "assetFolders": {"f1": {"id": "f1", "name": "Shots", "parent": null}},
  "assets": {
    "clip": {"id": "clip", "name": "Clip", "kind": "video", "dur": 5, "w": 100, "h": 50, "fingerprint": "x1", "folder": "f1"},
    "logo": {"id": "logo", "name": "Logo", "kind": "image", "w": 10, "h": 10, "fingerprint": "x2"}
  },
  "comments": [{"id": "talk", "comp": "main", "t": 1, "status": "open", "createdAt": 1, "updatedAt": 1,
    "messages": [{"id": "m1", "author": "user", "text": "Too fast", "at": 1}]}],
  "comps": {
    "main": {"id": "main", "name": "Main", "w": 100, "h": 100, "fps": 30, "dur": 10, "bg": "#000",
      "markers": [{"id": "k1", "t": 1, "name": "One"}, {"id": "k2", "t": 5, "name": "Two"}],
      "layers": [
        {"id": "a", "type": "solid", "name": "A", "from": 0, "dur": 10, "parent": null, "blend": "normal",
         "p": {"position.x": 1, "position.y": 2,
               "opacity": {"v": 1, "expr": null, "kf": [
                 {"i": "k0", "t": 0, "v": 0, "e": "linear"}, {"i": "k1", "t": 1, "v": 50, "e": "linear"},
                 {"i": "k2", "t": 2, "v": 100, "e": "linear"}]},
               "scale": {"v": 1, "kf": [], "expr": "sample(\"b\", \"scale\")"}},
         "fx": [{"id": "blur", "type": "blur", "on": true, "p": {"radius": 4, "steps": 2}},
                {"id": "glow", "type": "glow", "on": true, "p": {"radius": 9}}],
         "masks": [], "d": {"color": "#fff"}},
        {"id": "b", "type": "text", "name": "B", "from": 0, "dur": 10, "parent": "a",
         "p": {"position.x": 5}, "fx": [], "masks": [],
         "d": {"text": "Hello", "styles": [{"id": "s1", "start": 0, "end": 2, "p": {"weight": 700}}]}},
        {"id": "c", "type": "solid", "name": "C", "from": 0, "dur": 10, "parent": null, "p": {}, "fx": [], "masks": [], "d": {}},
        {"id": "e", "type": "solid", "name": "E", "from": 0, "dur": 10, "parent": null, "p": {}, "fx": [], "masks": [], "d": {}}
      ]},
    "side": {"id": "side", "name": "Side", "w": 100, "h": 100, "fps": 30, "dur": 10, "bg": "#000", "markers": [],
      "layers": [{"id": "z", "type": "solid", "name": "Z", "from": 0, "dur": 10, "parent": null, "p": {}, "fx": [], "masks": [], "d": {}}]}
  }
}"##;

fn json(text: &str) -> Value {
    parse(text).unwrap_or_else(|_| panic!("not JSON: {text}"))
}

fn path(text: &str) -> Vec<PathPart> {
    text.split('/').map(PathPart::from).collect()
}

/// Writes JSON at a path (an item of a list by its id); `""` removes.
fn put(project: &mut Value, at: &str, value: &str) {
    put_at(project, &path(at), (!value.is_empty()).then(|| json(value)));
}

fn get<'v>(project: &'v Value, at: &str) -> Option<&'v Value> {
    value_at(project, &path(at))
}

fn text(project: &Value, at: &str) -> String {
    get(project, at)
        .map(pm_model::json::to_canonical_string)
        .unwrap_or_default()
}

/// The ids of a list, in order.
fn ids(project: &Value, at: &str) -> String {
    let items = get(project, at).and_then(Value::as_array).unwrap();
    let id = |v: &Value| {
        v.get("id")
            .or(v.get("i"))
            .unwrap()
            .as_str()
            .unwrap()
            .to_owned()
    };
    items.iter().map(id).collect::<Vec<_>>().join(" ")
}

/// Puts a list in this order; a new item is made from the last one, with its
/// id as its name: alike, one of each side's would be one.
fn order(project: &mut Value, at: &str, order: &str) {
    let items = get(project, at).and_then(Value::as_array).unwrap().clone();
    let key = if items[0].get("i").is_some() {
        "i"
    } else {
        "id"
    };
    let next = order.split(' ').map(|id| {
        let found = items
            .iter()
            .find(|i| i.get(key).and_then(Value::as_str) == Some(id));
        found.cloned().unwrap_or_else(|| {
            let mut new = items.last().unwrap().clone();
            let members = new.as_object_mut().unwrap();
            members.insert(key, Value::from(id));
            if members.contains_key("name") {
                members.insert("name", Value::from(id));
            }
            new
        })
    });
    put_at(project, &path(at), Some(Value::Array(next.collect())));
}

fn tree(project: &Value) -> Files {
    let split = split(project).unwrap();
    assert!(
        split.unknown.is_empty(),
        "the test's project has {:?}",
        split.unknown
    );
    split.files
}

struct Case {
    base: Files,
    ours: Files,
    theirs: Files,
}

impl Case {
    fn with(&self, choices: &BTreeMap<String, Choice>) -> Merged {
        merge(&self.base, &self.ours, &self.theirs, choices).unwrap()
    }

    /// The project once every conflict has this answer.
    fn all(&self, choice: Choice) -> Value {
        let open = self.with(&BTreeMap::new());
        let choices = open
            .conflicts
            .iter()
            .map(|c| (c.id.clone(), choice.clone()))
            .collect();
        let merged = self.with(&choices);
        assert_eq!(merged.conflicts, [], "an answered conflict is settled");
        project(&merged)
    }
}

fn project(merged: &Merged) -> Value {
    join(&merged.files, &Value::Null).expect("the merge is a whole project")
}

fn case(ours: impl Fn(&mut Value), theirs: impl Fn(&mut Value)) -> Case {
    let base = json(PROJECT);
    let (mut o, mut t) = (base.clone(), base.clone());
    ours(&mut o);
    theirs(&mut t);
    Case {
        base: tree(&base),
        ours: tree(&o),
        theirs: tree(&t),
    }
}

/// Merges, from both sides.
fn run(ours: impl Fn(&mut Value), theirs: impl Fn(&mut Value)) -> (Case, Merged) {
    let case = case(ours, theirs);
    let merged = case.with(&BTreeMap::new());
    let swapped = Case {
        base: case.base.clone(),
        ours: case.theirs.clone(),
        theirs: case.ours.clone(),
    };
    let other = swapped.with(&BTreeMap::new());
    let sides = |merged: &Merged, swap: bool| {
        let mut all: Vec<_> = merged
            .conflicts
            .iter()
            .map(|c| {
                let (o, t) = if swap {
                    (&c.theirs, &c.ours)
                } else {
                    (&c.ours, &c.theirs)
                };
                (
                    c.id.clone(),
                    c.kind,
                    c.file.clone(),
                    c.path.clone(),
                    c.base.clone(),
                    o.clone(),
                    t.clone(),
                )
            })
            .collect();
        all.sort_by(|a, b| a.0.cmp(&b.0));
        all
    };
    assert_eq!(sides(&merged, false), sides(&other, true));
    let theirs = other
        .conflicts
        .iter()
        .map(|c| (c.id.clone(), Choice::Theirs))
        .collect();
    assert_eq!(
        swapped.with(&theirs).files,
        merged.files,
        "swapped, and theirs taken"
    );
    project(&merged);
    (case, merged)
}

fn clean(ours: impl Fn(&mut Value), theirs: impl Fn(&mut Value)) -> Value {
    let (_, merged) = run(ours, theirs);
    assert_eq!(merged.conflicts, []);
    project(&merged)
}

const A: &str = "comps/main/layers/a";
const LAYERS: &str = "comps/main/layers";

#[test]
fn a_change_on_one_side_is_kept() {
    let out = clean(
        |p| put(p, "comps/main/bg", r##""#111""##),
        |p| {
            put(p, "comps/main/layers/b/name", r#""Title""#);
            put(p, "comps/side/layers/z", "");
            put(p, "name", r#""Reel""#);
        },
    );
    assert_eq!(text(&out, "comps/main/bg"), r##""#111""##);
    assert_eq!(text(&out, "comps/main/layers/b/name"), r#""Title""#);
    assert_eq!(text(&out, "comps/side/layers"), "[]");
    assert_eq!(text(&out, "name"), r#""Reel""#);
}

#[test]
fn fields_of_one_layer_merge_one_by_one() {
    let out = clean(
        |p| {
            put(p, &format!("{A}/p/position.x"), "9");
            put(p, &format!("{A}/fx/blur/p/radius"), "7");
            put(p, "params/speed", "3");
            put(p, "params/ours", "1");
        },
        |p| {
            put(p, &format!("{A}/p/position.y"), "8");
            put(p, &format!("{A}/p/rotation"), "45");
            put(p, &format!("{A}/fx/blur/p/steps"), "6");
            put(p, "params/theirs", "1");
        },
    );
    assert_eq!(text(&out, &format!("{A}/p/position.x")), "9");
    assert_eq!(text(&out, &format!("{A}/p/position.y")), "8");
    assert_eq!(text(&out, &format!("{A}/p/rotation")), "45");
    assert_eq!(
        text(&out, &format!("{A}/fx/blur/p")),
        r#"{"radius":7,"steps":6}"#
    );
    assert_eq!(
        text(&out, "params"),
        r#"{"ours":1,"speed":3,"theirs":1,"tint":2}"#
    );
}

#[test]
fn a_value_changed_two_ways_is_a_conflict_and_blocks_nothing_else() {
    let (case, merged) = run(
        |p| {
            put(p, &format!("{A}/p/position.x"), "9");
            put(p, &format!("{A}/name"), r#""Ours""#);
        },
        |p| {
            put(p, &format!("{A}/p/position.x"), "7");
            put(p, &format!("{A}/p/position.y"), "8");
        },
    );
    let [conflict] = merged.conflicts.as_slice() else {
        panic!("{:?}", merged.conflicts)
    };
    assert_eq!(conflict.kind, ConflictKind::Changed);
    assert_eq!(conflict.file, "comps/main/layers/a.json");
    assert_eq!(conflict.path, path("value/p/position.x"));
    let values =
        [&conflict.base, &conflict.ours, &conflict.theirs].map(|v| v.as_ref().unwrap().as_f64());
    assert_eq!(values, [Some(1.), Some(9.), Some(7.)]);
    assert_eq!(conflict.composition.as_deref(), Some("Main"));
    assert_eq!(conflict.object.as_deref(), Some("Ours"));
    let out = project(&merged);
    assert_eq!(text(&out, &format!("{A}/p/position.x")), "9");
    assert_eq!(text(&out, &format!("{A}/p/position.y")), "8");

    // The choice is still the answer when the same three trees merge again.
    let at = format!("{A}/p/position.x");
    assert_eq!(text(&case.all(Choice::Ours), &at), "9");
    assert_eq!(text(&case.all(Choice::Theirs), &at), "7");
    assert_eq!(text(&case.all(Choice::Value(Value::from(5.))), &at), "5");
}

#[test]
fn what_was_set_by_hand_is_noted_of_both_and_never_asked_about() {
    let note = "comps/main/layers/a/locked_intent";
    let by_hand = |p: &mut Value, notes: &str| put(p, note, notes);
    let (_, merged) = run(
        |p| {
            put(p, "comps/main/layers/a/p/position.x", "10");
            by_hand(
                p,
                r#"{"position.x":{"by":"human","at":5,"t":0},"opacity":{"by":"human","at":5,"t":0}}"#,
            );
        },
        |p| {
            put(p, "comps/main/layers/a/p/position.x", "20");
            by_hand(
                p,
                r#"{"position.x":{"by":"human","at":7,"t":2},"position.y":{"by":"human","at":6,"t":0}}"#,
            );
        },
    );
    let asked: Vec<_> = merged.conflicts.iter().map(|c| c.path.clone()).collect();
    assert_eq!(asked, [path("value/p/position.x")]);
    assert_eq!(
        text(&project(&merged), note),
        r#"{"opacity":{"at":5,"by":"human","t":0},"position.x":{"at":7,"by":"human","t":2},"position.y":{"at":6,"by":"human","t":0}}"#
    );
}

#[test]
fn null_and_absent_say_the_same() {
    let out = clean(
        |p| put(p, "comps/main/layers/a/group", "null"),
        |p| put(p, "comps/main/layers/a/group", "\"g\""),
    );
    assert_eq!(text(&out, "comps/main/layers/a/group"), "\"g\"");
}

#[test]
fn an_unrelated_answer_leaves_the_conflict_open() {
    let (case, merged) = run(|p| put(p, "name", r#""X""#), |p| put(p, "name", r#""Y""#));
    let other = BTreeMap::from([("0".repeat(24), Choice::Theirs)]);
    assert_eq!(case.with(&other), merged);
}

#[test]
fn deleted_on_one_side_and_edited_on_the_other_is_a_conflict() {
    // A layer.
    let (case, merged) = run(
        |p| put(p, A, ""),
        |p| put(p, &format!("{A}/name"), r#""New""#),
    );
    let [conflict] = merged.conflicts.as_slice() else {
        panic!("{:?}", merged.conflicts)
    };
    assert_eq!(
        (conflict.kind, conflict.path.len()),
        (ConflictKind::Deleted, 0)
    );
    assert!(conflict.ours.is_none() && conflict.theirs.is_some());
    assert_eq!(conflict.object.as_deref(), Some("New"));
    assert_eq!(ids(&project(&merged), LAYERS), "b c e");
    let theirs = case.all(Choice::Theirs);
    assert_eq!(ids(&theirs, LAYERS), "a b c e", "back where it was");
    assert_eq!(text(&theirs, &format!("{A}/name")), r#""New""#);
    // An effect.
    let (case, merged) = run(
        |p| put(p, &format!("{A}/fx/blur"), ""),
        |p| put(p, &format!("{A}/fx/blur/p/radius"), "5"),
    );
    assert_eq!(merged.conflicts[0].path, path("value/fx/blur"));
    assert_eq!(ids(&project(&merged), &format!("{A}/fx")), "glow");
    assert_eq!(
        ids(&case.all(Choice::Theirs), &format!("{A}/fx")),
        "blur glow"
    );
    // A keyframe.
    let (_, merged) = run(
        |p| put(p, &format!("{A}/p/opacity/kf/k1"), ""),
        |p| put(p, &format!("{A}/p/opacity/kf/k1/v"), "5"),
    );
    assert_eq!(merged.conflicts[0].path, path("value/p/opacity/kf/k1"));
}

#[test]
fn deleting_what_no_one_changed_or_both_deleted_is_no_conflict() {
    let out = clean(
        |p| put(p, A, ""),
        |p| {
            put(p, A, "");
            put(p, "comps/main/layers/c", "");
        },
    );
    assert_eq!(ids(&out, LAYERS), "b e");
}

#[test]
fn inserts_moves_and_deletes_of_both_sides_survive_in_one_order() {
    let out = clean(
        |p| order(p, LAYERS, "e a x b c"),
        |p| order(p, LAYERS, "a y b e"),
    );
    // e to the front, x and y after a, c gone.
    assert_eq!(ids(&out, LAYERS), "e a x y b");
    let fx = format!("{A}/fx");
    let out = clean(
        |p| order(p, &fx, "glow blur"),
        |p| order(p, &fx, "blur glow last"),
    );
    assert_eq!(ids(&out, &fx), "glow blur last");
}

#[test]
fn one_item_moved_to_two_places_is_a_conflict() {
    let (case, merged) = run(
        |p| order(p, LAYERS, "b c a e"),
        |p| order(p, LAYERS, "b c e a"),
    );
    let [conflict] = merged.conflicts.as_slice() else {
        panic!("{:?}", merged.conflicts)
    };
    assert_eq!(
        (conflict.kind, conflict.path.clone()),
        (ConflictKind::Moved, path("layers/a"))
    );
    assert_eq!(ids(&project(&merged), LAYERS), "b c a e");
    assert_eq!(ids(&case.all(Choice::Theirs), LAYERS), "b c e a");
}

#[test]
fn an_item_at_one_position_beside_different_items_is_a_conflict_either_side_can_win() {
    let (case, merged) = run(
        |p| order(p, LAYERS, "x e a b c"),
        |p| order(p, LAYERS, "a e b c"),
    );
    let [conflict] = merged.conflicts.as_slice() else {
        panic!("{:?}", merged.conflicts)
    };
    assert_eq!(
        (conflict.kind, conflict.path.clone()),
        (ConflictKind::Moved, path("layers/e"))
    );
    assert_eq!(ids(&project(&merged), LAYERS), "x e a b c");
    assert_eq!(ids(&case.all(Choice::Ours), LAYERS), "x e a b c");
    assert_eq!(ids(&case.all(Choice::Theirs), LAYERS), "x a e b c");
    assert_eq!(
        [&conflict.base, &conflict.ours, &conflict.theirs],
        [
            &Some(Value::from("c")),
            &Some(Value::Null),
            &Some(Value::from("a"))
        ]
    );
}

/// Every order of four layers against every other, with one added or deleted
/// on some: what was asked about stands as it does on the side that was taken.
#[test]
fn a_place_is_the_one_of_the_side_that_was_taken() {
    let mut orders: Vec<Vec<&str>> = vec![Vec::new()];
    for id in ["a", "b", "c", "e"] {
        let longer = orders.iter().flat_map(|order| {
            (0..=order.len()).map(move |i| {
                let mut order = order.clone();
                order.insert(i, id);
                order
            })
        });
        orders = longer.collect();
    }
    let vary = |order: &[&str], how: usize, new: &'static str| {
        let mut order = order.to_vec();
        match how {
            0 => {}
            1 => order.insert(0, new),
            2 => order.insert(2, new),
            how => order.retain(|id| *id != ["a", "c"][how - 3]),
        }
        order.join(" ")
    };
    let mut asked = 0;
    let pairs = orders
        .iter()
        .flat_map(|o| orders.iter().map(move |t| (o, t)));
    for (n, (o, t)) in pairs.enumerate() {
        let (o, t) = (vary(o, n % 5, "x"), vary(t, n / 5 % 4, "y"));
        // Changed, so whether `c` stays is a question where it was deleted.
        let (case, merged) = run(
            |p| order(p, LAYERS, &o),
            |p| {
                order(p, LAYERS, &t);
                put(p, "comps/main/layers/c/name", r#""Changed""#);
            },
        );
        let moved = merged
            .conflicts
            .iter()
            .filter(|c| c.kind == ConflictKind::Moved);
        let mut named: Vec<String> = Vec::new();
        for conflict in moved {
            asked += 1;
            named.push(conflict.path[1].property_key().as_str().unwrap().to_owned());
            let beside = [&conflict.ours, &conflict.theirs].into_iter().flatten();
            named.extend(beside.filter_map(|v| v.as_str().map(str::to_owned)));
        }
        for (side, out) in [
            (&o, case.all(Choice::Ours)),
            (&t, case.all(Choice::Theirs)),
            (&o, project(&merged)),
        ] {
            let out = ids(&out, LAYERS);
            let both = |list: &str| -> Vec<String> {
                let on = |list: &str, id: &str| list.split(' ').any(|i| i == id);
                list.split(' ')
                    .filter(|id| on(&out, id) && on(side, id) && named.iter().any(|n| n == id))
                    .map(str::to_owned)
                    .collect()
            };
            assert_eq!(both(&out), both(side), "{o} | {t} -> {out}");
        }
    }
    assert!(asked > 100, "{asked} asked");
}

#[test]
fn keyframes_merge_by_id_in_time_order() {
    let kf = format!("{A}/p/opacity/kf");
    let out = clean(
        |p| {
            put(
                p,
                &format!("{kf}/n1"),
                r#"{"i":"n1","t":0.5,"v":3,"e":"linear"}"#,
            );
            put(p, &format!("{kf}/k1/v"), "60");
        },
        |p| {
            put(
                p,
                &format!("{kf}/n2"),
                r#"{"i":"n2","t":1.5,"v":4,"e":"linear"}"#,
            );
            put(p, &format!("{kf}/k1/e"), r#""hold""#);
            put(p, &format!("{kf}/k2"), "");
        },
    );
    assert_eq!(ids(&out, &kf), "k0 n1 k1 n2");
    assert_eq!(
        text(&out, &format!("{kf}/k1")),
        r#"{"e":"hold","i":"k1","t":1,"v":60}"#
    );
}

#[test]
fn two_keyframes_at_one_time_are_a_conflict() {
    let kf = format!("{A}/p/opacity/kf");
    let key = |id: &str, v: i32| format!(r#"{{"i":"{id}","t":1.5,"v":{v},"e":"linear"}}"#);
    // Two new ones.
    let (case, merged) = run(
        |p| put(p, &format!("{kf}/n1"), &key("n1", 3)),
        |p| put(p, &format!("{kf}/n2"), &key("n2", 4)),
    );
    let [conflict] = merged.conflicts.as_slice() else {
        panic!("{:?}", merged.conflicts)
    };
    assert_eq!(conflict.kind, ConflictKind::SameTime);
    assert_eq!(ids(&project(&merged), &kf), "k0 k1 n1 k2");
    assert_eq!(ids(&case.all(Choice::Theirs), &kf), "k0 k1 n2 k2");
    // One moved onto where the other side made one.
    let (case, merged) = run(
        |p| put(p, &format!("{kf}/k1/t"), "1.5"),
        |p| put(p, &format!("{kf}/n2"), &key("n2", 4)),
    );
    assert_eq!(merged.conflicts.len(), 1);
    assert_eq!(ids(&project(&merged), &kf), "k0 k1 k2");
    let theirs = case.all(Choice::Theirs);
    assert_eq!(
        (
            ids(&theirs, &kf).as_str(),
            text(&theirs, &format!("{kf}/k1/t")).as_str()
        ),
        ("k0 k1 n2 k2", "1")
    );
    // The same key made twice is one key.
    let out = clean(
        |p| put(p, &format!("{kf}/n1"), &key("n1", 3)),
        |p| put(p, &format!("{kf}/n2"), &key("n2", 3)),
    );
    assert_eq!(ids(&out, &kf), "k0 k1 n1 k2");
}

#[test]
fn a_property_animated_on_one_side_and_set_on_the_other_is_one_conflict() {
    let at = format!("{A}/p/position.x");
    let (_, merged) = run(
        |p| {
            put(
                p,
                &at,
                r#"{"v":1,"expr":null,"kf":[{"i":"q","t":0,"v":3}]}"#,
            )
        },
        |p| put(p, &at, "4"),
    );
    assert_eq!(merged.conflicts.len(), 1);
    assert_eq!(merged.conflicts[0].path, path("value/p/position.x"));
}

#[test]
fn an_id_made_on_both_sides_is_renamed_on_theirs_with_what_refers_to_it() {
    let layer = |name: &str| {
        format!(
            r#"{{"id":"new","type":"solid","name":"{name}","from":0,"dur":1,"parent":null,"p":{{}},"fx":[],"masks":[],"d":{{}}}}"#
        )
    };
    let case = case(
        |p| put(p, "comps/main/layers/new", &layer("Ours")),
        |p| {
            put(p, "comps/main/layers/new", &layer("Theirs"));
            put(p, "comps/main/layers/c/parent", r#""new""#);
            put(p, "comps/main/layers/c/matteSource", r#""new""#);
            put(
                p,
                &format!("{A}/p/scale/expr"),
                r#""sample(\"new\", \"scale\") + sample('b', 'x')""#,
            );
        },
    );
    let merged = case.with(&BTreeMap::new());
    assert_eq!(merged.conflicts, []);
    let out = project(&merged);
    let layers = ids(&out, LAYERS);
    let new = layers
        .split(' ')
        .find(|id| id.starts_with("new") && *id != "new")
        .unwrap();
    assert_eq!(text(&out, "comps/main/layers/new/name"), r#""Ours""#);
    assert_eq!(
        text(&out, &format!("comps/main/layers/{new}/name")),
        r#""Theirs""#
    );
    assert_eq!(
        text(&out, "comps/main/layers/c/parent"),
        format!("\"{new}\"")
    );
    assert_eq!(
        text(&out, "comps/main/layers/c/matteSource"),
        format!("\"{new}\"")
    );
    let expr = get(&out, &format!("{A}/p/scale/expr"))
        .unwrap()
        .as_str()
        .unwrap();
    assert_eq!(
        expr,
        format!("sample(\"{new}\", \"scale\") + sample('b', 'x')")
    );
    // The same id every time, and nothing more to rename.
    assert_eq!(case.with(&BTreeMap::new()), merged);
    let apart = separate(&case.base, &case.ours, &case.theirs).unwrap();
    assert_eq!(&separate(&case.base, &case.ours, &apart).unwrap(), &apart);
}

#[test]
fn compositions_assets_effects_and_folders_made_twice_are_all_kept() {
    let made = |name: &str| {
        let name = name.to_owned();
        move |p: &mut Value| {
            put(
                p,
                "comps/twin",
                &format!(
                    r#"{{"id":"twin","name":"{name}","w":1,"h":1,"fps":30,"dur":1,"markers":[],"layers":[
                {{"id":"in","type":"solid","name":"{name}","p":{{}},"fx":[],"masks":[],"d":{{}}}}]}}"#
                ),
            );
            put(
                p,
                "assets/twin",
                &format!(r#"{{"id":"twin","name":"{name}","kind":"image","folder":"ft"}}"#),
            );
            put(
                p,
                "assetFolders/ft",
                &format!(r#"{{"id":"ft","name":"{name}","parent":null}}"#),
            );
            put(
                p,
                &format!("{A}/fx/twin"),
                &format!(r#"{{"id":"twin","type":"{name}","on":true,"p":{{}}}}"#),
            );
            let user = format!("comps/main/layers/{name}");
            put(
                p,
                &user,
                &format!(
                    r#"{{"id":"{name}","type":"comp","name":"u","p":{{}},"fx":[],"masks":[],
                "smartControls":[{{"layer":"a","path":"twin.radius","label":"R"}}],
                "d":{{"comp":"twin","asset":"twin"}}}}"#
                ),
            );
        }
    };
    let case = case(made("ours"), made("theirs"));
    let merged = case.with(&BTreeMap::new());
    assert_eq!(merged.conflicts, []);
    let out = project(&merged);
    let user = |at: &str| {
        get(&out, &format!("comps/main/layers/theirs/{at}"))
            .unwrap()
            .as_str()
            .unwrap()
            .to_owned()
    };
    let (comp, asset) = (user("d/comp"), user("d/asset"));
    assert!(comp != "twin" && asset != "twin");
    assert_eq!(text(&out, &format!("comps/{comp}/name")), r#""theirs""#);
    assert_eq!(
        get(&out, &format!("comps/{comp}/layers"))
            .unwrap()
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(text(&out, "comps/twin/name"), r#""ours""#);
    assert_eq!(text(&out, &format!("assets/{asset}/name")), r#""theirs""#);
    let folder = get(&out, &format!("assets/{asset}/folder"))
        .unwrap()
        .as_str()
        .unwrap();
    assert_eq!(
        text(&out, &format!("assetFolders/{folder}/name")),
        r#""theirs""#
    );
    let controls = get(&out, "comps/main/layers/theirs/smartControls")
        .unwrap()
        .as_array()
        .unwrap();
    let effect = controls[0]
        .get("path")
        .unwrap()
        .as_str()
        .unwrap()
        .strip_suffix(".radius")
        .unwrap();
    assert_eq!(text(&out, &format!("{A}/fx/{effect}/type")), r#""theirs""#);
}

/// What refers to one of the two refers to the one that is left, which makes
/// more of them alike.
#[test]
fn what_both_sides_made_alike_is_one() {
    let made = |side: &'static str| {
        move |p: &mut Value| {
            let put = |p: &mut Value, at: &str, value: String| put(p, at, &value);
            let folder = format!(r#"{{"id":"{side}f","name":"New","parent":null}}"#);
            put(p, &format!("assetFolders/{side}f"), folder);
            let asset =
                format!(r#"{{"id":"{side}a","name":"N","kind":"image","folder":"{side}f"}}"#);
            put(p, &format!("assets/{side}a"), asset);
            let comp = format!(
                r#"{{"id":"{side}c","name":"N","w":1,"h":1,"fps":30,"dur":1,"markers":[],"layers":[
                {{"id":"{side}in","type":"image","name":"In","p":{{}},"fx":[],"masks":[],"d":{{"asset":"{side}a"}}}}]}}"#
            );
            put(p, &format!("comps/{side}c"), comp);
            let shown = format!(
                r#"{{"id":"{side}l","type":"precomp","name":"L","p":{{}},"fx":[],"masks":[],"d":{{"comp":"{side}c"}}}}"#
            );
            put(p, &format!("comps/main/layers/{side}l"), shown);
            let effect =
                format!(r#"{{"id":"{side}x","type":"glow","on":true,"p":{{"radius":3}}}}"#);
            put(p, &format!("{A}/fx/{side}x"), effect);
            let marker = format!(r#"{{"id":"{side}m","t":7,"name":"Here"}}"#);
            put(p, &format!("comps/main/markers/{side}m"), marker);
        }
    };
    let out = clean(made("m"), made("n"));
    assert_eq!(
        ids(&out, LAYERS)
            .split(' ')
            .filter(|id| id.ends_with('l'))
            .count(),
        1
    );
    assert_eq!(text(&out, "comps/main/layers/ml/d/comp"), r#""mc""#);
    assert_eq!(text(&out, "comps/mc/layers/min/d/asset"), r#""ma""#);
    assert_eq!(text(&out, "assets/ma/folder"), r#""mf""#);
    for gone in ["comps/nc", "assets/na", "assetFolders/nf"] {
        assert!(get(&out, gone).is_none(), "{gone}");
    }
    assert_eq!(ids(&out, &format!("{A}/fx")), "blur glow mx");
    assert_eq!(ids(&out, "comps/main/markers"), "k1 k2 mm");

    // One side's own two stay two.
    let two = |p: &mut Value| {
        for id in ["m1", "m2"] {
            put(
                p,
                &format!("{A}/fx/{id}"),
                &format!(r#"{{"id":"{id}","type":"glow","on":true,"p":{{"radius":3}}}}"#),
            );
        }
    };
    assert_eq!(
        ids(&clean(two, |_| {}), &format!("{A}/fx")),
        "blur glow m1 m2"
    );
    let one = made("n");
    let fx = ids(&clean(two, one), &format!("{A}/fx"));
    assert_eq!(fx, "blur glow m1 m2");
}

#[test]
fn a_comment_answered_while_it_was_resolved_is_open_with_both() {
    let out = clean(
        |p| {
            put(p, "comments/talk/status", r#""resolved""#);
            put(p, "comments/talk/resolvedAt", "5");
            put(p, "comments/talk/resolvedBy", r#""user""#);
            put(p, "comments/talk/updatedAt", "5");
            put(
                p,
                "comments/talk/messages/m2",
                r#"{"id":"m2","author":"user","text":"Done","at":4}"#,
            );
        },
        |p| {
            put(
                p,
                "comments/talk/messages/m3",
                r#"{"id":"m3","author":"user","text":"Still fast","at":3}"#,
            );
            put(p, "comments/talk/updatedAt", "3");
        },
    );
    assert_eq!(ids(&out, "comments/talk/messages"), "m1 m3 m2");
    assert_eq!(text(&out, "comments/talk/status"), r#""open""#);
    assert!(get(&out, "comments/talk/resolvedAt").is_none());
    assert_eq!(text(&out, "comments/talk/updatedAt"), "5");
    // Resolved, and nothing new said: it stays resolved.
    let out = clean(
        |p| put(p, "comments/talk/status", r#""resolved""#),
        |p| put(p, "comments/talk/box", "[1,2]"),
    );
    assert_eq!(text(&out, "comments/talk/status"), r#""resolved""#);
}

#[test]
fn text_and_its_styles_are_chosen_together() {
    let b = "comps/main/layers/b/d";
    let (case, merged) = run(
        |p| put(p, &format!("{b}/text"), r#""Goodbye""#),
        |p| put(p, &format!("{b}/styles/s1/end"), "4"),
    );
    assert_eq!(merged.conflicts.len(), 1);
    let out = project(&merged);
    assert_eq!(
        (
            text(&out, &format!("{b}/text")),
            text(&out, &format!("{b}/styles/s1/end"))
        ),
        (r#""Goodbye""#.into(), "2".into())
    );
    let out = case.all(Choice::Theirs);
    assert_eq!(
        (
            text(&out, &format!("{b}/text")),
            text(&out, &format!("{b}/styles/s1/end"))
        ),
        (r#""Hello""#.into(), "4".into())
    );
}

#[test]
fn a_composition_deleted_while_it_was_edited_is_one_conflict() {
    let (case, merged) = run(
        |p| put(p, "comps/side", ""),
        |p| {
            put(p, "comps/side/layers/z/name", r#""Zed""#);
            put(p, "comps/side/bg", r##""#123""##);
        },
    );
    let [conflict] = merged.conflicts.as_slice() else {
        panic!("{:?}", merged.conflicts)
    };
    assert_eq!(
        (conflict.kind, conflict.object.as_deref()),
        (ConflictKind::Deleted, Some("Side"))
    );
    assert!(get(&project(&merged), "comps/side").is_none());
    assert_eq!(
        text(&case.all(Choice::Theirs), "comps/side/layers/z/name"),
        r#""Zed""#
    );
    let out = clean(
        |p| put(p, "comps/side", ""),
        |p| put(p, "comps/main/bg", r##""#123""##),
    );
    assert!(get(&out, "comps/side").is_none());
}

#[test]
fn a_project_keeps_a_composition() {
    let (case, merged) = run(
        |p| put(p, "comps/side", ""),
        |p| {
            put(p, "comps/main", "");
            put(p, "compId", r#""side""#);
        },
    );
    assert_eq!(merged.conflicts.len(), 1);
    assert!(get(&project(&merged), "comps/main").is_some());
    assert!(get(&case.all(Choice::Theirs), "comps/side").is_some());
}

/// Moves a layer into `side`.
fn nest(p: &mut Value, id: &str) {
    let layer = text(p, &format!("comps/main/layers/{id}"));
    put(p, &format!("comps/main/layers/{id}"), "");
    put(p, &format!("comps/side/layers/{id}"), &layer);
}

#[test]
fn a_layer_moved_to_another_composition_keeps_edits_made_meanwhile() {
    let out = clean(
        |p| nest(p, "c"),
        |p| put(p, "comps/main/layers/c/name", r#""See""#),
    );
    assert_eq!(ids(&out, LAYERS), "a b e");
    assert_eq!(ids(&out, "comps/side/layers"), "z c");
    assert_eq!(text(&out, "comps/side/layers/c/name"), r#""See""#);
}

/// Ours renamed the clip; theirs did as given, and has no small copy of it.
fn case_with_proxy(theirs: impl Fn(&mut Value)) -> Case {
    let mut case = case(|p| put(p, "assets/clip/name", r#""Take 2""#), theirs);
    for files in [&mut case.base, &mut case.ours] {
        let file = files.get_mut("assets/clip.json").unwrap();
        let mut value = pm_model::json::parse_bytes(file).unwrap();
        let proxy = json(r#"{"length":1,"sha256":"0"}"#);
        put_at(&mut value, &path("proxy"), Some(proxy));
        *file = pm_model::merge::write(&value);
    }
    case
}

#[test]
fn an_asset_relinked_on_one_side_keeps_what_the_other_said_of_it() {
    let relink = |print: &'static str, w: &'static str| {
        move |p: &mut Value| {
            put(p, "assets/clip/fingerprint", print);
            put(p, "assets/clip/w", w);
        }
    };
    let out = clean(relink(r#""y""#, "640"), |p| {
        put(p, "assets/clip/name", r#""Take 2""#);
        put(p, "assets/clip/poster", r#""made here""#);
    });
    assert_eq!(
        text(&out, "assets/clip"),
        r#"{"dur":5,"fingerprint":"y","folder":"f1","h":50,"id":"clip","kind":"video","name":"Take 2","w":640}"#
    );
    let (case, merged) = run(relink(r#""y""#, "640"), relink(r#""z""#, "720"));
    assert_eq!(merged.conflicts.len(), 1);
    assert_eq!(text(&case.all(Choice::Theirs), "assets/clip/w"), "720");
    // A Mac that hasn't made the small copy doesn't take it from the others.
    let small = |p: &mut Value| put(p, "assets/clip/poster", r#""s""#);
    let mut case = case_with_proxy(small);
    for _ in 0..2 {
        let merged = case.with(&BTreeMap::new());
        let clip = String::from_utf8_lossy(&merged.files["assets/clip.json"]).into_owned();
        assert!(clip.contains("proxy") && clip.contains("Take 2"), "{clip}");
        std::mem::swap(&mut case.ours, &mut case.theirs);
    }
    // Facts each Mac found for itself about one file aren't a question.
    let out = clean(
        |p| put(p, "assets/clip/poster", r#""b""#),
        |p| put(p, "assets/clip/poster", r#""a""#),
    );
    assert_eq!(text(&out, "assets/clip/poster"), r#""a""#);
}

#[test]
fn assets_added_on_both_sides_are_all_listed() {
    let add = |id: &'static str| {
        move |p: &mut Value| {
            put(
                p,
                &format!("assets/{id}"),
                &format!(r#"{{"id":"{id}","name":"{id}","kind":"image"}}"#),
            )
        }
    };
    let out = clean(add("one"), add("two"));
    assert_eq!(
        out.get("assets")
            .unwrap()
            .as_object()
            .unwrap()
            .iter()
            .count(),
        4
    );
}

#[test]
fn the_lock_files_pass_through() {
    let mut case = case(
        |p| put(p, "name", r#""X""#),
        |p| put(p, "color", r#""red""#),
    );
    let lock = |text: &str| text.as_bytes().to_vec();
    case.base.insert("extensions.lock".into(), lock("1"));
    case.ours.insert("extensions.lock".into(), lock("1"));
    case.theirs.insert("extensions.lock".into(), lock("2"));
    case.ours.insert("fonts.lock".into(), lock("f"));
    let merged = case.with(&BTreeMap::new());
    assert_eq!(merged.conflicts, []);
    assert_eq!(merged.files["extensions.lock"], lock("2"));
    assert_eq!(merged.files["fonts.lock"], lock("f"));
}

#[test]
fn a_file_that_does_not_belong_is_refused() {
    let mut case = case(
        |p| put(p, "name", r#""X""#),
        |p| put(p, "color", r#""red""#),
    );
    case.theirs
        .insert("comps/main/notes.txt".into(), b"x".to_vec());
    assert!(merge(&case.base, &case.ours, &case.theirs, &BTreeMap::new()).is_err());
    case.theirs.remove("comps/main/notes.txt");
    case.theirs.insert("project.json".into(), b"[".to_vec());
    assert!(merge(&case.base, &case.ours, &case.theirs, &BTreeMap::new()).is_err());
}
