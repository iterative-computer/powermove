//! Work that must not grow with what a frame does not read, asserted on
//! deterministic counts (`pm-perf`), and the kept answers behind it compared
//! with a fresh evaluator's after edits.

use std::sync::Arc;

use pm_eval::groups::Span;
use pm_eval::{
    Comp, CompiledExpression, Evaluator, ExprContext, ExprError, ExpressionEngine, JsValue, Scope,
    js_sem, node,
};
use pm_model::json::{Value, parse};
use pm_model::{Document, JsString, Node, Patch, PathPart};
use pm_perf::Counter;

fn doc(layers: &[String]) -> Document {
    let text = format!(
        r#"{{"id":"P","compId":"C","w":640,"h":360,"fps":30,"dur":10,"layers":[{}],"comps":{{}},"params":{{}}}}"#,
        layers.join(",")
    );
    Document::new(Some(parse(&text).unwrap()), 1)
}

/// What `work` adds to `counter` on this thread.
fn counted<T>(counter: Counter, work: impl FnOnce() -> T) -> (u64, T) {
    let before = pm_perf::snapshot();
    let out = work();
    (pm_perf::snapshot().since(&before).get(counter), out)
}

fn path(parts: &[&str]) -> Vec<PathPart> {
    parts
        .iter()
        .map(|part| match part.parse::<usize>() {
            Ok(index) => index.into(),
            Err(_) => (*part).into(),
        })
        .collect()
}

/// `groups` groups of `members` solids, each group fading in over half a
/// second, then `padding` layers outside every group that are never active.
fn grouped(groups: usize, members: usize, padding: usize) -> Vec<String> {
    let mut layers = Vec::new();
    for g in 0..groups {
        layers.push(format!(
            r#"{{"id":"g{g}","type":"group","from":0,"dur":10,"on":true,"p":{{}},"transitionIn":{{"type":"fade","dur":0.5}}}}"#
        ));
        for m in 0..members {
            layers.push(format!(
                r#"{{"id":"g{g}m{m}","type":"solid","group":"g{g}","from":{},"dur":2,"on":true,"p":{{}}}}"#,
                g as f64 / 100.0 + m as f64 / 10.0
            ));
        }
    }
    for p in 0..padding {
        layers.push(format!(
            r#"{{"id":"p{p}","type":"solid","from":100,"dur":1,"on":true,"p":{{}}}}"#
        ));
    }
    layers
}

/// Every group's transition at `time`, asked as often as a frame's plan
/// asks it.
fn transitions(ev: &mut Evaluator, d: &Document, time: f64) -> Vec<Option<(bool, f64)>> {
    let comp = Comp::resolve(d, "C").unwrap();
    let mut scope = Scope::open(ev, &comp);
    let known = |_: &JsString| true;
    let mut out = Vec::new();
    for layer in comp.layers() {
        if !node::is_str(layer.get("type"), "group") {
            continue;
        }
        for _ in 0..4 {
            let active = scope.active_transition(layer, time, &known).unwrap();
            out.push(active.map(|t| (t.edge_in, t.progress)));
        }
    }
    out
}

#[test]
fn group_transitions_read_their_members_whatever_else_the_composition_holds() {
    let mut reads = Vec::new();
    let mut answers = Vec::new();
    for padding in [0, 16_000] {
        let d = doc(&grouped(48, 20, padding));
        let mut ev = Evaluator::new();
        let (first, at_first) =
            counted(Counter::GroupSpanLayers, || transitions(&mut ev, &d, 0.25));
        assert!(at_first.iter().any(Option::is_some));
        // The spans are kept: the next frame reads no layer for them.
        let (second, _) = counted(Counter::GroupSpanLayers, || transitions(&mut ev, &d, 0.3));
        assert_eq!(second, 0);
        reads.push(first);
        answers.push(at_first);
    }
    // Every layer once to index the groups, then each group's 20 members.
    assert_eq!(reads[0], 48 * 21 + 48 * 20);
    // The added layers are read once each, not once per group and call.
    assert_eq!(reads[1] - reads[0], 16_000);
    assert_eq!(answers[0], answers[1]);
}

