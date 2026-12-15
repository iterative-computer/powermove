//! Links between layers placed in pixels (flat layers, nulls) and layers
//! placed in scene units (Studio objects, lights, cameras, 3D nulls). A null
//! must carry both kinds of child across the frame together.
mod common;
use pm_eval::space3d::{Mat4, multiply, pixel_to_scene, scene_units_per_pixel};
use pm_kernel::commands::layers::{AddLayer, LayerPatch, ParentChange};
use pm_kernel::commands::properties::SetProperty;
use pm_kernel::{Command, DocumentStore, LayerCommand, Origin, PropertyCommand, Scene3dCommand};
use pm_model::{Map, Value as Model};
use pm_scene3d::{from_model, to_model};
use serde_json::{Value, json};

const W: f64 = 640.;
const H: f64 = 360.;

fn store() -> DocumentStore {
    DocumentStore::new_untitled(to_model(
        &json!({"id":"P","name":"Links","compId":"C","w":W,"h":H,"fps":30,"dur":10,"layers":[],"assets":{}}),
    ))
}
fn run(s: &mut DocumentStore, command: impl Into<Command>) {
    s.execute(command.into(), Origin::Interface).unwrap();
}
fn studio(s: &mut DocumentStore, args: Value) {
    run(
        s,
        Scene3dCommand::Apply {
            comp: None,
            args: to_model(&args),
            selection: vec![],
            time: 0.,
            autokey: false,
        },
    );
}
fn add(id: &str, kind: &str, parent: Option<&str>) -> AddLayer {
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
        parent: parent.map(str::to_owned),
        blend: None,
        motion_blur: None,
        visible: None,
        shy: None,
        collapsed: None,
        track: None,
        time: 0.,
    }
}
fn layer_add(s: &mut DocumentStore, id: &str, kind: &str) {
    run(s, LayerCommand::Add(Box::new(add(id, kind, None))));
}
fn cube(s: &mut DocumentStore) {
    studio(
        s,
        json!({"operation":"add_object","id":"cube","object":{"source":{"primitive":"box"}}}),
    );
    for (path, v) in [
        ("position.x", 0.7),
        ("position.y", 0.4),
        ("position.z", -0.3),
        ("rotation.y", 20.),
    ] {
        set(s, "cube", path, v);
    }
}
/// A null made in the scene, as the 3D Add menu makes it.
fn scene_null(s: &mut DocumentStore, id: &str) {
    let mut null = add(id, "null", None);
    for key in [
        "position.x",
        "position.y",
        "position.z",
        "anchor.x",
        "anchor.y",
        "anchor.z",
    ] {
        null.properties.insert(key, Model::Number(0.));
    }
    null.content.insert("studio3d", Model::Bool(true));
    run(s, LayerCommand::Add(Box::new(null)));
    patch(
        s,
        id,
        LayerPatch {
            three_d: Some(true),
            ..Default::default()
        },
    );
}
fn patch(s: &mut DocumentStore, id: &str, patch: LayerPatch) {
    run(
        s,
        LayerCommand::Set {
            layer_id: id.into(),
            patch,
        },
    );
}
fn set(s: &mut DocumentStore, id: &str, path: &str, v: f64) {
    run(s, PropertyCommand::Set(SetProperty::new(id, path, v, 0.)));
}
fn nudge(s: &mut DocumentStore, id: &str, path: &str, by: f64) {
    let v = s
        .queries()
        .evaluate(None, id, path, 0.)
        .unwrap()
        .as_f64()
        .unwrap();
    set(s, id, path, v + by);
}
fn link(s: &mut DocumentStore, child: &str, parent: Option<&str>) {
    let parent = Some(ParentChange {
        parent: parent.map(str::to_owned),
        time: 0.,
    });
    patch(
        s,
        child,
        LayerPatch {
            parent,
            ..Default::default()
        },
    );
}
fn layer(s: &DocumentStore, id: &str) -> Value {
    let p: Value = from_model(&s.snapshot().root().unwrap().to_value()).unwrap();
    p["comps"]["C"]["layers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["id"] == id)
        .unwrap()
        .clone()
}
fn world(s: &mut DocumentStore, id: &str) -> Mat4 {
    s.queries().world_3d(None, id, 0., false).unwrap()
}
/// A flat layer's world pose, seen in the scene.
fn flat_in_scene(s: &mut DocumentStore, id: &str) -> Mat4 {
    let m = s.queries().world_matrix(None, id, 0.).unwrap();
    multiply(&pixel_to_scene(W, H), &pm_eval::space3d::lift(&m))
}
#[track_caller]
fn same(a: &Mat4, b: &Mat4) {
    assert!(
        a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-9),
        "{a:?}\n{b:?}"
    );
}
/// The movement `after · before⁻¹` both kinds of layer took, in the scene.
fn moved(before: &Mat4, after: &Mat4) -> Mat4 {
    multiply(after, &pm_eval::space3d::inverse3d(before).unwrap())
}
#[track_caller]
fn same_movement(flat: (&Mat4, &Mat4), object: (&Mat4, &Mat4)) {
    // A flat layer has no depth: compare what a point on its plane does.
    let (f, o) = (moved(flat.0, flat.1), moved(object.0, object.1));
    for i in [0, 1, 4, 5, 12, 13] {
        assert!((f[i] - o[i]).abs() < 1e-6, "{i}: {f:?}\n{o:?}");
    }
}

