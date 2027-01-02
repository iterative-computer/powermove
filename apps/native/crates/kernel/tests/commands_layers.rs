//! Layer, timing and group commands against the old app's semantics
//! (`editing.ts` `setLayer`/`addLayer`/`deleteLayers`/`reorderLayer`,
//! `model.ts`, `shortcuts.ts` paste/duplicate/order/split, the timeline's
//! trims, `layer-groups.ts`).

use pm_kernel::commands::keyframes::KeyframeCommand;
use pm_kernel::commands::layers::{AddLayer, BlockLayer, LayerPatch, ParentChange, Restack};
use pm_kernel::{
    Command, CommandError, DocumentStore, GroupCommand, LayerCommand, Origin, TimingCommand,
    TransactionError,
};
use pm_model::Map;
use pm_model::json::{Value, parse};

const PROJECT: &str = r##"{
  "id": "P", "name": "Test", "compId": "C1", "compName": "Main",
  "w": 200, "h": 100, "fps": 30, "dur": 10, "bg": "#000000",
  "assets": {"a1": {"id": "a1", "kind": "video", "name": "clip.mov", "dur": 8}},
  "layers": [
    {"id": "top", "type": "shape", "name": "Top", "from": 0, "dur": 10, "on": true,
     "d": {"shape": "rect", "color": "#ffffff", "w": 20, "h": 20, "radius": 0},
     "p": {"position.x": {"v": 10, "kf": [], "expr": null}, "position.y": {"v": 0, "kf": [], "expr": null},
           "scale.x": {"v": 100, "kf": [], "expr": null}, "scale.y": {"v": 100, "kf": [], "expr": null},
           "rotation": {"v": 0, "kf": [], "expr": null}, "anchor.x": {"v": 0, "kf": [], "expr": null},
           "anchor.y": {"v": 0, "kf": [], "expr": null},
           "opacity": {"v": 100, "kf": [{"t": 2, "v": 0, "i": "kt"}], "expr": null}}},
    {"id": "box", "type": "shape", "name": "Box", "from": 1, "dur": 4, "on": true,
     "d": {"shape": "rect", "color": "#ffffff", "w": 40, "h": 40, "radius": 0},
     "p": {"position.x": {"v": 50, "kf": [], "expr": null}, "position.y": {"v": 20, "kf": [], "expr": null},
           "scale.x": {"v": 100, "kf": [], "expr": null}, "scale.y": {"v": 100, "kf": [], "expr": null},
           "rotation": {"v": 0, "kf": [], "expr": null}, "anchor.x": {"v": 0, "kf": [], "expr": null},
           "anchor.y": {"v": 0, "kf": [], "expr": null}, "opacity": {"v": 100, "kf": [], "expr": null}}},
    {"id": "clip", "type": "video", "name": "Clip", "from": 2, "dur": 4, "on": true,
     "d": {"asset": "a1", "fit": "cover", "trim": 1, "speed": 1, "w": 10, "h": 10},
     "p": {"opacity": {"v": 100, "kf": [{"t": 1, "v": 50, "i": "kc1"}, {"t": 3, "v": 80, "i": "kc2"}], "expr": null}}},
    {"id": "sound", "type": "audio", "name": "Sound", "from": 0, "dur": 6,
     "d": {"asset": null, "trim": 0, "gain": 1, "fadeIn": 0.5, "fadeOut": 0.5}, "p": {}},
    {"id": "locked", "type": "shape", "name": "Locked", "lock": true, "from": 0, "dur": 10, "p": {}},
    {"id": "bottom", "type": "solid", "name": "Bottom", "from": 0, "dur": 10, "p": {}}
  ]
}"##;

/// Every transform channel `PM.mkLayer` creates, filled in where the
/// fixture leaves it out (real layers always have them).
fn store() -> DocumentStore {
    store_with(|_| {})
}

fn store_with(change: impl FnOnce(&mut Value)) -> DocumentStore {
    let mut project = parse(PROJECT).unwrap();
    let defaults = [
        ("perspective", 50.0),
        ("position.z", 0.0),
        ("anchor.z", 0.0),
        ("scale.z", 100.0),
        ("rotation.x", 0.0),
        ("rotation.y", 0.0),
        ("orientation.x", 0.0),
        ("orientation.y", 0.0),
        ("orientation.z", 0.0),
        ("anchor.x", 0.0),
        ("anchor.y", 0.0),
        ("position.x", 0.0),
        ("position.y", 0.0),
        ("scale.x", 100.0),
        ("scale.y", 100.0),
        ("rotation", 0.0),
        ("opacity", 100.0),
        ("skew", 0.0),
    ];
    let layers = project
        .as_object_mut()
        .unwrap()
        .get_mut("layers")
        .unwrap()
        .as_array_mut()
        .unwrap();
    for l in layers {
        if l.get("type").and_then(Value::as_str) == Some("audio") {
            continue;
        }
        let m = l.as_object_mut().unwrap();
        if m.get("p").is_none() {
            m.insert("p", Value::Object(Map::new()));
        }
        let p = m.get_mut("p").unwrap().as_object_mut().unwrap();
        for (k, v) in defaults {
            if p.get(k).is_none() {
                p.insert(
                    k,
                    parse(&format!(r#"{{"v": {v}, "kf": [], "expr": null}}"#)).unwrap(),
                );
            }
        }
    }
    change(&mut project);
    DocumentStore::new_untitled(project)
}

fn layer(store: &DocumentStore, id: &str) -> Value {
    let root = store.root().unwrap();
    let loc = pm_kernel::model::find_layer(root, id).unwrap_or_else(|| panic!("no layer {id}"));
    pm_kernel::model::layer_at(root, &loc).unwrap().to_value()
}

fn ids(store: &DocumentStore) -> Vec<String> {
    store.layers().into_iter().map(|l| l.id).collect()
}

fn get<'v>(v: &'v Value, path: &[&str]) -> &'v Value {
    let mut cur = v;
    for p in path {
        cur = match p.parse::<usize>() {
            Ok(i) => &cur.as_array().unwrap()[i],
            Err(_) => cur.get(p).unwrap_or_else(|| panic!("no {p} in {cur:?}")),
        };
    }
    cur
}

fn num(v: &Value, path: &[&str]) -> f64 {
    get(v, path).as_f64().unwrap()
}

fn run(store: &mut DocumentStore, c: impl Into<Command>) {
    store.execute(c.into(), Origin::Interface).unwrap();
}