/// A group's span and transition by `kept` and by an evaluator that has
/// seen nothing, which must agree.
fn spans(kept: &mut Evaluator, d: &Document) -> Vec<(Span, Vec<Option<(bool, f64)>>)> {
    let read = |ev: &mut Evaluator| {
        let comp = Comp::resolve(d, "C").unwrap();
        let mut scope = Scope::open(ev, &comp);
        let known = |_: &JsString| true;
        let mut out = Vec::new();
        for layer in comp.layers() {
            let span = scope.group_span(layer).unwrap();
            let edges = [0.25, 2.25, 4.25]
                .map(|t| scope.active_transition(layer, t, &known).unwrap())
                .map(|active| active.map(|t| (t.edge_in, t.progress)));
            out.push((span, edges.to_vec()));
        }
        out
    };
    let found = read(kept);
    assert_eq!(found, read(&mut Evaluator::new()));
    found
}

#[test]
fn kept_group_spans_follow_every_edit_they_read() {
    let fade = r#""transitionIn":{"type":"fade","dur":0.5}"#;
    let mut d = doc(&[
        format!(r#"{{"id":"g","type":"group","from":0,"dur":10,{fade}}}"#),
        r#"{"id":"a","type":"solid","group":"g","from":0,"dur":2}"#.into(),
        r#"{"id":"h","type":"group","group":"g","from":0,"dur":10}"#.into(),
        r#"{"id":"b","type":"solid","group":"h","from":4,"dur":3}"#.into(),
        format!(r#"{{"id":"k","type":"group","from":0,"dur":10,{fade}}}"#),
        r#"{"id":"c","type":"solid","group":"k","from":0.5,"dur":1}"#.into(),
        r#"{"id":"e","type":"group","from":0,"dur":10}"#.into(),
    ]);
    let mut kept = Evaluator::new();
    let mut last = spans(&mut kept, &d);
    assert_eq!(
        last[0].0,
        Span {
            from: 0.0,
            dur: 7.0
        }
    );
    assert_eq!(
        last[4].0,
        Span {
            from: 0.5,
            dur: 1.0
        }
    );
    assert_eq!(
        last[6].0,
        Span {
            from: 0.0,
            dur: 10.0
        }
    );
    let number = Value::Number;
    let string = |s: &str| Value::String(s.into());
    let set = |at: &[&str], value: Value| Patch::set(path(at), value);
    // Each edit, and the layer whose span or transition it changes.
    let edits = [
        // A member's times.
        (set(&["layers", "1", "from"], number(1.0)), 0),
        (set(&["layers", "3", "dur"], number(5.0)), 0),
        // A layer's group: into another, out of every one, into a nested one.
        (set(&["layers", "3", "group"], string("k")), 4),
        (
            Patch {
                path: path(&["layers", "5", "group"]),
                exists: false,
                value: None,
            },
            4,
        ),
        (set(&["layers", "5", "group"], string("h")), 0),
        // A nested group moves with its members, then stops being a group.
        (set(&["layers", "2", "group"], string("k")), 4),
        (set(&["layers", "2", "type"], string("solid")), 4),
        // A new member, which then takes the id of a layer outside the group.
        (
            set(
                &["layers", "7"],
                parse(r#"{"id":"n","type":"solid","group":"e","from":6,"dur":1}"#).unwrap(),
            ),
            6,
        ),
        (set(&["layers", "7", "id"], string("a")), 6),
        // The transition itself.
        (set(&["layers", "0", "transitionIn", "dur"], number(2.0)), 0),
        // A group left without members spans the composition's duration.
        (set(&["layers", "7", "group"], string("g")), 6),
        (set(&["dur"], number(20.0)), 6),
    ];
    for (edit, changed) in edits {
        d.apply(std::slice::from_ref(&edit)).unwrap();
        let now = spans(&mut kept, &d);
        assert_ne!(now[changed], last[changed], "{edit:?}");
        last = now;
    }
    assert_eq!(
        last[6].0,
        Span {
            from: 0.0,
            dur: 20.0
        }
    );

    // An edit stamped with a revision the evaluator has already seen, as a
    // scope patched in place is.
    let mut root = d.root().unwrap().clone();
    let span = |kept: &mut Evaluator, root: &Node| {
        let comp = Comp::in_root(root, "C", 13).unwrap();
        Scope::open(kept, &comp)
            .group_span(&comp.layers()[4])
            .unwrap()
    };
    let before = span(&mut kept, &root);
    root.apply_patches(&[set(&["layers", "2", "dur"], number(5.0))], 13)
        .unwrap();
    assert_ne!(span(&mut kept, &root), before);
    assert_eq!(span(&mut kept, &root), span(&mut Evaluator::new(), &root));
}

/// `groupSpan` as the scan of every layer defines it (`PM.expandGroups`,
/// then every layer with a member's id that is not a group).
fn scanned_span(scope: &mut Scope<'_, '_>, group: &Node) -> Result<Span, String> {
    let same = |a: &JsValue, b: &JsValue| match (a, b) {
        (JsValue::Number(a), JsValue::Number(b)) => a == b || (a.is_nan() && b.is_nan()),
        _ => js_sem::strict_eq(a, b),
    };
    let id = |layer: &Node| node::get(layer, b"id").to_js();
    let members = scope.expand_groups(&[id(group)]).map_err(|e| e.message)?;
    let ids: Vec<JsValue> = members.iter().map(|l| id(l)).collect();
    let mut extent: Option<(f64, f64)> = None;
    for layer in scope.project.layers() {
        if !ids.iter().any(|member| same(member, &id(layer)))
            || node::is_str(layer.get("type"), "group")
        {
            continue;
        }
        let from = node::js_value_opt(layer.get("from"));
        let end = js_sem::add(&from, &node::js_value_opt(layer.get("dur"))).to_number();
        let (first, last) = extent.unwrap_or((f64::INFINITY, f64::NEG_INFINITY));
        extent = Some((first.min(from.to_number()), last.max(end)));
    }
    Ok(match extent {
        Some((from, end)) => Span {
            from,
            dur: end - from,
        },
        None => Span {
            from: 0.0,
            dur: node::to_number(scope.project.member("dur")),
        },
    })
}

#[test]
fn indexed_group_spans_equal_the_scan_for_every_kind_of_id() {
    let solid = |id: &str, group: &str, from: f64| {
        format!(r#"{{"id":{id},"type":"solid","group":{group},"from":{from},"dur":1}}"#)
    };
    let group = |id: &str, group: &str| {
        format!(r#"{{"id":{id},"type":"group","group":{group},"from":0,"dur":10}}"#)
    };
    let cases: Vec<Vec<String>> = vec![
        // Three levels, and a group without members.
        vec![
            group(r#""g""#, "null"),
            solid(r#""a""#, r#""g""#, 1.0),
            group(r#""h""#, r#""g""#),
            solid(r#""b""#, r#""h""#, 3.0),
            group(r#""i""#, r#""h""#),
            solid(r#""c""#, r#""i""#, 6.0),
            group(r#""e""#, "null"),
            solid(r#""x""#, "null", 8.0),
        ],
        // A member's id on a layer outside the group, and a group's id twice.
        vec![
            group(r#""g""#, "null"),
            solid(r#""a""#, r#""g""#, 1.0),
            solid(r#""a""#, "null", 5.0),
            group(r#""h""#, r#""g""#),
            solid(r#""b""#, r#""h""#, 2.0),
            group(r#""h""#, "null"),
            solid(r#""g""#, "null", 9.0),
        ],
        // Ids that are numbers, missing, null, or objects.
        vec![
            group("5", "null"),
            solid(r#""a""#, "5", 1.0),
            group(r#""g""#, "null"),
            group("7", r#""g""#),
            solid(r#""b""#, "7", 2.0),
            r#"{"type":"solid","group":"g","from":3,"dur":1}"#.into(),
            r#"{"type":"solid","from":7,"dur":1}"#.into(),
            solid("null", r#""g""#, 4.0),
            solid(r#"{"k":1}"#, r#""g""#, 6.0),
        ],
        // Cycles, a group inside itself, and members of a layer that is no group.
        vec![
            group(r#""g""#, r#""h""#),
            group(r#""h""#, r#""g""#),
            solid(r#""a""#, r#""g""#, 1.0),
            solid(r#""b""#, r#""h""#, 2.0),
            group(r#""s""#, r#""s""#),
            solid(r#""c""#, r#""s""#, 3.0),
            solid(r#""n""#, "null", 4.0),
            solid(r#""d""#, r#""n""#, 5.0),
        ],
        // A layer that is a group's member through a later layer with the
        // group's id, and one whose own id ends its ancestry.
        vec![
            group(r#""g""#, "null"),
            group(r#""h""#, r#""g""#),
            solid(r#""g""#, r#""h""#, 1.0),
            solid(r#""a""#, r#""h""#, 2.0),
            group(r#""k""#, "null"),
            solid(r#""k2""#, r#""k""#, 3.0),
            group(r#""m""#, r#""k""#),
            solid(r#""k""#, "null", 4.0),
        ],
        // A null layer: ancestry throws.
        vec![
            group(r#""g""#, "null"),
            solid(r#""a""#, r#""g""#, 1.0),
            "null".into(),
        ],
    ];
    for layers in cases {
        let d = doc(&layers);
        let comp = Comp::resolve(&d, "C").unwrap();
        let mut ev = Evaluator::new();
        let mut scope = Scope::open(&mut ev, &comp);
        for layer in comp.layers().iter().filter(|l| !node::is_nullish(Some(l))) {
            let scanned = scanned_span(&mut scope, layer);
            // Asked twice: found, then kept.
            for _ in 0..2 {
                let found = scope.group_span(layer).map_err(|e| e.message);
                assert_eq!(found, scanned, "{} in {layers:?}", id_text(layer));
            }
        }
    }
}

/// `count` solids with `keys` keys each on their `x`, a key every tenth of a
/// second.
fn keyed(count: usize, keys: usize) -> Vec<String> {
    (0..count)
        .map(|n| {
            let kf: Vec<String> = (0..keys)
                .map(|k| {
                    format!(
                        r#"{{"t":{},"v":{},"ease":"linear"}}"#,
                        k as f64 / 10.0,
                        (n * 7 + k * 3) % 101
                    )
                })
                .collect();
            format!(
                r#"{{"id":"l{n}","type":"solid","from":0,"dur":10,"on":true,"p":{{"x":{{"v":0,"kf":[{}]}}}}}}"#,
                kf.join(",")
            )
        })
        .collect()
}

/// Every layer's `x` at `time`, to the bit, and the tracks prepared for it.
/// `plan`: as a renderer reads them, inside a plan.
fn frame(ev: &mut Evaluator, d: &Document, time: f64, plan: bool) -> (u64, Vec<String>) {
    let comp = Comp::resolve(d, "C").unwrap();
    let key = JsString::from("x");
    if plan {
        ev.open_channel_memo(d);
    }
    let out = counted(Counter::TracksPrepared, || {
        comp.layers()
            .iter()
            .map(|layer| format!("{:?}", ev.ev(&comp, Some(layer), &key, time)))
            .collect()
    });
    if plan {
        ev.close_channel_memo();
    }
    out
}

#[test]
fn a_frame_prepares_only_the_tracks_no_earlier_frame_read() {
    let d = doc(&keyed(4_000, 40));
    for plan in [false, true] {
        let mut ev = Evaluator::new();
        let mut prepared = Vec::new();
        for n in 0..3 {
            let time = 0.33 + f64::from(n) / 30.0;
            let (count, values) = frame(&mut ev, &d, time, plan);
            assert_eq!(values, frame(&mut Evaluator::new(), &d, time, false).1);
            prepared.push(count);
        }
        assert_eq!(prepared, [4_000, 0, 0], "in a plan: {plan}");
    }
}

#[test]
fn a_plan_that_reads_more_than_the_cache_may_hold_keeps_its_tracks() {
    // 260,000 keys hold 35 MB prepared, over the 32 MiB the cache keeps
    // idle.
    let d = doc(&keyed(2_600, 100));
    let mut ev = Evaluator::new();
    let prepared: Vec<u64> = (0..3)
        .map(|n| frame(&mut ev, &d, 0.33 + f64::from(n) / 30.0, true).0)
        .collect();
    assert_eq!(prepared, [2_600, 0, 0]);
}

#[test]
fn an_edited_key_prepares_its_track_again_and_no_other() {
    let mut d = doc(&keyed(50, 40));
    let edit = |d: &mut Document, value: f64| {
        let at = path(&["layers", "7", "p", "x", "kf", "3", "v"]);
        d.apply(&[Patch::set(at, Value::Number(value))]).unwrap();
    };
    for plan in [false, true] {
        let mut ev = Evaluator::new();
        let (_, before) = frame(&mut ev, &d, 0.33, plan);
        edit(&mut d, if plan { -77.25 } else { 1234.5 });
        let (count, after) = frame(&mut ev, &d, 0.33, plan);
        assert_eq!(count, 1, "in a plan: {plan}");
        assert_eq!(after, frame(&mut Evaluator::new(), &d, 0.33, false).1);
        assert_ne!(after[7], before[7]);
        // The frames after it, the first of which keeps the channels it
        // finds for the unchanged document.
        for _ in 0..2 {
            assert_eq!(frame(&mut ev, &d, 0.33, plan), (0, after.clone()));
        }
    }
}

/// An engine with two expressions, each one helper call on the layer
/// `lead`: `sample` its `position.x` at the layer's local time, and `path`
/// along its position between 0 and 2 seconds.
struct Helpers;
struct Helper(bool);

impl ExpressionEngine for Helpers {
    fn compile(&self, source: &JsString) -> Option<Arc<dyn CompiledExpression>> {
        Some(Arc::new(Helper(source.as_str() == Some("path"))))
    }
}

impl CompiledExpression for Helper {
    fn needs_idx(&self) -> bool {
        false
    }

    fn evaluate(&self, cx: &ExprContext<'_>) -> Result<JsValue, ExprError> {
        let (lead, x) = (JsString::from("lead"), JsString::from("position.x"));
        if self.0 {
            cx.motion_path(&lead, &x, cx.t / 4.0, 0.0, 2.0)
                .map(JsValue::Number)
        } else {
            cx.sample(&lead, &x, cx.t).map(|got| got.to_js())
        }
        .map_err(|message| ExprError {
            message: Some(message),
        })
    }
}

/// A layer `lead` with `keys` keys on each position axis over three
/// seconds, then `followers` layers whose `x` is the expression `source`,
/// each starting a little later than the one before.
fn led(keys: usize, followers: usize, source: &str) -> Vec<String> {
    let kf = |axis: usize| -> String {
        let keys: Vec<String> = (0..keys)
            .map(|k| {
                format!(
                    r#"{{"t":{},"v":{},"ease":"linear"}}"#,
                    k as f64 * 3.0 / keys as f64,
                    (k * (3 + axis * 4)) % 101
                )
            })
            .collect();
        keys.join(",")
    };
    let mut layers = vec![format!(
        r#"{{"id":"lead","type":"solid","from":0,"dur":10,"on":true,"p":{{"position.x":{{"v":0,"kf":[{}]}},"position.y":{{"v":0,"kf":[{}]}}}}}}"#,
        kf(0),
        kf(1)
    )];
    for n in 0..followers {
        layers.push(format!(
            r#"{{"id":"f{n}","type":"solid","from":{},"dur":10,"on":true,"p":{{"x":{{"v":0,"expr":"{source}"}}}}}}"#,
            n as f64 / 1000.0
        ));
    }
    layers
}

/// Every layer's `x` at `time` as an evaluator that has kept nothing
/// answers it: a new one for each layer.
fn unkept(d: &Document, time: f64) -> Vec<String> {
    let comp = Comp::resolve(d, "C").unwrap();
    let key = JsString::from("x");
    comp.layers()
        .iter()
        .map(|layer| {
            let mut ev = Evaluator::new().with_expressions(Arc::new(Helpers));
            format!("{:?}", ev.ev(&comp, Some(layer), &key, time))
        })
        .collect()
}

#[test]
fn layers_that_sample_one_track_prepare_it_once() {
    let mut d = doc(&led(20_000, 500, "sample"));
    let mut ev = Evaluator::new().with_expressions(Arc::new(Helpers));
    let (first, values) = frame(&mut ev, &d, 1.0, false);
    assert_eq!(first, 1);
    assert_eq!(values, unkept(&d, 1.0));
    assert_ne!(values[1], values[500]);
    let (second, before) = frame(&mut ev, &d, 1.25, false);
    assert_eq!((second, &before), (0, &unkept(&d, 1.25)));
    // A key of the sampled track changes (the one at 1.2 seconds): it is
    // prepared again, once, and the layers that sample it there follow.
    let at = path(&["layers", "0", "p", "position.x", "kf", "8000", "v"]);
    d.apply(&[Patch::set(at, Value::Number(-5000.0))]).unwrap();
    let (again, edited) = frame(&mut ev, &d, 1.25, false);
    assert_eq!(again, 1);
    assert_eq!(edited, unkept(&d, 1.25));
    assert_ne!(edited, before);
}

#[test]
fn layers_on_one_motion_path_prepare_its_tracks_once() {
    let mut d = doc(&led(200, 40, "path"));
    let mut ev = Evaluator::new().with_expressions(Arc::new(Helpers));
    let (first, values) = frame(&mut ev, &d, 1.0, false);
    assert_eq!(first, 2);
    assert_eq!(values, unkept(&d, 1.0));
    assert_ne!(values[1], values[40]);
    assert_eq!(frame(&mut ev, &d, 1.5, false), (0, unkept(&d, 1.5)));
    let at = path(&["layers", "0", "p", "position.y", "kf", "40", "v"]);
    d.apply(&[Patch::set(at, Value::Number(900.0))]).unwrap();
    let (again, edited) = frame(&mut ev, &d, 1.0, false);
    assert_eq!(again, 1);
    assert_eq!(edited, unkept(&d, 1.0));
    assert_ne!(edited, values);
}

/// `validMatteSource` as a search of the stack for each source answers it.
fn searched_matte(layers: &[Node], layer: &Node, id: &JsValue) -> bool {
    let mut seen = vec![node::get(layer, b"id").to_js()];
    let mut cursor = id.clone();
    while cursor.truthy() {
        // A truthy id is no `NaN`: `Set.has` is `===` here.
        if seen.iter().any(|s| js_sem::strict_eq(s, &cursor)) {
            return false;
        }
        seen.push(cursor.clone());
        let Some(source) = layers
            .iter()
            .find(|l| js_sem::strict_eq(&node::get(l, b"id").to_js(), &cursor))
        else {
            return false;
        };
        let ty = node::member(Some(source), "type");
        if ["audio", "null", "adjustment", "group"]
            .iter()
            .any(|t| node::is_str(ty, t))
        {
            return false;
        }
        cursor = node::get(source, b"matteSource").to_js();
    }
    true
}

/// Whether each layer's own `matteSource` is valid, as `kept` answers it.
fn mattes(kept: &mut Evaluator, d: &Document) -> Vec<bool> {
    let comp = Comp::resolve(d, "C").unwrap();
    let mut scope = Scope::open(kept, &comp);
    comp.layers()
        .iter()
        .filter(|layer| !node::is_nullish(Some(layer)))
        .map(|layer| {
            let id = node::get(layer, b"matteSource").to_js();
            let valid = scope.valid_matte_source(layer, &id);
            assert_eq!(
                valid,
                searched_matte(comp.layers(), layer, &id),
                "{} -> {id:?}",
                id_text(layer)
            );
            valid
        })
        .collect()
}

#[test]
fn matte_sources_are_found_by_id_whatever_the_stack_holds() {
    let mut read = Vec::new();
    for padding in [0, 16_000] {
        // The layers no matte names come first: a search of the stack
        // passes every one of them for each source.
        let mut layers: Vec<String> = (0..padding)
            .map(|p| format!(r#"{{"id":"p{p}","type":"solid","from":100,"dur":1}}"#))
            .collect();
        for n in 0..150 {
            layers.push(format!(
                r#"{{"id":"s{n}","type":"shape","from":0,"dur":10}}"#
            ));
            layers.push(format!(
                r#"{{"id":"m{n}","type":"solid","from":0,"dur":10,"matteSource":"s{n}"}}"#
            ));
        }
        let d = doc(&layers);
        let mut ev = Evaluator::new();
        let (count, valid) = counted(Counter::MatteSourceLayers, || {
            let comp = Comp::resolve(&d, "C").unwrap();
            let mut scope = Scope::open(&mut ev, &comp);
            let layers = comp.layers();
            layers
                .iter()
                .filter(|layer| node::get(layer, b"matteSource").truthy())
                .map(|layer| {
                    scope.valid_matte_source(layer, &node::get(layer, b"matteSource").to_js())
                })
                .collect::<Vec<bool>>()
        });
        assert_eq!(valid, [true; 150]);
        read.push(count);
    }
    assert_eq!(read, [150, 150]);
}

#[test]
fn matte_sources_by_id_equal_the_search_of_the_stack() {
    let fixtures: [&[&str]; 5] = [
        // Chains, a cycle, a layer that names itself, a missing source, and
        // the kinds that are no source.
        &[
            r#"{"id":"a","type":"solid","matteSource":"b"}"#,
            r#"{"id":"b","type":"shape","matteSource":"c"}"#,
            r#"{"id":"c","type":"text"}"#,
            r#"{"id":"d","type":"null"}"#,
            r#"{"id":"e","type":"solid","matteSource":"a"}"#,
            r#"{"id":"f","type":"solid","matteSource":"f"}"#,
            r#"{"id":"g","type":"solid","matteSource":"nowhere"}"#,
            r#"{"id":"h","type":"solid","matteSource":"d"}"#,
            r#"{"id":"i","type":"solid","matteSource":"k"}"#,
            r#"{"id":"j","type":"solid","matteSource":"i"}"#,
            r#"{"id":"k","type":"group"}"#,
        ],
        // One id on several layers: the first in the stack is the source,
        // whatever the later ones are.
        &[
            r#"{"id":"a","type":"solid","matteSource":"s"}"#,
            r#"{"id":"s","type":"null"}"#,
            r#"{"id":"s","type":"shape"}"#,
            r#"{"id":"b","type":"solid","matteSource":"t"}"#,
            r#"{"id":"t","type":"shape","matteSource":"u"}"#,
            r#"{"id":"t","type":"audio"}"#,
            r#"{"id":"u","type":"text"}"#,
            r#"{"id":"u","type":"adjustment"}"#,
        ],
        // Ids that are no strings, and sources named by another type.
        &[
            r#"{"id":1,"type":"shape"}"#,
            r#"{"id":"1","type":"null"}"#,
            r#"{"id":true,"type":"shape","matteSource":1}"#,
            r#"{"id":"a","type":"solid","matteSource":1}"#,
            r#"{"id":"b","type":"solid","matteSource":"1"}"#,
            r#"{"id":"c","type":"solid","matteSource":true}"#,
            r#"{"id":"d","type":"solid","matteSource":"true"}"#,
            r#"{"id":"e","type":"solid","matteSource":2}"#,
            r#"{"id":1.5,"type":"shape","matteSource":"a"}"#,
            r#"{"id":"f","type":"solid","matteSource":1.5}"#,
        ],
        // Ids and sources that end a chain or are no key: zero, an empty
        // string, null, an object, a missing id.
        &[
            r#"{"id":0,"type":"shape"}"#,
            r#"{"id":"","type":"shape"}"#,
            r#"{"id":null,"type":"shape"}"#,
            r#"{"type":"shape"}"#,
            r#"{"id":{"x":1},"type":"shape"}"#,
            r#"{"id":"a","type":"solid","matteSource":0}"#,
            r#"{"id":"b","type":"solid","matteSource":""}"#,
            r#"{"id":"c","type":"solid","matteSource":null}"#,
            r#"{"id":"d","type":"solid","matteSource":{"x":1}}"#,
            r#"{"id":"e","type":"solid","matteSource":[1]}"#,
            r#"{"id":"f","type":"solid"}"#,
        ],
        // A layer that is `null`.
        &[
            r#"{"id":"a","type":"solid","matteSource":"s"}"#,
            "null",
            r#"{"id":"s","type":"shape","matteSource":"t"}"#,
            r#"{"id":"b","type":"solid","matteSource":"t"}"#,
        ],
    ];
    let mut answers = Vec::new();
    for layers in fixtures {
        let layers: Vec<String> = layers.iter().map(|l| (*l).to_owned()).collect();
        answers.push(mattes(&mut Evaluator::new(), &doc(&layers)));
    }
    // Both answers occur in every fixture but the one of falsy sources.
    assert_eq!(
        answers[0],
        [
            true, true, true, true, true, false, false, false, false, false, true
        ]
    );
    assert_eq!(
        answers[1],
        [false, true, true, true, true, true, true, true]
    );
    assert!(answers[2].contains(&true) && answers[2].contains(&false));
    assert!(answers[4].contains(&false));
}

#[test]
fn a_matte_source_found_by_id_follows_every_edit() {
    let mut d = doc(&[
        r#"{"id":"a","type":"solid","matteSource":"b"}"#.into(),
        r#"{"id":"b","type":"shape"}"#.into(),
        r#"{"id":"c","type":"text"}"#.into(),
    ]);
    let mut kept = Evaluator::new();
    assert_eq!(mattes(&mut kept, &d), [true, true, true]);
    let string = |s: &str| Value::String(s.into());
    let set = |at: &[&str], value: Value| Patch::set(path(at), value);
    // Each edit, and whether `a` has a valid source after it.
    let edits = [
        // The source is renamed away, and another layer takes its id.
        (set(&["layers", "1", "id"], string("z")), false),
        (set(&["layers", "2", "id"], string("b")), true),
        // The source becomes a kind that is none.
        (set(&["layers", "2", "type"], string("null")), false),
        // An earlier layer takes the id: the first in the stack wins.
        (set(&["layers", "1", "id"], string("b")), true),
        // The source gets a source of its own: a cycle, then a chain.
        (set(&["layers", "1", "matteSource"], string("a")), false),
        (set(&["layers", "1", "matteSource"], string("q")), false),
        (set(&["layers", "2", "id"], string("q")), false),
        (set(&["layers", "2", "type"], string("text")), true),
        // The layer names another source.
        (set(&["layers", "0", "matteSource"], string("q")), true),
        (set(&["layers", "0", "matteSource"], string("gone")), false),
    ];
    for (edit, valid) in edits {
        d.apply(std::slice::from_ref(&edit)).unwrap();
        assert_eq!(mattes(&mut kept, &d)[0], valid, "{edit:?}");
    }
}

fn id_text(layer: &Node) -> String {
    format!("{:?}", node::get(layer, b"id").to_js())
}