#[test]
fn a_moved_null_carries_a_model_as_far_as_a_flat_layer() {
    for cube_first in [false, true] {
        let mut s = store();
        layer_add(&mut s, "rig", "null");
        set(&mut s, "rig", "position.x", 200.);
        set(&mut s, "rig", "position.y", 120.);
        layer_add(&mut s, "card", "shape");
        cube(&mut s);
        let (card, object) = (flat_in_scene(&mut s, "card"), world(&mut s, "cube"));
        for id in if cube_first {
            ["cube", "card"]
        } else {
            ["card", "cube"]
        } {
            link(&mut s, id, Some("rig"));
        }
        // Linking moves nothing, and the null stays where its gizmo is.
        same(&flat_in_scene(&mut s, "card"), &card);
        same(&world(&mut s, "cube"), &object);
        let rig = layer(&s, "rig");
        assert_eq!(rig["p"]["position.x"]["v"], 200.);
        assert!(rig["d"].get("studio3d").is_none());
        assert_eq!(layer(&s, "cube")["parentSpace"], "pixels");
        assert!(layer(&s, "card").get("parentSpace").is_none());

        nudge(&mut s, "rig", "position.x", 100.);
        nudge(&mut s, "rig", "position.y", 40.);
        let u = scene_units_per_pixel(H);
        let after = world(&mut s, "cube");
        assert!(
            (after[12] - object[12] - 100. * u).abs() < 1e-9,
            "{after:?}"
        );
        assert!((after[13] - object[13] + 40. * u).abs() < 1e-9, "{after:?}");
        assert!((after[14] - object[14]).abs() < 1e-9);

        set(&mut s, "rig", "rotation", 30.);
        for axis in ["scale.x", "scale.y", "scale.z"] {
            set(&mut s, "rig", axis, 150.);
        }
        let (card2, object2) = (flat_in_scene(&mut s, "card"), world(&mut s, "cube"));
        same_movement((&card, &card2), (&object, &object2));

        // Unlinking keeps the pose and forgets the units; so does deleting.
        link(&mut s, "cube", None);
        same(&world(&mut s, "cube"), &object2);
        assert!(layer(&s, "cube").get("parentSpace").is_none());
        s.undo().unwrap();
        same(&world(&mut s, "cube"), &object2);
        run(
            &mut s,
            LayerCommand::DeleteAt {
                layer_ids: vec!["rig".into()],
                time: 0.,
            },
        );
        same(&world(&mut s, "cube"), &object2);
        same(&flat_in_scene(&mut s, "card"), &card2);
        assert!(layer(&s, "cube").get("parentSpace").is_none());
    }
}