fn refused(store: &mut DocumentStore, c: impl Into<Command>, origin: Origin) -> CommandError {
    let before = store.revision();
    match store.execute(c.into(), origin) {
        Err(TransactionError::Command(e)) => {
            assert_eq!(store.revision(), before);
            e
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
}

fn patch(id: &str, p: LayerPatch) -> LayerCommand {
    LayerCommand::Set {
        layer_id: id.into(),
        patch: p,
    }
}

// ── set_layer ───────────────────────────────────────────────────────────────

#[test]
fn set_layer_writes_switches_and_moves_before_zero_keeping_local_keys() {
    let mut s = store();
    run(
        &mut s,
        patch(
            "top",
            LayerPatch {
                from: Some(-7.0),
                ..Default::default()
            },
        ),
    );
    let l = layer(&s, "top");
    assert_eq!((num(&l, &["from"]), num(&l, &["dur"])), (-7.0, 10.0));
    assert_eq!(
        num(&l, &["p", "opacity", "kf", "0", "t"]),
        2.0,
        "keys are layer-local"
    );
    s.undo().unwrap();
    assert_eq!(num(&layer(&s, "top"), &["from"]), 0.0);
    s.redo().unwrap();
    assert_eq!(num(&layer(&s, "top"), &["from"]), -7.0);

    run(
        &mut s,
        patch(
            "top",
            LayerPatch {
                solo: Some(true),
                shy: Some(true),
                blend: Some("screen".into()),
                duration: Some(0.0),
                ..Default::default()
            },
        ),
    );
    let l = layer(&s, "top");
    assert_eq!(get(&l, &["solo"]), &Value::Bool(true));
    assert_eq!(get(&l, &["blend"]).as_str(), Some("screen"));
    assert_eq!(num(&l, &["dur"]), 1.0 / 30.0, "at least one frame");
}

#[test]
fn set_layer_refusals_have_the_old_messages() {
    let mut s = store();
    let cases: Vec<(&str, LayerPatch, &str)> = vec![
        (
            "top",
            LayerPatch {
                blend: Some("glow".into()),
                ..Default::default()
            },
            "Unknown blend mode: glow",
        ),
        (
            "sound",
            LayerPatch {
                blend: Some("add".into()),
                ..Default::default()
            },
            "Audio layers do not support blend modes",
        ),
        (
            "top",
            LayerPatch {
                continuous_raster: Some(true),
                ..Default::default()
            },
            "Only pre-comp layers can be continuously rasterized",
        ),
        (
            "top",
            LayerPatch {
                parent: Some(ParentChange {
                    parent: Some("top".into()),
                    time: 0.0,
                }),
                ..Default::default()
            },
            "Invalid parent layer",
        ),
        (
            "top",
            LayerPatch {
                parent: Some(ParentChange {
                    parent: Some("sound".into()),
                    time: 0.0,
                }),
                ..Default::default()
            },
            "This layer cannot be a parent",
        ),
        (
            "locked",
            LayerPatch {
                name: Some("x".into()),
                ..Default::default()
            },
            "Layer “Locked” is locked",
        ),
    ];
    for (id, p, message) in cases {
        let e = refused(&mut s, patch(id, p), Origin::Interface);
        assert_eq!(e.to_string(), message);
    }
    // A cycle through the parent chain.
    run(
        &mut s,
        patch(
            "box",
            LayerPatch {
                parent: Some(ParentChange {
                    parent: Some("top".into()),
                    time: 0.0,
                }),
                ..Default::default()
            },
        ),
    );
    let e = refused(
        &mut s,
        patch(
            "top",
            LayerPatch {
                parent: Some(ParentChange {
                    parent: Some("box".into()),
                    time: 0.0,
                }),
                ..Default::default()
            },
        ),
        Origin::Interface,
    );
    assert_eq!(e.to_string(), "Parenting would create a cycle");
    // Agents can explicitly unlock a layer.
    let unlock = patch(
        "locked",
        LayerPatch {
            locked: Some(false),
            ..Default::default()
        },
    );
    assert!(matches!(
        refused(&mut s, unlock.clone(), Origin::Extension),
        CommandError::Locked { .. }
    ));
    s.execute(unlock.into(), Origin::Agent).unwrap();
    assert_eq!(get(&layer(&s, "locked"), &["lock"]), &Value::Bool(false));
}

#[test]
fn a_sounding_layer_carries_an_audio_role_and_others_refuse_it() {
    let mut s = store();
    let role = |r: Option<&str>| LayerPatch {
        audio_role: Some(r.map(str::to_owned)),
        ..Default::default()
    };
    run(&mut s, patch("sound", role(Some("music"))));
    assert_eq!(get(&layer(&s, "sound"), &["audioRole"]).as_str(), Some("music"));
    run(&mut s, patch("clip", role(Some("dialogue"))));
    assert_eq!(get(&layer(&s, "clip"), &["audioRole"]).as_str(), Some("dialogue"));
    run(&mut s, patch("sound", role(None)));
    assert!(get(&layer(&s, "sound"), &["audioRole"]).is_null());
    let e = refused(&mut s, patch("sound", role(Some("voice"))), Origin::Interface);
    assert!(e.to_string().contains("Unknown audio role"), "{e}");
    let e = refused(&mut s, patch("box", role(Some("music"))), Origin::Interface);
    assert!(e.to_string().contains("no sound"), "{e}");
}

#[test]
fn reparenting_keeps_the_world_position() {
    let mut s = store();
    // top sits at x 10; box at x 50. Parented to top, box's local x is 40.
    run(
        &mut s,
        patch(
            "box",
            LayerPatch {
                parent: Some(ParentChange {
                    parent: Some("top".into()),
                    time: 0.0,
                }),
                ..Default::default()
            },
        ),
    );
    let b = layer(&s, "box");
    assert_eq!(get(&b, &["parent"]).as_str(), Some("top"));
    assert!((num(&b, &["p", "position.x", "v"]) - 40.0).abs() < 1e-9);
    assert_eq!(s.history().len(), 1, "one undo step");
}

#[test]
fn linking_preserves_the_target_and_follows_its_animation() {
    for (source, kind, target_3d) in [
        ("model", "null", false),
        ("model", "shape", false),
        ("model", "null", true),
        ("box", "shape", false),
        ("box", "shape", true),
    ] {
        let mut s = store_with(|project| {
            let top = &mut project
                .as_object_mut()
                .unwrap()
                .get_mut("layers")
                .unwrap()
                .as_array_mut()
                .unwrap()[0];
            let target = top.as_object_mut().unwrap();
            target.insert("type", kind.into());
            target.insert("threeD", target_3d.into());
            let p = target.get_mut("p").unwrap().as_object_mut().unwrap();
            p.insert(
                "position.x",
                parse(r#"{"v":65,"kf":[{"i":"a","t":0,"v":65},{"i":"b","t":4,"v":105}]}"#).unwrap(),
            );
            // Dormant Z must not start affecting projection when a 2D target gains a child.
            p.insert("position.z", parse(r#"{"v":30}"#).unwrap());
            p.insert("anchor.x", parse(r#"{"v":12}"#).unwrap());
            p.insert("rotation", parse(r#"{"v":30}"#).unwrap());
        });
        if source == "model" {
            run(&mut s, pm_kernel::Scene3dCommand::Apply {
                comp: None,
                args: parse(r#"{"operation":"add_object","id":"model","object":{"source":{"primitive":"box"},"p":{"x":3,"y":4,"z":5}}}"#).unwrap(),
                selection: vec![],
                time: 0.,
                autokey: false,
            });
        }
        let target_pose = |s: &mut DocumentStore| {
            [2., 4.].map(|t| s.queries().plane_matrix(None, "top", t, false).unwrap())
        };
        let source_pose = |s: &mut DocumentStore, t| {
            if source == "model" {
                pm_kernel::commands::scene3d::resolve_scene(&s.snapshot(), None, t)
                    .unwrap()
                    .model_worlds[source]
            } else {
                pm_eval::space3d::lift(&s.queries().world_matrix(None, source, t).unwrap())
            }
        };
        let target = layer(&s, "top");
        let projected = target_pose(&mut s);
        let original = layer(&s, source);
        let world = source_pose(&mut s, 2.);
        run(
            &mut s,
            patch(
                source,
                LayerPatch {
                    parent: Some(ParentChange {
                        parent: Some("top".into()),
                        time: 2.,
                    }),
                    ..Default::default()
                },
            ),
        );
        let check_target = |s: &mut DocumentStore| {
            let linked = layer(s, "top");
            assert_eq!(linked.get("threeD"), target.get("threeD"));
            assert_eq!(
                target_pose(s),
                projected,
                "{source} -> {kind} (3D={target_3d})"
            );
            assert_eq!(linked, target);
        };
        let check_link = |s: &mut DocumentStore| {
            check_target(s);
            assert_eq!(get(&layer(s, source), &["parent"]).as_str(), Some("top"));
            for (actual, expected) in source_pose(s, 2.).into_iter().zip(world) {
                close(actual, expected);
            }
            // The target's 20 pixels, in the units the source is placed in.
            let units = if source == "model" {
                pm_eval::space3d::scene_units_per_pixel(100.)
            } else {
                1.
            };
            close(source_pose(s, 4.)[12], world[12] + 20. * units);
        };
        check_link(&mut s);
        s.undo().unwrap();
        check_target(&mut s);
        assert_eq!(layer(&s, source), original);
        s.redo().unwrap();
        check_link(&mut s);
    }
}

#[test]
fn linking_a_keyframed_3d_layer_to_a_2d_one_between_keys_does_not_move_it() {
    let keys = |a: f64, b: f64| {
        parse(&format!(
            r#"{{"v":{a},"kf":[{{"i":"a","t":0,"v":{a}}},{{"i":"b","t":4,"v":{b}}}]}}"#
        ))
        .unwrap()
    };
    let mut s = store_with(|project| {
        for l in project
            .as_object_mut()
            .unwrap()
            .get_mut("layers")
            .unwrap()
            .as_array_mut()
            .unwrap()
        {
            let source = l.get("id").and_then(Value::as_str) == Some("box");
            let l = l.as_object_mut().unwrap();
            if source {
                l.insert("threeD", true.into());
            }
            let p = l.get_mut("p").unwrap().as_object_mut().unwrap();
            if source {
                p.insert("position.x", keys(20., 90.));
                p.insert("position.z", keys(-30., 50.));
                p.insert("rotation.y", keys(0., 80.));
            } else {
                p.insert("position.x", keys(65., 105.));
                p.insert("rotation", keys(10., 70.));
            }
        }
    });
    let target = layer(&s, "top");
    let plane = |s: &mut DocumentStore, t| s.queries().plane_matrix(None, "box", t, false).unwrap();
    let (at, before, later) = (1.3, plane(&mut s, 1.3), plane(&mut s, 3.));
    let parent = Some(ParentChange {
        parent: Some("top".into()),
        time: at,
    });
    run(
        &mut s,
        patch(
            "box",
            LayerPatch {
                parent,
                ..Default::default()
            },
        ),
    );
    assert_eq!(layer(&s, "top"), target);
    for (a, b) in plane(&mut s, at).into_iter().zip(before) {
        assert!((a - b).abs() < 1e-9, "{a} vs {b}");
    }
    // It follows the turning target from there.
    assert!((plane(&mut s, 3.)[1] - later[1]).abs() > 1e-3);
}

#[test]
fn track_mattes_refuse_cycles_and_default_to_alpha() {
    let mut s = store();
    run(
        &mut s,
        patch(
            "box",
            LayerPatch {
                matte_source: Some(Some("top".into())),
                ..Default::default()
            },
        ),
    );
    let b = layer(&s, "box");
    assert_eq!(get(&b, &["matteSource"]).as_str(), Some("top"));
    assert_eq!(get(&b, &["matteMode", "v"]).as_str(), Some("alpha"));
    let e = refused(
        &mut s,
        patch(
            "top",
            LayerPatch {
                matte_source: Some(Some("box".into())),
                ..Default::default()
            },
        ),
        Origin::Interface,
    );
    assert_eq!(e.to_string(), "Invalid matte source or matte cycle");
}

// ── add / delete / duplicate / paste / order ────────────────────────────────

fn add(id: &str, kind: &str) -> AddLayer {
    AddLayer {
        id: id.into(),
        layer_type: kind.into(),
        comp: None,
        name: None,
        from: None,
        duration: None,
        content: Map::new(),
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
        time: 2.51,
    }
}

#[test]
fn add_layer_uses_mk_layer_defaults_and_the_playhead() {
    let mut s = store();
    let mut c = add("new", "shape");
    c.properties.insert("opacity", Value::Number(40.0));
    run(&mut s, LayerCommand::Add(Box::new(c)));
    assert_eq!(ids(&s)[0], "new", "on top by default");
    let l = layer(&s, "new");
    assert_eq!(get(&l, &["name"]).as_str(), Some("Shape"));
    assert_eq!(num(&l, &["from"]), 2.5, "the playhead snapped to a frame");
    assert_eq!(num(&l, &["dur"]), 7.5, "to the end of the composition");
    assert_eq!(num(&l, &["p", "position.x", "v"]), 100.0, "centered");
    assert_eq!(num(&l, &["p", "opacity", "v"]), 40.0);
    assert_eq!(num(&l, &["d", "w"]), 480.0);
    assert_eq!(
        num(&l, &["p", "perspective", "v"]),
        50.0,
        "3D channels exist"
    );
    // Before zero, explicit duration.
    let mut early = add("early", "solid");
    early.from = Some(-3.0);
    early.duration = Some(5.0);
    early.index = Some(99);
    run(&mut s, LayerCommand::Add(Box::new(early)));
    let l = layer(&s, "early");
    assert_eq!((num(&l, &["from"]), num(&l, &["dur"])), (-3.0, 5.0));
    assert_eq!(
        ids(&s).last().map(String::as_str),
        Some("early"),
        "index clamped"
    );
    assert_eq!(
        num(&l, &["p", "position.x", "v"]),
        0.0,
        "solids sit at the origin"
    );

    let e = refused(
        &mut s,
        LayerCommand::Add(Box::new(add("top", "shape"))),
        Origin::Interface,
    );
    assert_eq!(e.to_string(), "Layer id already exists: top");
    let e = refused(
        &mut s,
        LayerCommand::Add(Box::new(add("x", "blob"))),
        Origin::Interface,
    );
    assert_eq!(e.to_string(), "Unknown layer type: blob");
    let mut audio = add("a", "audio");
    audio.blend = Some("add".into());
    let e = refused(
        &mut s,
        LayerCommand::Add(Box::new(audio)),
        Origin::Interface,
    );
    assert_eq!(
        e.to_string(),
        "Audio layers do not support parenting, blend modes, or motion blur"
    );
    s.undo().unwrap();
    s.undo().unwrap();
    assert_eq!(ids(&s), ids(&store()));
}

#[test]
fn delete_skips_locked_layers_and_unparents_children() {
    let mut s = store();
    run(
        &mut s,
        patch(
            "box",
            LayerPatch {
                parent: Some(ParentChange {
                    parent: Some("top".into()),
                    time: 0.0,
                }),
                ..Default::default()
            },
        ),
    );
    run(
        &mut s,
        LayerCommand::Delete {
            layer_ids: vec!["top".into(), "locked".into()],
        },
    );
    assert!(!ids(&s).contains(&"top".to_owned()));
    assert!(
        ids(&s).contains(&"locked".to_owned()),
        "locked layers are skipped"
    );
    assert!(get(&layer(&s, "box"), &["parent"]).is_null());
    run(
        &mut s,
        LayerCommand::Delete {
            layer_ids: vec!["locked".into()],
        },
    );
    s.undo().unwrap();
    assert_eq!(ids(&s), ids(&store()));
}

#[test]
fn duplicate_inserts_numbered_copies_above_with_fresh_keys() {
    let mut s = store();
    run(
        &mut s,
        LayerCommand::Duplicate {
            layer_ids: vec!["clip".into()],
            new_ids: vec!["clip2".into()],
        },
    );
    let order = ids(&s);
    let at = order.iter().position(|i| i == "clip2").unwrap();
    assert_eq!(order[at + 1], "clip");
    let c = layer(&s, "clip2");
    assert_eq!(get(&c, &["name"]).as_str(), Some("Clip 2"));
    assert_eq!(num(&c, &["from"]), 2.0, "in place");
    let k = get(&c, &["p", "opacity", "kf", "0", "i"]).as_str().unwrap();
    assert_ne!(k, "kc1", "fresh key ids");
    let e = refused(
        &mut s,
        LayerCommand::Duplicate {
            layer_ids: vec!["locked".into()],
            new_ids: vec!["l2".into()],
        },
        Origin::Interface,
    );
    assert!(matches!(e, CommandError::Locked { .. }));
}

#[test]
fn paste_moves_the_block_to_the_playhead_and_remaps_links() {
    let mut s = store();
    let mut a = layer(&s, "top");
    let mut b = layer(&s, "box");
    if let Some(m) = b.as_object_mut() {
        m.insert("parent", Value::String("top".into()));
        m.insert("matteSource", Value::String("top".into()));
    }
    if let Some(m) = a.as_object_mut() {
        m.insert("from", Value::Number(3.0));
    }
    run(
        &mut s,
        LayerCommand::Paste {
            comp: None,
            layers: vec![a, b],
            new_ids: vec!["pa".into(), "pb".into()],
            index: Some(1),
            time: Some(5.0),
            foreign: false,
        },
    );
    let order = ids(&s);
    assert_eq!(&order[1..3], &["pa".to_owned(), "pb".to_owned()]);
    assert_eq!(
        num(&layer(&s, "pa"), &["from"]),
        7.0,
        "the block starts at the box (1 s → 5 s)"
    );
    assert_eq!(num(&layer(&s, "pb"), &["from"]), 5.0);
    assert_eq!(get(&layer(&s, "pb"), &["parent"]).as_str(), Some("pa"));
    assert_eq!(get(&layer(&s, "pb"), &["matteSource"]).as_str(), Some("pa"));
}

#[test]
fn paste_keeps_a_matte_in_the_target_and_clears_an_absent_one() {
    let mut s = store();
    for (matte, id, expected) in [
        ("top", "with-matte", Some("top")),
        ("foreign", "without-matte", None),
    ] {
        let mut copied = layer(&s, "box");
        copied.as_object_mut().unwrap().insert("matteSource", Value::from(matte));
        run(&mut s, LayerCommand::Paste {
            comp: None, layers: vec![copied], new_ids: vec![id.into()], index: None, time: None, foreign: false,
        });
        assert_eq!(layer(&s, id).get("matteSource").and_then(Value::as_str), expected);
    }
}

/// From another document, bindings to layers outside the pasted set name
/// unrelated content that happens to share an id: they are cleared. Bindings
/// inside the set follow the copies; a same-document paste keeps the target's.
#[test]
fn a_foreign_paste_clears_bindings_outside_the_pasted_set() {
    // The target has a group "g" as well as the layer "top".
    let mut s = store_with(|p| {
        let layers = p.as_object_mut().unwrap().get_mut("layers").unwrap().as_array_mut().unwrap();
        layers.insert(0, parse(r#"{"id":"g","type":"group","name":"G","from":0,"dur":10,"p":{}}"#).unwrap());
    });
    let source = layer(&s, "box");
    let bound = |id: &str, to: &str| {
        let mut l = source.clone();
        let m = l.as_object_mut().unwrap();
        m.insert("id", Value::from(id));
        for key in ["parent", "matteSource"] {
            m.insert(key, Value::from(to));
        }
        m.insert("group", Value::from(if to == "top" { "g" } else { to }));
        m.insert(
            "fx",
            parse(&format!(
                r#"[{{"id":"fx-{id}","type":"displace","on":true,"p":{{}},"inputs":{{"map":{{"kind":"layer","layerId":"{to}"}}}}}}]"#
            ))
            .unwrap(),
        );
        l
    };
    let input = |l: &Value| get(l, &["fx"]).as_array().unwrap()[0].get("inputs").unwrap()
        .get("map").unwrap().get("layerId").cloned().unwrap();
    for (foreign, id, kept) in [(true, "foreign-child", None), (false, "local-child", Some("top"))] {
        run(&mut s, LayerCommand::Paste {
            comp: None, layers: vec![bound("child", "top")], new_ids: vec![id.into()], index: None, time: None, foreign,
        });
        let pasted = layer(&s, id);
        for key in ["parent", "matteSource"] {
            assert_eq!(pasted.get(key).and_then(Value::as_str), kept, "{key}, foreign {foreign}");
        }
        assert_eq!(
            pasted.get("group").and_then(Value::as_str),
            kept.map(|_| "g"),
            "group, foreign {foreign}"
        );
        assert_eq!(input(&pasted).as_str(), kept, "effect input, foreign {foreign}");
    }
    // A parent pasted with its child still binds it.
    let mut parent = source.clone();
    parent.as_object_mut().unwrap().insert("id", Value::from("p"));
    run(&mut s, LayerCommand::Paste {
        comp: None, layers: vec![parent, bound("c", "p")], new_ids: vec!["np".into(), "nc".into()],
        index: None, time: None, foreign: true,
    });
    let child = layer(&s, "nc");
    assert_eq!(child.get("parent").and_then(Value::as_str), Some("np"));
    assert_eq!(child.get("matteSource").and_then(Value::as_str), Some("np"));
    assert_eq!(input(&child).as_str(), Some("np"));
}

#[test]
fn pasted_embedded_media_is_admitted_atomically_with_the_layer() {
    use pm_kernel::commands::media::{CopiedMedia, MediaCommand};
    use pm_kernel::project_io::{MediaEntry, MediaSource};
    use std::sync::Arc;

    let mut s = store();
    let asset = MediaCommand::AddCopy {
        asset_id: "pasted-image".into(),
        asset: parse(r#"{"kind":"image","name":"Pasted image","persisted":true}"#).unwrap(),
        media: Some(CopiedMedia(Arc::new(MediaEntry {
            id: "source-image".into(),
            media_type: "image/png".into(),
            revision: "source-revision".into(),
            source: MediaSource::Memory(Arc::from(&b"synthetic image bytes"[..])),
        }))),
        originals: vec![],
    };
    let mut clipboard = layer(&s, "clip");
    clipboard.as_object_mut().unwrap().get_mut("d").unwrap().as_object_mut().unwrap()
        .insert("asset", Value::from("pasted-image"));
    let paste = |id: &str| LayerCommand::Paste {
        comp: None, layers: vec![clipboard.clone()], new_ids: vec![id.into()], index: None, time: None, foreign: false,
    };
    assert!(s.transact("Paste", Origin::Interface, &[asset.clone().into(), paste("top").into()]).is_err());
    assert!(s.media().get("pasted-image").is_none());
    assert!(s.root().unwrap().get("assets").unwrap().get("pasted-image").is_none());

    s.transact("Paste", Origin::Interface, &[asset.into(), paste("pasted-layer").into()]).unwrap().unwrap();
    assert_eq!(get(&layer(&s, "pasted-layer"), &["d", "asset"]).as_str(), Some("pasted-image"));
    let copied = s.media().get("pasted-image").unwrap();
    let MediaSource::Memory(bytes) = &copied.source else { panic!("clipboard bytes were lost") };
    assert_eq!(bytes.as_ref(), b"synthetic image bytes");
    s.undo().unwrap();
    assert!(!ids(&s).contains(&"pasted-layer".into()));
    assert!(s.root().unwrap().get("assets").unwrap().get("pasted-image").is_none());
    s.redo().unwrap();
    assert_eq!(get(&layer(&s, "pasted-layer"), &["d", "asset"]).as_str(), Some("pasted-image"));
    assert!(s.media().get("pasted-image").is_some());
}

#[test]
fn an_inserted_block_keeps_names_group_local_poses_and_locks_in_one_step() {
    let mut s = store();
    let before = s.revision();
    let mut group = add("fg", "group");
    group.name = Some("Card".into());
    let mut child = add("fr", "shape");
    child.name = Some("Top".into());
    child.properties.insert("position.x", Value::Number(12.0));
    let block = |group: AddLayer, child: AddLayer, of: &str| LayerCommand::InsertBlock {
        label: "Paste Figma layers".into(),
        layers: vec![
            BlockLayer {
                add: group,
                group: None,
                locked: false,
            },
            BlockLayer {
                add: child,
                group: Some(of.into()),
                locked: true,
            },
        ],
    };
    let e = refused(
        &mut s,
        block(group.clone(), child.clone(), "top"),
        Origin::Interface,
    );
    assert_eq!(e.to_string(), "Unknown group layer: top");
    run(&mut s, block(group, child, "fg"));
    assert_eq!(s.revision(), before + 1);
    assert_eq!(&ids(&s)[..3], &["fg", "fr", "top"]);
    let fr = layer(&s, "fr");
    // Not renumbered like Paste, and not moved to keep a world pose.
    assert_eq!(get(&fr, &["name"]).as_str(), Some("Top"));
    assert_eq!(num(&fr, &["p", "position.x", "v"]), 12.0);
    assert_eq!(get(&fr, &["group"]).as_str(), Some("fg"));
    assert_eq!(get(&fr, &["lock"]).as_bool(), Some(true));
    assert_eq!(get(&layer(&s, "fg"), &["name"]).as_str(), Some("Card"));
}

#[test]
fn reorder_and_restack() {
    let mut s = store();
    run(
        &mut s,
        LayerCommand::Reorder {
            layer_id: "top".into(),
            index: 2,
            time: 0.0,
        },
    );
    assert_eq!(&ids(&s)[..3], &["box", "clip", "top"]);
    // Bring forward steps past one unselected unlocked layer.
    run(
        &mut s,
        LayerCommand::Restack {
            layer_ids: vec!["sound".into()],
            to: Restack::Forward,
        },
    );
    assert_eq!(&ids(&s)[..4], &["box", "clip", "sound", "top"]);
    run(
        &mut s,
        LayerCommand::Restack {
            layer_ids: vec!["sound".into()],
            to: Restack::Front,
        },
    );
    assert_eq!(ids(&s)[0], "sound");
    assert_eq!(s.history().undo_label(), Some("Bring to front"));
    // A locked layer is a barrier: "bottom" cannot pass "locked".
    let before = s.revision();
    run(
        &mut s,
        LayerCommand::Restack {
            layer_ids: vec!["bottom".into()],
            to: Restack::Front,
        },
    );
    assert_eq!(s.revision(), before, "nothing moved");
    assert_eq!(ids(&s).last().map(String::as_str), Some("bottom"));
}

// ── timing ──────────────────────────────────────────────────────────────────

fn trim_group_store() -> DocumentStore {
    store_with(|project| {
        project.as_object_mut().unwrap().insert("layers", parse(r#"[
            {"id":"g","type":"group","from":1,"dur":8,"p":{"opacity":{"v":100,"kf":[{"i":"gk","t":4,"v":50}]}}},
            {"id":"n","type":"group","group":"g","from":2,"dur":6,"p":{}},
            {"id":"leaf","type":"shape","group":"n","from":3,"dur":5,"p":{}},
            {"id":"locked","type":"shape","group":"g","from":1,"dur":8,"lock":true,"p":{}},
            {"id":"empty","type":"group","from":2,"dur":3,"p":{}}
        ]"#).unwrap());
    })
}

#[test]
fn group_trim_out_updates_explicit_layers_and_undo_restores_their_spans() {
    let mut s = trim_group_store();
    let ids = ["g", "n", "leaf", "locked", "empty"];
    let durations = |s: &DocumentStore| ids.map(|id| num(&layer(s, id), &["dur"]));
    let before = durations(&s);
    for (time, expected) in [(11., [10., 9., 8., 8., 9.]), (6., [5., 4., 3., 8., 4.])] {
        run(
            &mut s,
            TimingCommand::TrimOut {
                layer_ids: ids.map(str::to_owned).to_vec(),
                time,
            },
        );
        assert_eq!(durations(&s), expected);
        s.undo().unwrap();
        assert_eq!(durations(&s), before);
    }

    run(
        &mut s,
        TimingCommand::TrimOut {
            layer_ids: vec!["g".into()],
            time: 7.,
        },
    );
    assert_eq!(durations(&s), [6., 6., 5., 8., 3.]);
}

#[test]
fn group_trim_in_rebases_group_keys_and_preserves_the_old_end() {
    let mut s = trim_group_store();
    run(
        &mut s,
        TimingCommand::TrimIn {
            layer_ids: ["g", "n", "leaf", "locked"].map(str::to_owned).to_vec(),
            time: 4.,
        },
    );
    for (id, from, dur) in [
        ("g", 4., 5.),
        ("n", 4., 4.),
        ("leaf", 4., 4.),
        ("locked", 1., 8.),
    ] {
        let l = layer(&s, id);
        assert_eq!((num(&l, &["from"]), num(&l, &["dur"])), (from, dur), "{id}");
    }
    let g = layer(&s, "g");
    let key = get(&g, &["p", "opacity", "kf", "0"]);
    assert_eq!(num(&g, &["from"]) + num(key, &["t"]), 5.);
}

#[test]
fn trim_in_keeps_media_frames_and_clamps_to_the_source() {
    let mut s = store();
    run(
        &mut s,
        TimingCommand::TrimIn {
            layer_ids: vec!["clip".into()],
            time: 3.0,
        },
    );
    let c = layer(&s, "clip");
    assert_eq!((num(&c, &["from"]), num(&c, &["dur"])), (3.0, 3.0));
    assert_eq!(num(&c, &["d", "trim"]), 2.0, "1 s of trim + 1 s trimmed");
    // Earlier than the source start (from 3, trim 2 → 1 s) is clamped.
    run(
        &mut s,
        TimingCommand::TrimIn {
            layer_ids: vec!["clip".into()],
            time: 0.0,
        },
    );
    let c = layer(&s, "clip");
    assert_eq!((num(&c, &["from"]), num(&c, &["d", "trim"])), (1.0, 0.0));
    refused(
        &mut s,
        TimingCommand::TrimOut {
            layer_ids: vec!["clip".into(), "locked".into()],
            time: 0.0,
        },
        Origin::Interface,
    );
    assert_eq!(
        num(&layer(&s, "clip"), &["dur"]),
        5.0,
        "refusal preserves the clip"
    );
    assert_eq!(
        num(&layer(&s, "locked"), &["dur"]),
        10.0,
        "locked layers are skipped"
    );
}

#[test]
fn moves_brackets_slip_and_stagger() {
    let mut s = store();
    run(
        &mut s,
        TimingCommand::Move {
            layer_ids: vec!["box".into()],
            delta: 0.5,
        },
    );
    assert_eq!(num(&layer(&s, "box"), &["from"]), 1.5);
    run(
        &mut s,
        TimingCommand::MoveOutTo {
            layer_ids: vec!["box".into()],
            time: 10.0,
        },
    );
    assert_eq!(num(&layer(&s, "box"), &["from"]), 6.0);
    run(
        &mut s,
        TimingCommand::MoveInTo {
            layer_ids: vec!["box".into()],
            time: 0.0,
        },
    );
    assert_eq!(num(&layer(&s, "box"), &["from"]), 0.0);
    run(
        &mut s,
        TimingCommand::Slip {
            layer_id: "clip".into(),
            source_in: 3.0,
        },
    );
    assert_eq!(num(&layer(&s, "clip"), &["d", "trim", "v"]), 3.0);
    let e = refused(
        &mut s,
        TimingCommand::Slip {
            layer_id: "clip".into(),
            source_in: 5.0,
        },
        Origin::Interface,
    );
    assert_eq!(e.to_string(), "Slip exceeds available source handles.");
    run(
        &mut s,
        TimingCommand::Stagger {
            layer_ids: vec!["bottom".into(), "top".into(), "box".into()],
            step: 0.25,
        },
    );
    assert_eq!(num(&layer(&s, "bottom"), &["from"]), 0.0);
    assert_eq!(num(&layer(&s, "top"), &["from"]), 0.25);
    assert_eq!(num(&layer(&s, "box"), &["from"]), 0.5);
    assert!(matches!(
        refused(
            &mut s,
            TimingCommand::Move {
                layer_ids: vec!["locked".into()],
                delta: 1.0
            },
            Origin::Interface
        ),
        CommandError::Locked { .. }
    ));
}

#[test]
fn split_makes_a_continuous_tail_above_the_head() {
    let mut s = store();
    run(
        &mut s,
        TimingCommand::Split {
            layer_ids: vec!["clip".into(), "sound".into(), "bottom".into()],
            time: 3.0,
            new_ids: vec!["clipB".into(), "soundB".into(), "bottomB".into()],
        },
    );
    let order = ids(&s);
    let at = order.iter().position(|i| i == "clipB").unwrap();
    assert_eq!(order[at + 1], "clip", "the tail sits above its head");
    let head = layer(&s, "clip");
    let tail = layer(&s, "clipB");
    assert_eq!((num(&head, &["from"]), num(&head, &["dur"])), (2.0, 1.0));
    assert_eq!((num(&tail, &["from"]), num(&tail, &["dur"])), (3.0, 3.0));
    assert_eq!(num(&tail, &["d", "trim"]), 2.0, "the source continues");
    // Keys re-based: head key at local 1 (comp 3) is local 0 on the tail.
    let tk: Vec<f64> = get(&tail, &["p", "opacity", "kf"])
        .as_array()
        .unwrap()
        .iter()
        .map(|k| num(k, &["t"]))
        .collect();
    assert_eq!(tk, vec![0.0, 2.0]);
    let st = layer(&s, "soundB");
    assert_eq!(num(&st, &["d", "fadeIn"]), 0.0);
    assert_eq!(num(&layer(&s, "sound"), &["d", "fadeOut"]), 0.0);
    assert_eq!(s.history().len(), 1);
    s.undo().unwrap();
    assert_eq!(ids(&s), ids(&store()));
}

// ── groups ──────────────────────────────────────────────────────────────────

#[test]
fn group_and_ungroup_keep_poses_and_undo_in_one_step() {
    let mut s = store();
    run(
        &mut s,
        GroupCommand::Group {
            layer_ids: vec!["box".into(), "top".into()],
            group_id: "g".into(),
            name: Some("  ".into()),
            time: 0.0,
        },
    );
    let order = ids(&s);
    assert_eq!(
        &order[..3],
        &["g", "top", "box"],
        "the group sits above its first member"
    );
    let g = layer(&s, "g");
    assert_eq!(get(&g, &["name"]).as_str(), Some("Group"));
    assert_eq!(get(&layer(&s, "box"), &["group"]).as_str(), Some("g"));
    // The pivot moved to the members' bounds center, members unchanged.
    let gx = num(&g, &["p", "position.x", "v"]);
    assert_eq!(gx, num(&g, &["p", "anchor.x", "v"]));
    assert_eq!(num(&layer(&s, "box"), &["p", "position.x", "v"]), 50.0);
    run(
        &mut s,
        GroupCommand::Ungroup {
            group_ids: vec!["g".into()],
            time: 0.0,
        },
    );
    assert!(!ids(&s).contains(&"g".to_owned()));
    assert!(get(&layer(&s, "box"), &["group"]).is_null());
    assert_eq!(num(&layer(&s, "box"), &["p", "position.x", "v"]), 50.0);
    s.undo().unwrap();
    s.undo().unwrap();
    assert_eq!(ids(&s), ids(&store()));

    let e = refused(
        &mut s,
        GroupCommand::Group {
            layer_ids: vec!["locked".into()],
            group_id: "g2".into(),
            name: None,
            time: 0.0,
        },
        Origin::Interface,
    );
    assert!(matches!(e, CommandError::Locked { .. }));
    let e = refused(
        &mut s,
        GroupCommand::Ungroup {
            group_ids: vec!["top".into()],
            time: 0.0,
        },
        Origin::Interface,
    );
    assert_eq!(e.to_string(), "Select a group to ungroup");
}

#[test]
fn move_to_group_and_group_strips() {
    let mut s = store();
    run(
        &mut s,
        GroupCommand::Group {
            layer_ids: vec!["top".into()],
            group_id: "g".into(),
            name: Some("Rig".into()),
            time: 0.0,
        },
    );
    run(
        &mut s,
        GroupCommand::MoveToGroup {
            layer_ids: vec!["box".into()],
            group: Some("g".into()),
            time: 0.0,
        },
    );
    assert_eq!(get(&layer(&s, "box"), &["group"]).as_str(), Some("g"));
    assert_eq!(
        &ids(&s)[..3],
        &["g", "top", "box"],
        "members follow their group"
    );
    // Moving the group strip moves its members.
    run(
        &mut s,
        TimingCommand::Move {
            layer_ids: vec!["g".into()],
            delta: 1.0,
        },
    );
    assert_eq!(num(&layer(&s, "box"), &["from"]), 2.0);
    assert_eq!(num(&layer(&s, "top"), &["from"]), 1.0);
    let e = refused(
        &mut s,
        GroupCommand::MoveToGroup {
            layer_ids: vec!["g".into()],
            group: Some("g".into()),
            time: 0.0,
        },
        Origin::Interface,
    );
    assert_eq!(e.to_string(), "Grouping would create a cycle");
}

#[test]
fn key_drags_restart_from_the_pointer_down_state() {
    let mut s = store();
    let g = s.begin_gesture("Move keyframe", Origin::Interface).unwrap();
    // Passing over kc2 (local 3) removes it; moving on brings it back.
    for delta in [2.0, 1.0] {
        s.update_gesture_from_start(
            g,
            &[KeyframeCommand::Move {
                key_ids: vec!["kc1".into()],
                delta,
            }
            .into()],
        )
        .unwrap();
    }
    s.commit_gesture(g).unwrap();
    let keys = get(&layer(&s, "clip"), &["p", "opacity", "kf"])
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(keys.len(), 2, "the passed key came back");
    assert_eq!(num(&keys[0], &["t"]), 2.0);
    assert_eq!(s.history().len(), 1);
}

fn projected_anchor(s: &DocumentStore, id: &str) -> (f64, f64) {
    let loc = pm_kernel::model::find_layer(s.root().unwrap(), id).unwrap();
    let snapshot = s.snapshot();
    let mut edit =
        pm_edit::Edit::new(&snapshot.document, "C1", "C1", None, Default::default()).unwrap();
    edit.read(|scope| {
        let l = &scope.layers()[loc.index];
        let x = scope.value3d(l, "anchor.x", 0.0, 0.0)?;
        let y = scope.value3d(l, "anchor.y", 0.0, 0.0)?;
        let m = scope.plane_matrix(l, 0.0, false)?;
        Ok(pm_eval::space3d::project_point(&m, x, y))
    })
    .unwrap()
}

fn close(actual: f64, expected: f64) {
    assert!((actual - expected).abs() < 1e-7, "{actual} != {expected}");
}

#[test]
fn anchor_align_single_off_centre_and_one_named_undo_step() {
    use pm_kernel::{TransformCommand, commands::transform::AlignMode};
    let mut s = store_with(|p| {
        let l = &mut p
            .as_object_mut()
            .unwrap()
            .get_mut("layers")
            .unwrap()
            .as_array_mut()
            .unwrap()[1];
        l.as_object_mut()
            .unwrap()
            .get_mut("p")
            .unwrap()
            .as_object_mut()
            .unwrap()
            .insert("anchor.x", parse(r#"{"v":137,"kf":[]}"#).unwrap());
    });
    let original = layer(&s, "box");
    run(
        &mut s,
        TransformCommand::Align {
            layer_ids: vec!["box".into()],
            mode: AlignMode::HorizontalCenter,
            time: 0.0,
        },
    );
    close(projected_anchor(&s, "box").0, 100.0);
    assert_eq!(s.history().len(), 1);
    assert_eq!(s.history().undo_label(), Some("Align Horizontal Centres"));
    s.undo().unwrap();
    assert_eq!(layer(&s, "box"), original);
}

#[test]
fn anchor_align_selection_left_skips_locked_and_is_idempotent() {
    use pm_kernel::{TransformCommand, commands::transform::AlignMode};
    let mut s = store();
    let original = layer(&s, "locked");
    let before_box = projected_anchor(&s, "box");
    let before_top = projected_anchor(&s, "top");
    let shift = 0.0 - before_box.0.min(before_top.0);
    let command = || TransformCommand::Align {
        layer_ids: vec!["box".into(), "locked".into(), "top".into()],
        mode: AlignMode::Left,
        time: 0.0,
    };
    run(&mut s, command());
    close(projected_anchor(&s, "box").0, before_box.0 + shift);
    close(projected_anchor(&s, "top").0, before_top.0 + shift);
    assert_eq!(layer(&s, "locked"), original);
    assert_eq!(s.history().len(), 1);
    let before = s.revision();
    run(&mut s, command());
    assert_eq!(s.revision(), before);
}

#[test]
fn anchor_align_multi_selection_centers_selection_midpoint_preserving_spacing() {
    use pm_kernel::{TransformCommand, commands::transform::AlignMode};
    let mut s = store();
    let a = projected_anchor(&s, "top");
    let b = projected_anchor(&s, "box");
    let spacing_y = b.1 - a.1;
    run(
        &mut s,
        TransformCommand::Align {
            layer_ids: vec!["top".into(), "box".into()],
            mode: AlignMode::VerticalCenter,
            time: 0.0,
        },
    );
    let a_after = projected_anchor(&s, "top");
    let b_after = projected_anchor(&s, "box");
    // Comp height is 100 -> midpoint of selection moves to 50 while relative spacing stays intact.
    close((a_after.1 + b_after.1) / 2.0, 50.0);
    close(b_after.1 - a_after.1, spacing_y);
}

#[test]
fn new_text_centers_anchor_y_and_center_anchor_vertical_preserves_x() {
    use pm_kernel::{LayerCommand, TransformCommand};
    let mut s = store();
    run(&mut s, LayerCommand::Add(Box::new(add("t1", "text"))));
    let t1 = layer(&s, "t1");
    // Default text size is 128 -> vertically centered anchor.y = 64.
    close(num(&t1, &["p", "anchor.y", "v"]), 64.0);
    close(num(&t1, &["p", "anchor.x", "v"]), 0.0);

    // Explicit anchor.y (e.g. paragraph drag pinning top edge) is respected.
    let mut add2 = add("t2", "text");
    add2.properties.insert("anchor.y", Value::Number(0.0));
    run(&mut s, LayerCommand::Add(Box::new(add2)));
    close(num(&layer(&s, "t2"), &["p", "anchor.y", "v"]), 0.0);

    // CenterAnchorVertical updates anchor.y while preserving anchor.x and visual position.
    let mut solid = add("s1", "solid");
    solid.properties.insert("anchor.x", Value::Number(12.0));
    solid.properties.insert("anchor.y", Value::Number(0.0));
    run(&mut s, LayerCommand::Add(Box::new(solid)));
    let before_pos_y = num(&layer(&s, "s1"), &["p", "position.y", "v"]);
    run(
        &mut s,
        TransformCommand::CenterAnchorVertical {
            layer_ids: vec!["s1".into()],
            time: 0.0,
        },
    );
    let after = layer(&s, "s1");
    let ay = num(&after, &["p", "anchor.y", "v"]);
    close(ay, 50.0);
    close(num(&after, &["p", "anchor.x", "v"]), 12.0);
    close(num(&after, &["p", "position.y", "v"]), before_pos_y + ay);
}

#[test]
fn anchor_align_parent_and_child_3d_projection() {
    use pm_kernel::{TransformCommand, commands::transform::AlignMode};
    for three_d in [false, true] {
        let mut s = store_with(|p| {
            let layers = p
                .as_object_mut()
                .unwrap()
                .get_mut("layers")
                .unwrap()
                .as_array_mut()
                .unwrap();
            let parent = layers[0].as_object_mut().unwrap();
            parent.insert("threeD", Value::Bool(three_d));
            let props = parent.get_mut("p").unwrap().as_object_mut().unwrap();
            for (key, v) in [
                ("rotation", 27.0),
                ("rotation.y", 32.0),
                ("position.z", 130.0),
                ("scale.x", 170.0),
            ] {
                props.insert(key, parse(&format!(r#"{{"v":{v},"kf":[]}}"#)).unwrap());
            }
            let child = layers[1].as_object_mut().unwrap();
            child.insert("parent", Value::from("top"));
            child.insert("threeD", Value::Bool(three_d));
        });
        let a = projected_anchor(&s, "top");
        let b = projected_anchor(&s, "box");
        let shift = 100.0 - (a.0 + b.0) / 2.0;
        // Child first in selection deliberately exercises ancestor ordering.
        run(
            &mut s,
            TransformCommand::Align {
                layer_ids: vec!["box".into(), "top".into()],
                mode: AlignMode::HorizontalCenter,
                time: 0.0,
            },
        );
        close(projected_anchor(&s, "top").0, a.0 + shift);
        close(projected_anchor(&s, "box").0, b.0 + shift);
        close(projected_anchor(&s, "top").1, a.1);
        close(projected_anchor(&s, "box").1, b.1);
        assert_eq!(s.history().len(), 1);
    }
}

#[test]
fn anchor_distribute_spaces_anchors_and_undoes_once() {
    use pm_kernel::{TransformCommand, commands::transform::Spread};
    let mut s = store();
    let original = layer(&s, "top");
    run(
        &mut s,
        TransformCommand::Distribute {
            layer_ids: vec!["box".into(), "bottom".into(), "top".into()],
            spread: Spread::HorizontalSpace,
            time: 0.0,
        },
    );
    close(projected_anchor(&s, "bottom").0, 0.0);
    close(projected_anchor(&s, "top").0, 25.0);
    close(projected_anchor(&s, "box").0, 50.0);
    assert_eq!(s.history().len(), 1);
    assert_eq!(s.history().undo_label(), Some("Distribute Horizontally"));
    s.undo().unwrap();
    assert_eq!(layer(&s, "top"), original);
}

#[test]
fn anchor_align_all_edges_centres_and_group_anchor() {
    use pm_kernel::{TransformCommand, commands::transform::AlignMode};
    for (mode, expected, horizontal) in [
        (AlignMode::Left, 0., true),
        (AlignMode::Right, 200., true),
        (AlignMode::HorizontalCenter, 100., true),
        (AlignMode::Top, 0., false),
        (AlignMode::Bottom, 100., false),
        (AlignMode::VerticalCenter, 50., false),
    ] {
        let mut s = store_with(|p| {
            let layers = p
                .as_object_mut()
                .unwrap()
                .get_mut("layers")
                .unwrap()
                .as_array_mut()
                .unwrap();
            layers[0]
                .as_object_mut()
                .unwrap()
                .insert("type", Value::from("group"));
            layers[1]
                .as_object_mut()
                .unwrap()
                .insert("group", Value::from("top"));
        });
        run(
            &mut s,
            TransformCommand::Align {
                layer_ids: vec!["top".into()],
                mode,
                time: 0.0,
            },
        );
        let anchor = projected_anchor(&s, "top");
        close(if horizontal { anchor.0 } else { anchor.1 }, expected);
        // The member keeps its local Position when the group moves.
        close(num(&layer(&s, "box"), &["p", "position.x", "v"]), 50.);
    }
}

#[test]
fn anchor_distribute_parented_3d_on_both_axes() {
    use pm_kernel::{TransformCommand, commands::transform::Spread};
    for horizontal in [true, false] {
        let mut s = store_with(|p| {
            let layers = p
                .as_object_mut()
                .unwrap()
                .get_mut("layers")
                .unwrap()
                .as_array_mut()
                .unwrap();
            for i in [0, 1, 5] {
                let l = layers[i].as_object_mut().unwrap();
                l.insert("threeD", Value::Bool(true));
                let props = l.get_mut("p").unwrap().as_object_mut().unwrap();
                props.insert(
                    "position.z",
                    parse(&format!(r#"{{"v":{},"kf":[]}}"#, i * 90)).unwrap(),
                );
            }
            layers[1]
                .as_object_mut()
                .unwrap()
                .insert("parent", Value::from("top"));
        });
        let before: Vec<_> = ["top", "box", "bottom"]
            .iter()
            .map(|id| projected_anchor(&s, id))
            .collect();
        let coord = |p: &(f64, f64)| if horizontal { p.0 } else { p.1 };
        let lo = before.iter().map(coord).fold(f64::INFINITY, f64::min);
        let hi = before.iter().map(coord).fold(f64::NEG_INFINITY, f64::max);
        run(
            &mut s,
            TransformCommand::Distribute {
                layer_ids: vec!["box".into(), "top".into(), "bottom".into()],
                spread: if horizontal {
                    Spread::HorizontalSpace
                } else {
                    Spread::VerticalSpace
                },
                time: 0.0,
            },
        );
        let mut after: Vec<_> = ["top", "box", "bottom"]
            .iter()
            .map(|id| coord(&projected_anchor(&s, id)))
            .collect();
        after.sort_by(f64::total_cmp);
        for (k, value) in after.iter().enumerate() {
            close(*value, lo + (hi - lo) * k as f64 / 2.);
        }
        assert_eq!(s.history().len(), 1);
    }
}

fn delete_groups_store() -> DocumentStore {
    DocumentStore::new_untitled(
        parse(
            r#"{"id":"P","w":200,"h":100,"fps":30,"dur":10,"assets":{},"layers":[
      {"id":"g","type":"group","name":"Group","p":{}},
      {"id":"nested","type":"group","group":"g","p":{}},
      {"id":"child","type":"shape","group":"nested","p":{}},
      {"id":"other","type":"group","p":{}},
      {"id":"sibling","type":"shape","group":"other","p":{}},
      {"id":"locked","type":"shape","name":"Locked","lock":true,"p":{}},
      {"id":"pre","type":"precomp","d":{"comp":"C2"},"p":{}}
    ],"comps":{"C2":{"id":"C2","w":200,"h":100,"fps":30,"dur":10,"layers":[
      {"id":"inside","type":"group","p":{}},{"id":"inner","type":"shape","group":"inside","p":{}}
    ]}}}"#,
        )
        .unwrap(),
    )
}

#[test]
fn delete_groups_overlaps_different_parents_and_precomp_restore_in_one_undo() {
    for targets in [
        vec!["g", "nested", "child", "g"],
        vec!["nested", "sibling"],
        vec!["g", "inside", "inner"],
        vec!["pre", "inside", "g"],
        vec!["stale-after-undo", "g", "child"],
    ] {
        let mut s = delete_groups_store();
        let before = s.root().unwrap().to_value();
        run(
            &mut s,
            LayerCommand::Delete {
                layer_ids: targets.iter().map(|id| (*id).into()).collect(),
            },
        );
        for id in &targets {
            assert!(
                pm_kernel::model::find_layer(s.root().unwrap(), id).is_none(),
                "{id} survived {targets:?}"
            );
        }
        s.undo().unwrap();
        assert_eq!(s.root().unwrap().to_value(), before, "{targets:?}");
        s.redo().unwrap();
        s.undo().unwrap();
        assert_eq!(s.root().unwrap().to_value(), before);
    }
}

#[test]
fn delete_groups_skips_locked_instead_of_rejecting_the_selection() {
    let mut s = delete_groups_store();
    let before = s.root().unwrap().to_value();
    run(
        &mut s,
        LayerCommand::Delete {
            layer_ids: vec!["g".into(), "locked".into()],
        },
    );
    assert!(!ids(&s).contains(&"g".into()));
    assert!(ids(&s).contains(&"locked".into()));
    s.undo().unwrap();
    assert_eq!(s.root().unwrap().to_value(), before);
}

#[test]
fn delete_groups_transformed_group_with_locked_child_is_skipped_with_world_pose_unchanged() {
    let mut project = parse(PROJECT).unwrap();
    let layers = project
        .as_object_mut()
        .unwrap()
        .get_mut("layers")
        .unwrap()
        .as_array_mut()
        .unwrap();
    // An actual translated, rotated, nonuniformly scaled group.
    layers[0]
        .as_object_mut()
        .unwrap()
        .insert("type", Value::String("group".into()));
    for (path, value) in [
        ("position.x", 230.),
        ("position.y", 80.),
        ("rotation", 35.),
        ("scale.x", 170.),
        ("scale.y", 65.),
    ] {
        layers[0]
            .as_object_mut()
            .unwrap()
            .get_mut("p")
            .unwrap()
            .as_object_mut()
            .unwrap()
            .get_mut(path)
            .unwrap()
            .as_object_mut()
            .unwrap()
            .insert("v", Value::Number(value));
    }
    layers[1]
        .as_object_mut()
        .unwrap()
        .insert("group", Value::String("top".into()));
    layers[1]
        .as_object_mut()
        .unwrap()
        .insert("lock", Value::Bool(true));
    let mut s = DocumentStore::new_untitled(project);
    let before = s.root().unwrap().to_value();
    let group = layer(&s, "top");
    let child = layer(&s, "box");
    let pose = s.queries().world_matrix(None, "box", 0.).unwrap();
    run(
        &mut s,
        LayerCommand::Delete {
            layer_ids: vec!["top".into(), "box".into(), "clip".into()],
        },
    );
    assert_eq!(layer(&s, "top"), group);
    assert_eq!(layer(&s, "box"), child);
    assert_eq!(s.queries().world_matrix(None, "box", 0.).unwrap(), pose);
    assert!(
        !ids(&s).contains(&"clip".into()),
        "unrelated editable layers still delete"
    );
    assert_eq!(s.history().len(), 1);
    s.undo().unwrap();
    assert_eq!(s.root().unwrap().to_value(), before);
}

// Timeline time is `from + local`; source time is `local * speed + trim`.
// Cutting an edge must preserve both mappings throughout the remaining span.
fn timing_fixture(kind: &str, remap: bool) -> DocumentStore {
    let mut p = parse(PROJECT).unwrap();
    let mut l = layer(&store(), "clip");
    let m = l.as_object_mut().unwrap();
    m.insert("type", Value::from(kind));
    m.insert("threeD", Value::Bool(true));
    m.insert("parent", Value::from("top"));
    m.insert("fx", parse(r#"[{"id":"f","type":"blur","on":true,"p":{"amount":{"v":1,"kf":[{"t":1,"v":2,"i":"fk"}]}}}]"#).unwrap());
    m.insert(
        "masks",
        parse(r#"[{"id":"m","p":{"opacity":{"v":100,"kf":[{"t":1,"v":50,"i":"mk"}]}}}]"#).unwrap(),
    );
    let d = m.get_mut("d").unwrap().as_object_mut().unwrap();
    d.insert("speed", Value::Number(2.0));
    if remap {
        d.insert("timeRemap", Value::Bool(true));
        d.insert(
            "sourceTime",
            parse(r#"{"v":0,"kf":[{"t":0,"v":1,"i":"r0"},{"t":4,"v":9,"i":"r1"}]}"#).unwrap(),
        );
    }
    p.as_object_mut()
        .unwrap()
        .insert("layers", Value::Array(vec![l]));
    if kind == "group" {
        let mut child = layer(&store(), "box");
        let m = child.as_object_mut().unwrap();
        m.insert("group", Value::from("clip"));
        m.insert("from", Value::Number(2.0));
        p.as_object_mut()
            .unwrap()
            .get_mut("layers")
            .unwrap()
            .as_array_mut()
            .unwrap()
            .push(child);
    }
    DocumentStore::new_untitled(p)
}

fn timing_sample(s: &DocumentStore, id: &str, t: f64) -> (f64, f64) {
    let doc = pm_model::Document::from_root(Some(s.root().unwrap().clone()), s.revision());
    let comp = pm_eval::Comp::resolve(&doc, "C1").unwrap();
    let mut ev = pm_eval::Evaluator::new();
    let mut scope = pm_eval::Scope::open(&mut ev, &comp);
    let l = comp
        .layers()
        .iter()
        .find(|l| {
            l.get("id")
                .is_some_and(|v| v.to_value().as_str() == Some(id))
        })
        .unwrap();
    let source = scope.source_time(l, t, None).unwrap();
    let opacity = scope
        .channel_p(l, l.get("p").unwrap().get("opacity"), t, "opacity")
        .unwrap()
        .to_number();
    (source, opacity)
}

#[test]
fn split_every_kind_preserves_span_comp_keys_attributes_and_one_undo() {
    for kind in [
        "precomp", "video", "audio", "image", "shape", "text", "group", "solid",
    ] {
        for remap in [false, true] {
            if remap && !matches!(kind, "precomp" | "video") {
                continue;
            }
            let mut s = timing_fixture(kind, remap);
            let before = s.root().unwrap().to_value();
            let samples = [3. - 1. / 30., 3. + 1. / 30.].map(|t| timing_sample(&s, "clip", t));
            run(
                &mut s,
                TimingCommand::Split {
                    layer_ids: vec!["clip".into()],
                    time: 3.,
                    new_ids: vec!["tail".into()],
                },
            );
            let a = layer(&s, "clip");
            let b = layer(&s, "tail");
            assert_eq!((num(&a, &["from"]), num(&a, &["dur"])), (2., 1.), "{kind}");
            assert_eq!((num(&b, &["from"]), num(&b, &["dur"])), (3., 3.), "{kind}");
            let order = ids(&s);
            assert!(
                order.iter().position(|i| i == "tail").unwrap()
                    < order.iter().position(|i| i == "clip").unwrap()
            );
            for field in ["threeD", "parent", "fx", "masks"] {
                // Clone renews key IDs; values and comp times are checked separately.
                if field == "fx" || field == "masks" {
                    continue;
                }
                assert_eq!(a.get(field), b.get(field), "{kind}: {field}");
            }
            for path in [["p", "opacity"], ["fx", "0"], ["masks", "0"]] {
                let (ap, bp) = if path[0] == "p" {
                    (get(&a, &path), get(&b, &path))
                } else {
                    (
                        get(
                            &a,
                            &[
                                path[0],
                                "0",
                                "p",
                                if path[0] == "fx" { "amount" } else { "opacity" },
                            ],
                        ),
                        get(
                            &b,
                            &[
                                path[0],
                                "0",
                                "p",
                                if path[0] == "fx" { "amount" } else { "opacity" },
                            ],
                        ),
                    )
                };
                assert_eq!(
                    num(ap, &["kf", "0", "t"]) + 2.,
                    num(bp, &["kf", "0", "t"]) + 3.
                );
            }
            if matches!(kind, "precomp" | "video" | "audio") {
                for (i, (id, t)) in [("clip", 3. - 1. / 30.), ("tail", 3. + 1. / 30.)]
                    .into_iter()
                    .enumerate()
                {
                    let actual = timing_sample(&s, id, t);
                    assert!(
                        (actual.0 - samples[i].0).abs() < 1e-8,
                        "{kind} remap={remap}: {actual:?} != {:?}",
                        samples[i]
                    );
                    assert!((actual.1 - samples[i].1).abs() < 1e-8);
                }
            }
            assert_eq!(s.history().len(), 1);
            s.undo().unwrap();
            assert_eq!(s.root().unwrap().to_value(), before);
        }
    }
}

#[test]
fn trim_edges_keep_source_and_animation_while_move_shifts_both() {
    for kind in ["precomp", "video", "image", "shape", "text", "audio"] {
        for remap in [false, true] {
            if remap && !matches!(kind, "precomp" | "video") {
                continue;
            }
            let mut s = timing_fixture(kind, remap);
            let before = s.root().unwrap().to_value();
            let expected = timing_sample(&s, "clip", 4.);
            for cmd in [
                TimingCommand::TrimIn {
                    layer_ids: vec!["clip".into()],
                    time: 3.,
                },
                TimingCommand::TrimOut {
                    layer_ids: vec!["clip".into()],
                    time: 5.,
                },
            ] {
                run(&mut s, cmd);
                let actual = timing_sample(&s, "clip", 4.);
                if matches!(kind, "precomp" | "video" | "audio") {
                    assert!((actual.0 - expected.0).abs() < 1e-8, "{kind}: source");
                }
                assert!((actual.1 - expected.1).abs() < 1e-8, "{kind}: animation");
                s.undo().unwrap();
                assert_eq!(s.root().unwrap().to_value(), before);
            }
            run(
                &mut s,
                TimingCommand::Move {
                    layer_ids: vec!["clip".into()],
                    delta: 1.,
                },
            );
            assert_eq!(timing_sample(&s, "clip", 5.), expected, "{kind}: move");
            s.undo().unwrap();
            assert_eq!(s.root().unwrap().to_value(), before);
        }
    }
}

// Ignore regenerated layer/key identities while comparing all authored values
// and links (links are normalized to each layer's index in its composition).
fn comparable_comp(mut comp: Value) -> Value {
    let ids: std::collections::HashMap<String, String> = comp
        .get("layers")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
        .map(|(i, l)| {
            (
                l.get("id").unwrap().as_str().unwrap().to_owned(),
                format!("layer-{i}"),
            )
        })
        .collect();
    fn visit(v: &mut Value, ids: &std::collections::HashMap<String, String>) {
        match v {
            Value::Object(m) => {
                for (k, v) in m.iter_mut() {
                    if k.as_str() == Some("i") {
                        *v = Value::from("key");
                    } else {
                        visit(v, ids);
                    }
                }
            }
            Value::Array(a) => {
                for v in a {
                    visit(v, ids);
                }
            }
            Value::String(s) => {
                if let Some(id) = ids.get(&s.to_string_lossy()) {
                    *v = Value::from(id.as_str());
                }
            }
            _ => {}
        }
    }
    let m = comp.as_object_mut().unwrap();
    m.remove("id");
    m.remove("name");
    visit(&mut comp, &ids);
    comp
}

#[test]
fn split_and_trim_render_identical_frames_around_cut_headlessly() {
    use pm_protocol::{
        color::Precision,
        common::{Size, Ticks},
    };
    use pm_render::{MapResolver, RenderRequest, Renderer};
    let temp = tempfile::tempdir().unwrap();
    let video = temp.path().join("frames.mp4");
    let image = temp.path().join("still.png");
    let ffmpeg = std::path::PathBuf::from(std::env::var_os("PM_FFMPEG_DIR").unwrap_or_else(|| {
        std::path::PathBuf::from(std::env::var_os("HOME").unwrap())
            .join("Library/Caches/powermove-engine/ffmpeg/out")
            .into_os_string()
    }))
    .join("bin/ffmpeg");
    let background = if cfg!(target_os = "macos") {
        ("taskpolicy", ["-b"])
    } else {
        ("nice", ["-n19"])
    };
    for (path, args) in [
        (
            &video,
            vec![
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=32x32:rate=30:duration=8",
                "-c:v",
                "mpeg4",
                "-pix_fmt",
                "yuv420p",
            ],
        ),
        (
            &image,
            vec![
                "-f",
                "lavfi",
                "-i",
                "color=c=red:size=32x32",
                "-frames:v",
                "1",
                "-threads",
                "1",
            ],
        ),
    ] {
        assert!(
            std::process::Command::new(background.0)
                .args(background.1)
                .arg(&ffmpeg)
                .args(["-v", "error", "-y"])
                .args(args)
                .arg(path)
                .status()
                .unwrap()
                .success()
        );
    }
    let mut renderer = Renderer::headless().unwrap();
    let request = RenderRequest::at_scale(Size::new(32, 32), 1., Precision::Float16);
    let mut resolver = MapResolver::default();
    resolver.paths.insert("a1".into(), video);
    resolver.paths.insert("still".into(), image);
    for kind in ["precomp", "video", "image"] {
        let mut p = parse(PROJECT).unwrap();
        let mut l = layer(&store(), "clip");
        let m = l.as_object_mut().unwrap();
        m.insert("type", Value::from(kind));
        let d = match kind {
            "precomp" => r#"{"comp":"nested","w":32,"h":32,"trim":1}"#,
            "image" => r#"{"asset":"still","w":32,"h":32,"fit":"stretch"}"#,
            _ => r#"{"asset":"a1","w":32,"h":32,"fit":"stretch","trim":1,"speed":1}"#,
        };
        m.insert("d", parse(d).unwrap());
        let transform = m.get_mut("p").unwrap().as_object_mut().unwrap();
        transform.insert("position.x", parse(r#"{"v":16,"kf":[]}"#).unwrap());
        transform.insert("position.y", parse(r#"{"v":16,"kf":[]}"#).unwrap());
        let mut child = layer(&store(), "box");
        child
            .as_object_mut()
            .unwrap()
            .insert("from", Value::Number(0.));
        let cp = child
            .as_object_mut()
            .unwrap()
            .get_mut("p")
            .unwrap()
            .as_object_mut()
            .unwrap();
        cp.insert("position.x", parse(r#"{"v":16,"kf":[]}"#).unwrap());
        cp.insert("position.y", parse(r#"{"v":16,"kf":[]}"#).unwrap());
        cp.insert(
            "opacity",
            parse(r#"{"v":0,"kf":[{"t":0,"v":0,"i":"n0"},{"t":6,"v":100,"i":"n1"}]}"#).unwrap(),
        );
        let root = p.as_object_mut().unwrap();
        root.insert("w", Value::Number(32.));
        root.insert("h", Value::Number(32.));
        root.insert("layers", Value::Array(vec![l]));
        root.insert("assets", parse(r#"{"a1":{"id":"a1","kind":"video","w":32,"h":32,"dur":8,"fps":30,"ext":"mp4","timing":2},"still":{"id":"still","kind":"image","w":32,"h":32,"ext":"png"}}"#).unwrap());
        let mut nested = parse(r##"{"nested":{"id":"nested","name":"Nested","w":32,"h":32,"fps":30,"dur":10,"bg":"#000000","comps":{},"layers":[]}}"##).unwrap();
        nested
            .as_object_mut()
            .unwrap()
            .get_mut("nested")
            .unwrap()
            .as_object_mut()
            .unwrap()
            .insert("layers", Value::Array(vec![child]));
        // A nested precomp reference stays shared, matching Duplicate Composition.
        let mut grandchild = layer(&store(), "clip");
        let gm = grandchild.as_object_mut().unwrap();
        gm.insert("id", Value::from("grandchild"));
        gm.insert("type", Value::from("precomp"));
        gm.insert("on", Value::Bool(false));
        gm.insert("parent", Value::from("box"));
        gm.insert("d", parse(r#"{"comp":"shared","w":32,"h":32}"#).unwrap());
        nested
            .as_object_mut()
            .unwrap()
            .get_mut("nested")
            .unwrap()
            .as_object_mut()
            .unwrap()
            .get_mut("layers")
            .unwrap()
            .as_array_mut()
            .unwrap()
            .push(grandchild);
        nested.as_object_mut().unwrap().insert(
            "shared",
            parse(r#"{"id":"shared","name":"Shared","w":32,"h":32,"fps":30,"dur":10,"layers":[]}"#)
                .unwrap(),
        );
        root.insert("comps", nested);
        let mut s = DocumentStore::new_untitled(p);
        let before_split = s.root().unwrap().to_value();
        let mut render = |s: &DocumentStore, t: f64| {
            let doc = pm_model::Document::from_root(Some(s.root().unwrap().clone()), s.revision());
            let frame = renderer
                .render(
                    &doc,
                    "C1",
                    Ticks::new((t * pm_time::TICKS_PER_SECOND as f64).round() as i64).unwrap(),
                    &request,
                    &resolver,
                )
                .unwrap();
            assert!(frame.failures.is_empty(), "{kind}: {:?}", frame.failures);
            let pixels = renderer.read_rgba(&frame).unwrap();
            renderer.recycle(frame);
            pixels
        };
        let times = [3. - 1. / 30., 3. + 1. / 30.];
        let original = times.map(|t| render(&s, t));
        assert!(
            original[0]
                .chunks_exact(4)
                .any(|p| p[0] > 0.01 || p[1] > 0.01 || p[2] > 0.01),
            "{kind}: fixture must render"
        );
        run(
            &mut s,
            TimingCommand::Split {
                layer_ids: vec!["clip".into()],
                time: 3.,
                new_ids: vec!["tail".into()],
            },
        );
        for (i, t) in times.into_iter().enumerate() {
            assert_eq!(render(&s, t), original[i], "{kind}: split at {t}");
        }
        if kind == "precomp" {
            let tail = layer(&s, "tail");
            let copy_id = get(&tail, &["d", "comp"]).as_str().unwrap().to_owned();
            assert_ne!(copy_id, "nested");
            let root = s.root().unwrap().to_value();
            let original_comp = get(&root, &["comps", "nested"]);
            let copy = get(&root, &["comps", &copy_id]);
            assert_eq!(get(copy, &["name"]).as_str(), Some("Nested 2"));
            assert_eq!(
                comparable_comp(original_comp.clone()),
                comparable_comp(copy.clone())
            );
            assert_eq!(
                get(copy, &["layers", "1", "d", "comp"]).as_str(),
                Some("shared")
            );
            let copied_child = get(copy, &["layers", "0", "id"])
                .as_str()
                .unwrap()
                .to_owned();
            run(
                &mut s,
                Command::SetLayerVisible {
                    layer_id: copied_child,
                    visible: false,
                },
            );
            assert_eq!(
                render(&s, times[0]),
                original[0],
                "editing B must leave A unchanged"
            );
            assert_ne!(
                render(&s, times[1]),
                original[1],
                "editing B changes only B"
            );
            s.undo().unwrap(); // child edit
        }
        s.undo().unwrap(); // split and duplicate composition together
        assert_eq!(s.root().unwrap().to_value(), before_split);
        for cmd in [
            TimingCommand::TrimIn {
                layer_ids: vec!["clip".into()],
                time: 3.,
            },
            TimingCommand::TrimOut {
                layer_ids: vec!["clip".into()],
                time: 4.,
            },
        ] {
            run(&mut s, cmd);
            assert_eq!(render(&s, times[1]), original[1], "{kind}: trim");
            s.undo().unwrap();
        }
    }
}

#[test]
fn split_and_trim_integrate_animated_video_speed() {
    for kind in ["video"] {
        let mut fixture = parse(PROJECT).unwrap();
        fixture.as_object_mut().unwrap().insert(
            "layers",
            Value::Array(vec![layer(&timing_fixture(kind, false), "clip")]),
        );
        let l = fixture
            .as_object_mut()
            .unwrap()
            .get_mut("layers")
            .unwrap()
            .as_array_mut()
            .unwrap()
            .first_mut()
            .unwrap();
        l.as_object_mut()
            .unwrap()
            .get_mut("d")
            .unwrap()
            .as_object_mut()
            .unwrap()
            .insert(
                "speed",
                parse(r#"{"v":1,"kf":[{"t":0,"v":1,"i":"s0"},{"t":4,"v":3,"i":"s1"}]}"#).unwrap(),
            );
        let mut s = DocumentStore::new_untitled(fixture);
        let expected = timing_sample(&s, "clip", 4.);
        for split in [false, true] {
            let cmd = if split {
                TimingCommand::Split {
                    layer_ids: vec!["clip".into()],
                    time: 3.,
                    new_ids: vec!["tail".into()],
                }
            } else {
                TimingCommand::TrimIn {
                    layer_ids: vec!["clip".into()],
                    time: 3.,
                }
            };
            run(&mut s, cmd);
            let actual = timing_sample(&s, if split { "tail" } else { "clip" }, 4.);
            assert!(
                (actual.0 - expected.0).abs() < 1e-8,
                "{kind}: {actual:?} != {expected:?}"
            );
            s.undo().unwrap();
        }
    }
}

#[test]
fn g3_trim_out_clamps_to_available_media() {
    let mut s = store();
    run(
        &mut s,
        TimingCommand::TrimOut {
            layer_ids: vec!["clip".into()],
            time: 20.0,
        },
    );
    assert_eq!(num(&layer(&s, "clip"), &["dur"]), 7.0);
}

#[test]
fn g3_trim_to_playhead_refuses_inversion_atomically() {
    let mut s = store();
    refused(
        &mut s,
        TimingCommand::TrimIn {
            layer_ids: vec!["clip".into()],
            time: 8.0,
        },
        Origin::Interface,
    );
    refused(
        &mut s,
        TimingCommand::TrimOut {
            layer_ids: vec!["clip".into()],
            time: 1.0,
        },
        Origin::Interface,
    );
    assert_eq!(num(&layer(&s, "clip"), &["dur"]), 4.0);
}
#[test]
fn g3_speed_two_trim_has_half_the_source_handle_length() {
    let mut s = store();
    run(
        &mut s,
        pm_kernel::ContentCommand::Set {
            layer_id: "clip".into(),
            patch: [("speed".into(), Value::from(2.0))].into_iter().collect(),
            time: 0.0,
        },
    );
    run(
        &mut s,
        TimingCommand::TrimOut {
            layer_ids: vec!["clip".into()],
            time: 20.0,
        },
    );
    assert_eq!(num(&layer(&s, "clip"), &["dur"]), 3.5);
}

#[test]
fn g3_speed_ripples_only_its_track_and_undo_restores_everything() {
    for (tracks, property) in [(false, false), (true, false), (false, true), (true, true)] {
        let mut s = store();
        run(
            &mut s,
            LayerCommand::Set {
                layer_id: "top".into(),
                patch: LayerPatch {
                    from: Some(6.),
                    ..Default::default()
                },
            },
        );
        run(&mut s, LayerCommand::Set { layer_id: "bottom".into(), patch: LayerPatch { from: Some(6.), ..Default::default() } });
        run(&mut s, TimingCommand::PinTracks { lanes: vec![("clip".into(), 0), ("top".into(), 0), ("bottom".into(), 1)] });
        let mut state = pm_kernel::state::StateSnapshot::default();
        let mut ui = pm_kernel::state::UiState::default();
        ui.timeline = std::sync::Arc::new(
            parse(if tracks {
                r#"{"mode":"tracks"}"#
            } else {
                r#"{"mode":"layers"}"#
            })
            .unwrap(),
        );
        std::sync::Arc::make_mut(&mut state.ui).insert("P".into(), ui);
        s.set_runtime_state_for_project("P", state, None);
        let before = s.root().unwrap().to_value();
        let speed: Command = if property {
            pm_kernel::PropertyCommand::Set(pm_kernel::commands::properties::SetProperty::new("clip", "c.speed", 2.0, 0.0)).into()
        } else {
            pm_kernel::ContentCommand::Set { layer_id: "clip".into(), patch: [("speed".into(), Value::from(2.0))].into_iter().collect(), time: 0.0 }.into()
        };
        run(&mut s, speed);
        assert_eq!(num(&layer(&s, "clip"), &["from"]), 2.);
        assert_eq!(num(&layer(&s, "clip"), &["dur"]), 2.);
        assert_eq!(
            num(&layer(&s, "top"), &["from"]),
            if tracks { 4. } else { 6. }
        );
        assert_eq!(num(&layer(&s, "bottom"), &["from"]), 6., "another track stays put");
        s.undo().unwrap();
        assert_eq!(s.root().unwrap().to_value(), before);
    }
}

#[test]
fn g3_intentional_time_remaps_keep_their_authored_length() {
    let mut s = store();
    run(&mut s, pm_kernel::ContentCommand::Set { layer_id: "clip".into(), patch: [("timeRemap".into(), Value::from(true))].into_iter().collect(), time: 0.0 });
    run(&mut s, TimingCommand::TrimOut { layer_ids: vec!["clip".into()], time: 20.0 });
    assert_eq!(num(&layer(&s, "clip"), &["dur"]), 18.0);
}

#[test]
fn enabling_three_d_initializes_missing_channels_and_depth_affects_projection() {
    let mut store = DocumentStore::new_untitled(parse(PROJECT).unwrap());
    let before = projected_anchor(&store, "box");
    run(
        &mut store,
        LayerCommand::Set {
            layer_id: "box".into(),
            patch: LayerPatch {
                three_d: Some(true),
                ..Default::default()
            },
        },
    );
    let layer = layer(&store, "box");
    assert_eq!(num(&layer, &["p", "perspective", "v"]), 50.);
    assert_eq!(num(&layer, &["p", "scale.z", "v"]), 100.);
    assert_eq!(num(&layer, &["p", "orientation.z", "v"]), 0.);
    assert_eq!(num(&layer, &["p", "position.x", "v"]), 50.);
    assert_eq!(projected_anchor(&store, "box"), before);

    run(
        &mut store,
        pm_kernel::PropertyCommand::Set(pm_kernel::commands::properties::SetProperty::new(
            "box",
            "position.z",
            100.,
            0.,
        )),
    );
    assert_ne!(projected_anchor(&store, "box"), before);
}

#[test]
fn duplicate_group_duplicates_all_children_and_nested_subgroups_with_remapped_links() {
    let mut s = store_with(|p| {
        p.as_object_mut().unwrap().insert(
            "layers",
            parse(
                r#"[
                    {"id":"g1","type":"group","name":"Card","from":0,"dur":4,"on":true,"p":{"position.x":{"v":100,"kf":[]},"position.y":{"v":100,"kf":[]}},"d":{},"fx":[]},
                    {"id":"c1","type":"shape","name":"BG","group":"g1","from":0,"dur":4,"on":true,"p":{"position.x":{"v":0,"kf":[]},"position.y":{"v":0,"kf":[]}},"d":{"w":100,"h":100},"fx":[]},
                    {"id":"g2","type":"group","name":"Inner","group":"g1","from":0,"dur":4,"on":true,"p":{"position.x":{"v":0,"kf":[]},"position.y":{"v":0,"kf":[]}},"d":{},"fx":[]},
                    {"id":"c2","type":"shape","name":"Icon","group":"g2","parent":"c1","matteSource":"c1","from":0,"dur":4,"on":true,"p":{"position.x":{"v":10,"kf":[]},"position.y":{"v":10,"kf":[]}},"d":{"w":20,"h":20},"fx":[{"id":"fx1","type":"displacement","on":true,"p":{},"inputs":{"map":{"layerId":"c1"}}}]}
                ]"#,
            )
            .unwrap(),
        );
    });

    run(
        &mut s,
        LayerCommand::Duplicate {
            layer_ids: vec!["g1".into()],
            new_ids: vec!["g1_copy".into()],
        },
    );

    let arr: Vec<Value> = ids(&s).into_iter().map(|id| layer(&s, &id)).collect();
    assert_eq!(arr.len(), 8, "original 4 + duplicated 4");

    // Originals stay intact.
    assert!(arr.iter().any(|l| l.get("id").and_then(Value::as_str) == Some("g1")));
    assert_eq!(
        layer(&s, "c1").get("group").and_then(Value::as_str),
        Some("g1")
    );
    assert_eq!(
        layer(&s, "c2").get("group").and_then(Value::as_str),
        Some("g2")
    );

    // Duplicated group has fresh duplicated direct child and nested subgroup + grandchild.
    let copy_children: Vec<&Value> = arr
        .iter()
        .filter(|l| l.get("group").and_then(Value::as_str) == Some("g1_copy"))
        .collect();
    assert_eq!(copy_children.len(), 2, "copied BG and copied Inner subgroup");

    let c1_copy = copy_children
        .iter()
        .find(|l| l.get("type").and_then(Value::as_str) == Some("shape"))
        .expect("copied BG");
    let c1_copy_id = c1_copy.get("id").and_then(Value::as_str).unwrap();
    assert_ne!(c1_copy_id, "c1");

    let g2_copy = copy_children
        .iter()
        .find(|l| l.get("type").and_then(Value::as_str) == Some("group"))
        .expect("copied Inner subgroup");
    let g2_copy_id = g2_copy.get("id").and_then(Value::as_str).unwrap();
    assert_ne!(g2_copy_id, "g2");

    let c2_copy = arr
        .iter()
        .find(|l| l.get("group").and_then(Value::as_str) == Some(g2_copy_id))
        .expect("copied grandchild Icon");
    assert_ne!(c2_copy.get("id").and_then(Value::as_str), Some("c2"));
    assert_eq!(
        c2_copy.get("parent").and_then(Value::as_str),
        Some(c1_copy_id),
        "internal parent reference remapped to duplicated child"
    );
    assert_eq!(
        c2_copy.get("matteSource").and_then(Value::as_str),
        Some(c1_copy_id),
        "internal matteSource remapped to duplicated child"
    );
    assert_eq!(
        c2_copy
            .get("fx")
            .and_then(Value::as_array)
            .and_then(|fx| fx.first())
            .and_then(|e| e.get("inputs"))
            .and_then(|i| i.get("map"))
            .and_then(|m| m.get("layerId"))
            .and_then(Value::as_str),
        Some(c1_copy_id),
        "internal fx layer input remapped to duplicated child"
    );
}

#[test]
fn duplicate_group_and_explicit_child_preserves_caller_ids_without_double_copy() {
    let mut s = store_with(|p| {
        p.as_object_mut().unwrap().insert(
            "layers",
            parse(
                r#"[
                    {"id":"g1","type":"group","name":"Card","from":0,"dur":4,"on":true,"p":{},"d":{},"fx":[]},
                    {"id":"c1","type":"shape","name":"BG","group":"g1","from":0,"dur":4,"on":true,"p":{},"d":{"w":100,"h":100},"fx":[]},
                    {"id":"c2","type":"shape","name":"FG","group":"g1","from":0,"dur":4,"on":true,"p":{},"d":{"w":50,"h":50},"fx":[]}
                ]"#,
            )
            .unwrap(),
        );
    });

    run(
        &mut s,
        LayerCommand::Duplicate {
            layer_ids: vec!["g1".into(), "c1".into()],
            new_ids: vec!["g1_new".into(), "c1_new".into()],
        },
    );

    let arr: Vec<Value> = ids(&s).into_iter().map(|id| layer(&s, &id)).collect();
    assert_eq!(arr.len(), 6, "3 originals + 3 copies (no double copy of c1)");
    assert_eq!(
        layer(&s, "c1_new").get("group").and_then(Value::as_str),
        Some("g1_new")
    );
    let children_of_copy = arr
        .iter()
        .filter(|l| l.get("group").and_then(Value::as_str) == Some("g1_new"))
        .count();
    assert_eq!(children_of_copy, 2);
}

#[test]
fn group_3d_layers_auto_enables_3d_and_centers_depth_pivot() {
    let mut s = store_with(|p| {
        p.as_object_mut().unwrap().insert(
            "layers",
            parse(
                r#"[
                    {"id":"a","type":"shape","name":"Front","threeD":true,"from":0,"dur":4,"on":true,"p":{"position.x":{"v":400,"kf":[]},"position.y":{"v":300,"kf":[]},"position.z":{"v":100,"kf":[]},"anchor.x":{"v":0,"kf":[]},"anchor.y":{"v":0,"kf":[]},"anchor.z":{"v":0,"kf":[]},"scale.x":{"v":100,"kf":[]},"scale.y":{"v":100,"kf":[]},"scale.z":{"v":100,"kf":[]},"rotation":{"v":0,"kf":[]},"rotation.x":{"v":0,"kf":[]},"rotation.y":{"v":0,"kf":[]},"orientation.x":{"v":0,"kf":[]},"orientation.y":{"v":0,"kf":[]},"orientation.z":{"v":0,"kf":[]},"perspective":{"v":50,"kf":[]},"opacity":{"v":100,"kf":[]}},"d":{"w":100,"h":100},"fx":[]},
                    {"id":"b","type":"shape","name":"Back","threeD":true,"from":0,"dur":4,"on":true,"p":{"position.x":{"v":600,"kf":[]},"position.y":{"v":300,"kf":[]},"position.z":{"v":300,"kf":[]},"anchor.x":{"v":0,"kf":[]},"anchor.y":{"v":0,"kf":[]},"anchor.z":{"v":0,"kf":[]},"scale.x":{"v":100,"kf":[]},"scale.y":{"v":100,"kf":[]},"scale.z":{"v":100,"kf":[]},"rotation":{"v":0,"kf":[]},"rotation.x":{"v":0,"kf":[]},"rotation.y":{"v":0,"kf":[]},"orientation.x":{"v":0,"kf":[]},"orientation.y":{"v":0,"kf":[]},"orientation.z":{"v":0,"kf":[]},"perspective":{"v":50,"kf":[]},"opacity":{"v":100,"kf":[]}},"d":{"w":100,"h":100},"fx":[]}
                ]"#,
            )
            .unwrap(),
        );
    });
    run(
        &mut s,
        GroupCommand::Group {
            layer_ids: vec!["a".into(), "b".into()],
            group_id: "g3d".into(),
            name: Some("Stack3D".into()),
            time: 0.0,
        },
    );
    let g = layer(&s, "g3d");
    assert_eq!(get(&g, &["threeD"]).as_bool(), Some(true));
    assert!((num(&g, &["p", "anchor.z", "v"]) - 200.0).abs() < 1e-4);
    assert!((num(&g, &["p", "position.z", "v"]) - 200.0).abs() < 1e-4);
}

#[test]
fn group_initializes_from_and_dur_to_member_span() {
    let mut s = store_with(|p| {
        p.as_object_mut()
            .unwrap()
            .insert("dur", Value::Number(103.0));
        p.as_object_mut().unwrap().insert(
            "layers",
            parse(
                r#"[
                    {"id":"a","type":"shape","name":"A","from":31.0,"dur":2.5,"on":true,"p":{},"d":{}},
                    {"id":"b","type":"shape","name":"B","from":32.0,"dur":3.0,"on":true,"p":{},"d":{}}
                ]"#,
            )
            .unwrap(),
        );
    });
    run(
        &mut s,
        GroupCommand::Group {
            layer_ids: vec!["a".into(), "b".into()],
            group_id: "g".into(),
            name: Some("Shots".into()),
            time: 32.0,
        },
    );
    let g = layer(&s, "g");
    assert_eq!(num(&g, &["from"]), 31.0);
    assert_eq!(num(&g, &["dur"]), 4.0);
}

#[test]
fn deleting_parent_null_preserves_child_world_pose_like_unlinking() {
    let make_parented = || {
        let mut s = store_with(|p| {
            let layers = p
                .as_object_mut()
                .unwrap()
                .get_mut("layers")
                .unwrap()
                .as_array_mut()
                .unwrap();
            layers.insert(
                0,
                parse(
                    r#"{"id":"rig","type":"null","name":"Rig","from":0,"dur":10,"on":true,"p":{
                        "position.x":{"v":600,"kf":[{"i":"rk0","t":0,"v":600},{"i":"rk1","t":4,"v":1000}],"expr":null},
                        "position.y":{"v":400,"kf":[],"expr":null},
                        "anchor.x":{"v":0,"kf":[],"expr":null},"anchor.y":{"v":0,"kf":[],"expr":null},
                        "scale.x":{"v":200,"kf":[],"expr":null},"scale.y":{"v":200,"kf":[],"expr":null},
                        "rotation":{"v":90,"kf":[],"expr":null},"skew":{"v":0,"kf":[],"expr":null},
                        "opacity":{"v":100,"kf":[],"expr":null}
                    },"d":{}}"#,
                )
                .unwrap(),
            );
        });
        // Parent `box` to the animated null at t = 2.0 (where rig.position.x = 800).
        run(
            &mut s,
            LayerCommand::Set {
                layer_id: "box".into(),
                patch: LayerPatch {
                    parent: Some(ParentChange {
                        parent: Some("rig".into()),
                        time: 2.0,
                    }),
                    ..Default::default()
                },
            },
        );
        s
    };
    let mut s = make_parented();
    // Deleting the null at t = 2.0 must match manually unlinking at t = 2.0.
    let mut unlinked = make_parented();
    run(
        &mut unlinked,
        LayerCommand::Set {
            layer_id: "box".into(),
            patch: LayerPatch {
                parent: Some(ParentChange {
                    parent: None,
                    time: 2.0,
                }),
                ..Default::default()
            },
        },
    );
    run(
        &mut s,
        LayerCommand::DeleteAt {
            layer_ids: vec!["rig".into()],
            time: 2.0,
        },
    );
    assert!(!ids(&s).contains(&"rig".to_owned()));
    let after_delete = layer(&s, "box");
    let after_unlink = layer(&unlinked, "box");
    assert!(get(&after_delete, &["parent"]).is_null());
    for ch in ["position.x", "position.y", "scale.x", "scale.y", "rotation"] {
        let a = num(&after_delete, &["p", ch, "v"]);
        let b = num(&after_unlink, &["p", ch, "v"]);
        assert!(
            (a - b).abs() < 1e-4,
            "{ch}: after delete {a} != after unlink {b}"
        );
    }
    // Undo restores the null and parenting cleanly in one step.
    s.undo().unwrap();
    assert!(ids(&s).contains(&"rig".to_owned()));
    assert_eq!(get(&layer(&s, "box"), &["parent"]).as_str(), Some("rig"));
}

#[test]
fn enabling_3d_on_group_with_3d_children_centers_z_pivot() {
    let mut s = store_with(|p| {
        p.as_object_mut().unwrap().insert(
            "layers",
            parse(
                r#"[
                    {"id":"g","type":"group","name":"Card","threeD":false,"from":0,"dur":4,"on":true,"p":{"position.x":{"v":500,"kf":[]},"position.y":{"v":300,"kf":[]},"anchor.x":{"v":500,"kf":[]},"anchor.y":{"v":300,"kf":[]},"scale.x":{"v":100,"kf":[]},"scale.y":{"v":100,"kf":[]},"rotation":{"v":0,"kf":[]},"opacity":{"v":100,"kf":[]}},"d":{},"fx":[]},
                    {"id":"c1","type":"shape","name":"Front","group":"g","threeD":true,"from":0,"dur":4,"on":true,"p":{"position.x":{"v":500,"kf":[]},"position.y":{"v":300,"kf":[]},"position.z":{"v":120,"kf":[]},"anchor.x":{"v":0,"kf":[]},"anchor.y":{"v":0,"kf":[]},"anchor.z":{"v":0,"kf":[]},"scale.x":{"v":100,"kf":[]},"scale.y":{"v":100,"kf":[]},"scale.z":{"v":100,"kf":[]},"rotation":{"v":0,"kf":[]},"rotation.x":{"v":0,"kf":[]},"rotation.y":{"v":0,"kf":[]},"orientation.x":{"v":0,"kf":[]},"orientation.y":{"v":0,"kf":[]},"orientation.z":{"v":0,"kf":[]},"perspective":{"v":50,"kf":[]},"opacity":{"v":100,"kf":[]}},"d":{"w":100,"h":100},"fx":[]},
                    {"id":"c2","type":"shape","name":"Back","group":"g","threeD":true,"from":0,"dur":4,"on":true,"p":{"position.x":{"v":500,"kf":[]},"position.y":{"v":300,"kf":[]},"position.z":{"v":320,"kf":[]},"anchor.x":{"v":0,"kf":[]},"anchor.y":{"v":0,"kf":[]},"anchor.z":{"v":0,"kf":[]},"scale.x":{"v":100,"kf":[]},"scale.y":{"v":100,"kf":[]},"scale.z":{"v":100,"kf":[]},"rotation":{"v":0,"kf":[]},"rotation.x":{"v":0,"kf":[]},"rotation.y":{"v":0,"kf":[]},"orientation.x":{"v":0,"kf":[]},"orientation.y":{"v":0,"kf":[]},"orientation.z":{"v":0,"kf":[]},"perspective":{"v":50,"kf":[]},"opacity":{"v":100,"kf":[]}},"d":{"w":100,"h":100},"fx":[]}
                ]"#,
            )
            .unwrap(),
        );
    });
    run(
        &mut s,
        LayerCommand::Set {
            layer_id: "g".into(),
            patch: LayerPatch {
                three_d: Some(true),
                ..Default::default()
            },
        },
    );
    let g = layer(&s, "g");
    assert_eq!(get(&g, &["threeD"]).as_bool(), Some(true));
    assert!((num(&g, &["p", "anchor.z", "v"]) - 220.0).abs() < 1e-4);
    assert!((num(&g, &["p", "position.z", "v"]) - 220.0).abs() < 1e-4);
}

/// A composition without a `threeD` layer answers that no layer is 3D
/// without the engine; marking one (or unmarking it) is seen at once.
#[test]
fn a_layer_is_3d_once_its_composition_marks_it() {
    let mut s = store();
    assert!(!s.queries().is_3d_layer(None, "box", 0.).unwrap());
    let three_d = |on| LayerPatch {
        three_d: Some(on),
        ..Default::default()
    };
    run(&mut s, patch("box", three_d(true)));
    assert!(s.queries().is_3d_layer(None, "box", 0.).unwrap());
    assert!(
        !s.queries().is_3d_layer(None, "top", 0.).unwrap(),
        "a layer beside it stays 2D"
    );
    run(&mut s, patch("box", three_d(false)));
    assert!(!s.queries().is_3d_layer(None, "box", 0.).unwrap());
    assert!(s.queries().is_3d_layer(None, "nobody", 0.).is_err());
}

/// A mod's own data (`ext.<mod id>`) lives on the layer beside its content:
/// each namespace is replaced whole or removed by null, it follows a split
/// to the tail, it undoes, and it leaves the content alone.
#[test]
fn a_mods_ext_data_rides_with_the_layer() {
    let mut s = store();
    let set = |patch: &str| pm_kernel::ContentCommand::Set {
        layer_id: "clip".into(),
        patch: parse(patch).unwrap().as_object().unwrap().clone(),
        time: 0.0,
    };
    run(&mut s, set(r#"{"ext": {"fcp": {"storyline": true, "anchor": 1.5}, "other": {"x": 1}}}"#));
    let clip = layer(&s, "clip");
    assert_eq!(get(&clip, &["ext", "fcp", "anchor"]).as_f64(), Some(1.5));
    assert_eq!(get(&clip, &["ext", "other", "x"]).as_f64(), Some(1.0));
    assert_eq!(num(&clip, &["d", "trim"]), 1.0, "the content is untouched");
    run(&mut s, set(r#"{"ext": {"fcp": {"storyline": false}, "other": null}}"#));
    let clip = layer(&s, "clip");
    assert_eq!(get(&clip, &["ext", "fcp"]).get("anchor"), None, "a namespace is replaced whole");
    assert_eq!(get(&clip, &["ext"]).get("other"), None, "null removes a namespace");
    run(
        &mut s,
        TimingCommand::Split { layer_ids: vec!["clip".into()], time: 3.0, new_ids: vec!["tail".into()] },
    );
    assert_eq!(get(&layer(&s, "tail"), &["ext", "fcp", "storyline"]).as_bool(), Some(false));
    s.undo().unwrap();
    s.undo().unwrap();
    assert_eq!(get(&layer(&s, "clip"), &["ext", "fcp", "anchor"]).as_f64(), Some(1.5));
    let bad = refused(&mut s, set(r#"{"ext": 5}"#), Origin::Interface);
    assert!(matches!(bad, CommandError::Invalid(_)), "{bad:?}");
}

/// A mod's own data on a media asset (`ext.<mod id>`): set, replaced whole,
/// removed by null, undone, and refused for media that isn't there.
#[test]
fn a_mods_ext_data_rides_with_the_media() {
    let mut s = store();
    let set = |asset: &str, ext: &str| pm_kernel::MediaCommand::SetExt {
        asset_id: asset.into(),
        ext: parse(ext).unwrap(),
    };
    let ext = |s: &DocumentStore| {
        s.root().unwrap().get("assets").unwrap().get("a1").unwrap().get("ext").map(|n| n.to_value())
    };
    run(&mut s, set("a1", r#"{"fcp": {"favorite": true, "keywords": ["bridge"]}}"#));
    assert_eq!(get(&ext(&s).unwrap(), &["fcp", "favorite"]).as_bool(), Some(true));
    run(&mut s, set("a1", r#"{"fcp": null}"#));
    assert!(ext(&s).unwrap().get("fcp").is_none());
    s.undo().unwrap();
    assert_eq!(get(&ext(&s).unwrap(), &["fcp", "favorite"]).as_bool(), Some(true), "undoable");
    assert!(matches!(refused(&mut s, set("nope", r#"{"fcp": {}}"#), Origin::Interface), CommandError::Invalid(_)));
}

#[test]
fn smart_group_controls_follow_copies_and_animation_stretches_atomically() {
    let mut s = store();
    let smart = |controls: &str| GroupCommand::Smart {
        members: Some(vec!["top".into(), "box".into()]),
        group_id: "smart".into(),
        name: Some("Callout".into()),
        controls: parse(controls).unwrap(),
    };
    refused(
        &mut s,
        smart(r#"[{"layer":"clip","path":"opacity","label":"Other"}]"#),
        Origin::Mcp,
    );
    assert!(!ids(&s).contains(&"smart".to_owned()));
    run(
        &mut s,
        smart(
            r#"[{"layer":"box","path":"c.color","label":"Accent"},{"layer":"top","path":"opacity","label":"Fade"}]"#,
        ),
    );
    assert_eq!(get(&layer(&s, "smart"), &["collapsed"]), &Value::Bool(true));
    run(
        &mut s,
        GroupCommand::Stretch {
            group_id: "smart".into(),
            factor: 0.5,
        },
    );
    assert_eq!(
        num(&layer(&s, "top"), &["p", "opacity", "kf", "0", "t"]),
        1.
    );
    assert_eq!(num(&layer(&s, "box"), &["from"]), 0.5);
    assert_eq!(num(&layer(&s, "smart"), &["dur"]), 5.);
    s.undo().unwrap();
    assert_eq!(num(&layer(&s, "box"), &["from"]), 1.);
    run(
        &mut s,
        LayerCommand::Duplicate {
            layer_ids: vec!["smart".into()],
            new_ids: vec!["copy".into()],
        },
    );
    let copy = layer(&s, "copy");
    let child = get(&copy, &["smartControls", "0", "layer"])
        .as_str()
        .unwrap();
    assert_ne!(child, "box");
    assert_eq!(get(&layer(&s, child), &["group"]).as_str(), Some("copy"));
    assert_eq!(
        get(&layer(&s, "smart"), &["smartControls", "0", "layer"]).as_str(),
        Some("box")
    );
    run(
        &mut s,
        LayerCommand::Delete {
            layer_ids: vec!["box".into()],
        },
    );
    assert_eq!(
        get(&layer(&s, "smart"), &["smartControls"])
            .as_array()
            .unwrap()
            .len(),
        1
    );
    s.undo().unwrap();
    assert_eq!(
        get(&layer(&s, "smart"), &["smartControls"])
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn smart_group_stretch_preserves_source_range_and_refuses_animated_speed() {
    let group = || GroupCommand::Smart {
        members: Some(vec!["clip".into(), "sound".into()]),
        group_id: "av".into(),
        name: Some("Demo".into()),
        controls: Value::Array(vec![]),
    };
    let stretch = || GroupCommand::Stretch {
        group_id: "av".into(),
        factor: 1.5,
    };
    let mut s = store();
    run(&mut s, group());
    run(&mut s, stretch());
    let clip = layer(&s, "clip");
    assert_eq!(num(&clip, &["from"]), 3.);
    assert_eq!(num(&clip, &["dur"]), 6.);
    assert_eq!(num(&clip, &["d", "trim"]), 1.);
    assert_eq!(num(&clip, &["d", "speed"]), 1. / 1.5);
    assert_eq!(num(&layer(&s, "sound"), &["d", "speed"]), 1. / 1.5);
    let mut s = store_with(|project| {
        let clip = &mut project
            .as_object_mut()
            .unwrap()
            .get_mut("layers")
            .unwrap()
            .as_array_mut()
            .unwrap()[2];
        clip.as_object_mut()
            .unwrap()
            .get_mut("d")
            .unwrap()
            .as_object_mut()
            .unwrap()
            .insert(
                "speed",
                parse(r#"{"v":1,"kf":[{"t":0,"v":1,"i":"ks"}]}"#).unwrap(),
            );
    });
    run(&mut s, group());
    refused(&mut s, stretch(), Origin::Interface);
    assert_eq!(num(&layer(&s, "av"), &["dur"]), 6.);
}

#[test]
fn agent_group_stretch_keeps_path_and_vertex_motion_in_sync() {
    let mut s = store_with(|project| {
        let top = &mut project
            .as_object_mut()
            .unwrap()
            .get_mut("layers")
            .unwrap()
            .as_array_mut()
            .unwrap()[0];
        top.as_object_mut()
            .unwrap()
            .get_mut("d")
            .unwrap()
            .as_object_mut()
            .unwrap()
            .insert(
                "paths",
                parse(
                    r#"[{"id":"line","p":{"trimEnd":{"v":0,"kf":[
                {"i":"trim","t":2,"v":30,"inEase":{"speed":12},"outEase":{"speed":-4}}]}},
                "vertices":[{"id":"v1","p":{"y":{"v":0,"kf":[{"i":"vert","t":3,"v":5}]}}}]}]"#,
                )
                .unwrap(),
            );
    });
    run(
        &mut s,
        GroupCommand::Smart {
            members: Some(vec!["top".into()]),
            group_id: "art".into(),
            name: Some("Line".into()),
            controls: Value::Array(vec![]),
        },
    );
    run(
        &mut s,
        GroupCommand::Stretch {
            group_id: "art".into(),
            factor: 0.5,
        },
    );
    let top = layer(&s, "top");
    let path = get(&top, &["d", "paths", "0"]);
    let trim = get(path, &["p", "trimEnd", "kf", "0"]);
    assert_eq!(num(trim, &["t"]), 1.);
    assert_eq!(num(trim, &["inEase", "speed"]), 24.);
    assert_eq!(num(trim, &["outEase", "speed"]), -8.);
    assert_eq!(num(path, &["vertices", "0", "p", "y", "kf", "0", "t"]), 1.5);
}

/// The playhead can be anywhere while a group is made: with none of its
/// members playing there, its pivot was the frame's corner.
#[test]
fn a_group_made_away_from_its_layers_turns_around_their_middle() {
    let anchor = |time: f64| {
        let mut s = store();
        run(
            &mut s,
            GroupCommand::Group {
                layer_ids: vec!["box".into()],
                group_id: "g".into(),
                name: None,
                time,
            },
        );
        let g = layer(&s, "g");
        ["anchor.x", "anchor.y"].map(|key| get(&g, &["p", key, "v"]).clone())
    };
    let playing = anchor(3.);
    assert_ne!(playing, [Value::Number(0.), Value::Number(0.)]);
    assert_eq!(anchor(0.), playing);
    assert_eq!(anchor(9.), playing);
}

#[test]
fn first_text_conversion_keeps_the_current_camera_framing() {
    let mut s = store_with(|project| {
        let layers = project
            .as_object_mut()
            .unwrap()
            .get_mut("layers")
            .unwrap()
            .as_array_mut()
            .unwrap();
        layers[0] = parse(r#"{"id":"title","type":"text","on":true,"from":0,"dur":10,
            "d":{"text":"Test"},"p":{"position.x":{"v":48},"position.y":{"v":51},
            "anchor.x":{"v":32},"anchor.y":{"v":12},"rotation":{"v":8},"scale.x":{"v":120},"scale.y":{"v":100}}}"#).unwrap();
    });
    run(
        &mut s,
        pm_kernel::Scene3dCommand::Apply {
            comp: None,
            args: pm_scene3d::to_model(&serde_json::json!({
                "operation":"add_camera", "id":"cam", "patch":{"p":{
                    "x":3,"y":1,"z":3,"targetX":0,"targetY":0,"targetZ":0,"zoom":1.4
                }}
            })),
            selection: vec![],
            time: 0.,
            autokey: false,
        },
    );
    run(
        &mut s,
        patch(
            "cam",
            LayerPatch {
                from: Some(1.),
                ..Default::default()
            },
        ),
    );
    let before = layer(&s, "title");
    let plane = s.queries().plane_matrix(None, "title", 2., false).unwrap();
    let toggle = |on| {
        patch(
            "title",
            LayerPatch {
                three_d: Some(on),
                time: 2.,
                ..Default::default()
            },
        )
    };
    run(&mut s, toggle(true));
    let pose = layer(&s, "title");
    assert!(num(&pose, &["p", "rotation.y", "v"]).abs() > 30.);
    let after = s.queries().plane_matrix(None, "title", 2., false).unwrap();
    for (x, y) in [(0., 0.), (32., 12.), (64., 24.), (0., 24.)] {
        let a = pm_eval::space3d::project_point(&plane, x, y);
        let b = pm_eval::space3d::project_point(&after, x, y);
        assert!((a.0 - b.0).hypot(a.1 - b.1) < 1e-5, "{a:?} vs {b:?}");
    }
    run(&mut s, toggle(false));
    run(&mut s, toggle(true));
    assert_eq!(layer(&s, "title"), pose);
    for _ in 0..3 {
        s.undo().unwrap();
    }
    assert_eq!(layer(&s, "title"), before);

    // A layer with authored motion must keep its channels in world space.
    run(
        &mut s,
        KeyframeCommand::Add {
            layer_id: "box".into(),
            channel: "position.x".into(),
            time: 2.,
            key_id: "box-key".into(),
            value: None,
        },
    );
    let keyed = layer(&s, "box");
    run(
        &mut s,
        patch(
            "box",
            LayerPatch {
                three_d: Some(true),
                time: 2.,
                ..Default::default()
            },
        ),
    );
    let converted = layer(&s, "box");
    assert_eq!(get(&converted, &["p", "position.x"]), get(&keyed, &["p", "position.x"]));
    assert_eq!(num(&converted, &["p", "rotation.y", "v"]), 0.);
}