#[test]
fn a_3d_null_carries_a_flat_layer_as_far_as_a_model() {
    let mut s = store();
    scene_null(&mut s, "rig");
    layer_add(&mut s, "card", "shape");
    cube(&mut s);
    let (card, object) = (flat_in_scene(&mut s, "card"), world(&mut s, "cube"));
    link(&mut s, "card", Some("rig"));
    link(&mut s, "cube", Some("rig"));
    same(&flat_in_scene(&mut s, "card"), &card);
    same(&world(&mut s, "cube"), &object);
    assert_eq!(layer(&s, "card")["parentSpace"], "scene");
    assert!(layer(&s, "cube").get("parentSpace").is_none());
    set(&mut s, "rig", "position.x", 1.);
    set(&mut s, "rig", "position.y", 0.5);
    set(&mut s, "rig", "rotation", 25.);
    let (card2, object2) = (flat_in_scene(&mut s, "card"), world(&mut s, "cube"));
    same_movement((&card, &card2), (&object, &object2));
    // Turning on the card's 3D switch does not move it.
    patch(
        &mut s,
        "card",
        LayerPatch {
            three_d: Some(true),
            ..Default::default()
        },
    );
    let three_d = world(&mut s, "card");
    same(&multiply(&pixel_to_scene(W, H), &three_d), &card2);
}

#[test]
fn a_null_nobody_placed_still_becomes_a_3d_null() {
    for origin in [false, true] {
        let mut s = store();
        layer_add(&mut s, "rig", "null");
        if origin {
            for key in ["position.x", "position.y", "anchor.x", "anchor.y"] {
                set(&mut s, "rig", key, 0.);
            }
        }
        cube(&mut s);
        let object = world(&mut s, "cube");
        link(&mut s, "cube", Some("rig"));
        same(&world(&mut s, "cube"), &object);
        let rig = layer(&s, "rig");
        assert_eq!(rig["d"]["studio3d"], true);
        assert_eq!(rig["p"]["position.x"]["v"], 0.);
        assert!(layer(&s, "cube").get("parentSpace").is_none());
    }
}

#[test]
fn units_carry_through_a_chain_of_nulls() {
    // card and cube → near (pixels) → far (scene units) → top (pixels).
    let mut s = store();
    layer_add(&mut s, "top", "null");
    set(&mut s, "top", "position.x", 90.);
    scene_null(&mut s, "far");
    layer_add(&mut s, "near", "null");
    set(&mut s, "near", "position.y", 70.);
    layer_add(&mut s, "card", "shape");
    cube(&mut s);
    let (card, object) = (flat_in_scene(&mut s, "card"), world(&mut s, "cube"));
    for (child, parent) in [
        ("card", "near"),
        ("cube", "near"),
        ("near", "far"),
        ("far", "top"),
    ] {
        link(&mut s, child, Some(parent));
    }
    same(&flat_in_scene(&mut s, "card"), &card);
    same(&world(&mut s, "cube"), &object);
    for (id, path, v) in [
        ("top", "position.x", 35.),
        ("far", "position.y", 0.4),
        ("near", "rotation", 12.),
        ("top", "rotation", -50.),
    ] {
        nudge(&mut s, id, path, v);
        let (card2, object2) = (flat_in_scene(&mut s, "card"), world(&mut s, "cube"));
        same_movement((&card, &card2), (&object, &object2));
    }
}

#[test]
fn a_camera_on_a_moved_null_keeps_its_shot_and_follows() {
    let mut s = store();
    layer_add(&mut s, "rig", "null");
    set(&mut s, "rig", "position.x", 200.);
    studio(&mut s, json!({"operation":"add_camera","id":"cam"}));
    let shot = |s: &mut DocumentStore| {
        let snapshot = s.snapshot();
        let root = snapshot.root().unwrap();
        let comp = pm_kernel::model::comp_node(root, Some("C")).unwrap();
        let comp = pm_eval::Comp::at_node(root, comp, "C", 1);
        let mut ev = pm_eval::Evaluator::new();
        let mut scope = pm_eval::Scope::open(&mut ev, &comp);
        let camera = scope.active_camera_3d(0.).unwrap().unwrap();
        (camera.position, camera.target)
    };
    let before = shot(&mut s);
    link(&mut s, "cam", Some("rig"));
    let linked = shot(&mut s);
    nudge(&mut s, "rig", "position.x", 60.);
    let after = shot(&mut s);
    let u = scene_units_per_pixel(H);
    for (i, by) in [60. * u, 0., 0.].into_iter().enumerate() {
        assert!(
            (before.0[i] - linked.0[i]).abs() < 1e-9 && (before.1[i] - linked.1[i]).abs() < 1e-9
        );
        assert!((after.0[i] - before.0[i] - by).abs() < 1e-9, "position {i}");
        assert!((after.1[i] - before.1[i] - by).abs() < 1e-9, "target {i}");
    }
}

/// Links saved before the units were recorded keep the look they were saved
/// with, and relinking the model repairs them.
#[test]
fn saved_links_keep_their_look_until_relinked() {
    let mut s = store();
    layer_add(&mut s, "rig", "null");
    set(&mut s, "rig", "rotation", 15.);
    layer_add(&mut s, "card", "shape");
    link(&mut s, "card", Some("rig"));
    cube(&mut s);
    link(&mut s, "cube", Some("rig"));
    // As 2.1.2 left it: the null marked as a 3D one, the link without units.
    let mut p: Value = from_model(&s.snapshot().root().unwrap().to_value()).unwrap();
    for l in p["comps"]["C"]["layers"].as_array_mut().unwrap() {
        match l["id"].as_str().unwrap() {
            "rig" => l["d"]["studio3d"] = json!(true),
            "cube" => {
                l.as_object_mut().unwrap().remove("parentSpace");
                l["p"]["position.x"]["v"] = json!(-260.);
            }
            _ => {}
        }
    }
    let mut s = DocumentStore::new_untitled(to_model(&p));
    let before = world(&mut s, "cube");
    nudge(&mut s, "rig", "position.x", 10.);
    let after = world(&mut s, "cube");
    assert!(
        (after[12] - before[12] - 10.).abs() < 1e-9,
        "a saved link still moves by units"
    );
    link(&mut s, "cube", None);
    link(&mut s, "cube", Some("rig"));
    same(&world(&mut s, "cube"), &after);
    assert!(layer(&s, "rig")["d"]["studio3d"] != true);
    nudge(&mut s, "rig", "position.x", 10.);
    let repaired = world(&mut s, "cube");
    assert!((repaired[12] - after[12] - 10. * scene_units_per_pixel(H)).abs() < 1e-9);
}

#[test]
fn a_layer_added_under_a_null_records_the_units_too() {
    let mut s = store();
    scene_null(&mut s, "rig");
    run(
        &mut s,
        LayerCommand::Add(Box::new(add("card", "shape", Some("rig")))),
    );
    assert_eq!(layer(&s, "card")["parentSpace"], "scene");
    let before = flat_in_scene(&mut s, "card");
    set(&mut s, "rig", "position.x", 1.);
    let after = flat_in_scene(&mut s, "card");
    assert!((after[12] - before[12] - 1.).abs() < 1e-9);
}

#[test]
fn the_units_survive_saving_and_duplicating() {
    let mut s = store();
    layer_add(&mut s, "rig", "null");
    set(&mut s, "rig", "position.x", 200.);
    cube(&mut s);
    link(&mut s, "cube", Some("rig"));
    nudge(&mut s, "rig", "position.x", 50.);
    let object = world(&mut s, "cube");
    run(
        &mut s,
        LayerCommand::Duplicate {
            layer_ids: vec!["cube".into()],
            new_ids: vec!["copy".into()],
        },
    );
    let mut dir = common::TempDir::new("null-links");
    dir.0 = std::fs::canonicalize(&dir.0).unwrap();
    let path = dir.path("links.pmv");
    common::save_as(&mut s, &path).unwrap();
    let mut reopened = common::open_store(&path);
    same(&world(&mut reopened, "cube"), &object);
    nudge(&mut reopened, "rig", "position.x", 30.);
    let u = scene_units_per_pixel(H);
    let after = world(&mut reopened, "cube");
    assert!((after[12] - object[12] - 30. * u).abs() < 1e-9);
    assert_eq!(layer(&reopened, "copy")["parentSpace"], "pixels");
    let copy = world(&mut reopened, "copy");
    assert!((copy[12] - after[12]).abs() < 1e-9, "{copy:?}\n{after:?}");
}
