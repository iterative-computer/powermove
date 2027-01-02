//! Links between layers placed in pixels (flat layers, nulls, groups) and
//! layers placed in scene units (Studio objects, lights, cameras, 3D nulls). A
//! null must carry both kinds of child across the frame together, and a group
//! both kinds of member.
use crate::common;
use pm_eval::space3d::{Mat4, multiply, pixel_to_scene, scene_units_per_pixel};
use pm_kernel::commands::layers::{AddLayer, LayerPatch, ParentChange};
use pm_kernel::commands::properties::SetProperty;
use pm_kernel::{
    Command, CompCommand, DocumentStore, GroupCommand, LayerCommand, Origin, PropertyCommand,
    Scene3dCommand,
};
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
fn group(s: &mut DocumentStore, id: &str, ids: &[&str]) {
    run(
        s,
        GroupCommand::Group {
            layer_ids: ids.iter().map(|i| (*i).to_owned()).collect(),
            group_id: id.into(),
            name: None,
            time: 0.,
        },
    );
}
fn regroup(s: &mut DocumentStore, id: &str, group: Option<&str>) {
    run(
        s,
        GroupCommand::MoveToGroup {
            layer_ids: vec![id.into()],
            group: group.map(str::to_owned),
            time: 0.,
        },
    );
}
fn ungroup(s: &mut DocumentStore, id: &str) {
    run(
        s,
        GroupCommand::Ungroup {
            group_ids: vec![id.into()],
            time: 0.,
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
fn linking_an_object_leaves_an_unplaced_null_as_it_was() {
    for origin in [false, true] {
        let mut s = store();
        layer_add(&mut s, "rig", "null");
        if origin {
            for key in ["position.x", "position.y", "anchor.x", "anchor.y"] {
                set(&mut s, "rig", key, 0.);
            }
        }
        cube(&mut s);
        let (rig, object) = (layer(&s, "rig"), world(&mut s, "cube"));
        link(&mut s, "cube", Some("rig"));
        same(&world(&mut s, "cube"), &object);
        assert_eq!(layer(&s, "rig"), rig);
        assert_eq!(layer(&s, "cube")["parentSpace"], "pixels");
        nudge(&mut s, "rig", "position.x", 60.);
        let after = world(&mut s, "cube");
        assert!((after[12] - object[12] - 60. * scene_units_per_pixel(H)).abs() < 1e-9);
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
            "rig" => {
                l["threeD"] = json!(true);
                l["d"]["studio3d"] = json!(true);
            }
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

/// Moves, turns and scales `id`, and checks `card` and `cube` go together.
#[track_caller]
fn carries_both(s: &mut DocumentStore, id: &str) {
    let (card, object) = (flat_in_scene(s, "card"), world(s, "cube"));
    nudge(s, id, "position.x", 100.);
    nudge(s, id, "position.y", 40.);
    let u = scene_units_per_pixel(H);
    let after = world(s, "cube");
    assert!(
        (after[12] - object[12] - 100. * u).abs() < 1e-9,
        "{after:?}"
    );
    assert!((after[13] - object[13] + 40. * u).abs() < 1e-9, "{after:?}");
    assert!((after[14] - object[14]).abs() < 1e-9, "{after:?}");
    nudge(s, id, "rotation", 30.);
    for axis in ["scale.x", "scale.y"] {
        set(s, id, axis, 150.);
    }
    let (card2, object2) = (flat_in_scene(s, "card"), world(s, "cube"));
    same_movement((&card, &card2), (&object, &object2));
}

#[test]
fn a_group_carries_a_model_as_far_as_a_flat_layer() {
    for joined in [false, true] {
        let mut s = store();
        layer_add(&mut s, "card", "shape");
        cube(&mut s);
        let (card, object) = (flat_in_scene(&mut s, "card"), world(&mut s, "cube"));
        if joined {
            group(&mut s, "g", &["card"]);
            set(&mut s, "g", "rotation", 20.);
            set(&mut s, "g", "rotation", 0.);
            regroup(&mut s, "cube", Some("g"));
        } else {
            group(&mut s, "g", &["card", "cube"]);
        }
        // Grouping moves nothing.
        same(&flat_in_scene(&mut s, "card"), &card);
        same(&world(&mut s, "cube"), &object);
        assert_eq!(layer(&s, "cube")["groupSpace"], "pixels");
        assert!(layer(&s, "card").get("groupSpace").is_none());

        carries_both(&mut s, "g");
        // A scaled group keeps the model's proportions, depth included.
        let (card2, object2) = (flat_in_scene(&mut s, "card"), world(&mut s, "cube"));
        for axis in [0, 4, 8] {
            let length = object2[axis..axis + 3]
                .iter()
                .map(|v| v * v)
                .sum::<f64>()
                .sqrt();
            assert!((length - 1.5).abs() < 1e-9, "{object2:?}");
        }

        // Leaving the group keeps the pose and forgets the units, either way.
        regroup(&mut s, "cube", None);
        same(&world(&mut s, "cube"), &object2);
        assert!(layer(&s, "cube").get("groupSpace").is_none());
        s.undo().unwrap();
        ungroup(&mut s, "g");
        same(&world(&mut s, "cube"), &object2);
        same(&flat_in_scene(&mut s, "card"), &card2);
        assert!(layer(&s, "cube").get("groupSpace").is_none());
    }
}

/// A group's pivot is the middle of what it holds, in pixels.
#[test]
fn a_group_of_models_is_placed_in_pixels_around_them() {
    let mut s = store();
    cube(&mut s);
    set(&mut s, "cube", "rotation.y", 0.);
    let object = world(&mut s, "cube");
    group(&mut s, "g", &["cube"]);
    same(&world(&mut s, "cube"), &object);
    let u = scene_units_per_pixel(H);
    let g = layer(&s, "g");
    assert_eq!(g["threeD"], true);
    for (key, at) in [
        ("x", W / 2. + 0.7 / u),
        ("y", H / 2. - 0.4 / u),
        ("z", 0.3 / u),
    ] {
        for channel in ["position", "anchor"] {
            let v = g["p"][format!("{channel}.{key}")]["v"].as_f64().unwrap();
            assert!((v - at).abs() < 1e-6, "{channel}.{key}: {v} != {at}");
        }
    }
    let b = s.queries().bounds(None, "g", 0.).unwrap().unwrap();
    assert!((b.x1 - b.x0 - 1. / u).abs() < 1e-6, "{b:?}");
    // It turns in place.
    set(&mut s, "g", "rotation.y", 70.);
    let turned = world(&mut s, "cube");
    for i in 12..15 {
        assert!((turned[i] - object[i]).abs() < 1e-9, "{turned:?}");
    }
    nudge(&mut s, "g", "position.x", 50.);
    let after = world(&mut s, "cube");
    assert!((after[12] - object[12] - 50. * u).abs() < 1e-9);
}

/// The scene Studio makes: its own camera, light, material and shape settings
/// say nothing about where the objects are.
#[test]
fn studio_settings_do_not_stop_a_group() {
    let mut s = store();
    studio(&mut s, json!({"operation":"add_camera","id":"cam"}));
    assert_eq!(layer(&s, "cam")["d"]["data"]["camera"]["autoOrient"], "off");
    studio(
        &mut s,
        json!({"operation":"add_light","id":"sky","light":{"type":"environment","world":{}}}),
    );
    studio(
        &mut s,
        json!({"operation":"add_object","id":"cube","object":{
            "source":{"primitive":"roundedBox","parameters":{"width":2}},
            "material":{"p":{"clearcoat":1,"iridescence":700}}}}),
    );
    studio(
        &mut s,
        json!({"operation":"add_object","id":"tree","object":{"source":{"nature":"birch"}}}),
    );
    set(&mut s, "cube", "position.x", 0.5);
    // No mesh is measured for a plant: it counts where it stands.
    set(&mut s, "tree", "position.x", 3.5);
    set(&mut s, "tree", "position.y", 0.);
    let object = world(&mut s, "cube");
    group(&mut s, "g", &["cube", "tree"]);
    same(&world(&mut s, "cube"), &object);
    let u = scene_units_per_pixel(H);
    let x = layer(&s, "g")["p"]["anchor.x"]["v"].as_f64().unwrap();
    assert!((x - (W / 2. + 1.5 / u)).abs() < 1e-6, "{x}");
    let b = s.queries().bounds(None, "g", 0.).unwrap().unwrap();
    assert!((b.x1 - b.x0 - 4. / u).abs() < 1e-6, "{b:?}");
    // And the object has a box to show while the group is selected.
    assert!(s.queries().bounds(None, "cube", 0.).unwrap().is_some());
}

#[test]
fn a_group_turns_3d_around_the_models_in_it() {
    let mut s = store();
    layer_add(&mut s, "card", "shape");
    cube(&mut s);
    set(&mut s, "cube", "rotation.y", 0.);
    set(&mut s, "cube", "position.z", -2.);
    group(&mut s, "g", &["card", "cube"]);
    let object = world(&mut s, "cube");
    patch(
        &mut s,
        "g",
        LayerPatch {
            three_d: Some(true),
            ..Default::default()
        },
    );
    same(&world(&mut s, "cube"), &object);
    // From the card, at 0, to the back of the cube, at 2.5 units.
    let z = layer(&s, "g")["p"]["anchor.z"]["v"].as_f64().unwrap();
    assert!((z - 1.25 / scene_units_per_pixel(H)).abs() < 1e-6, "{z}");
    carries_both(&mut s, "g");
}

#[test]
fn units_carry_through_nested_groups_and_nulls() {
    let mut s = store();
    layer_add(&mut s, "card", "shape");
    cube(&mut s);
    scene_null(&mut s, "far");
    layer_add(&mut s, "near", "null");
    set(&mut s, "near", "position.x", 80.);
    let (card, object) = (flat_in_scene(&mut s, "card"), world(&mut s, "cube"));
    group(&mut s, "inner", &["card", "cube"]);
    group(&mut s, "outer", &["inner", "far"]);
    link(&mut s, "inner", Some("far"));
    link(&mut s, "outer", Some("near"));
    same(&flat_in_scene(&mut s, "card"), &card);
    same(&world(&mut s, "cube"), &object);
    assert_eq!(layer(&s, "far")["groupSpace"], "pixels");
    assert!(layer(&s, "inner").get("groupSpace").is_none());
    for (id, path, v) in [
        ("inner", "position.x", 35.),
        ("far", "position.y", 0.4),
        ("near", "rotation", 12.),
        ("outer", "rotation", -50.),
        ("outer", "position.x", 25.),
    ] {
        nudge(&mut s, id, path, v);
        let (card2, object2) = (flat_in_scene(&mut s, "card"), world(&mut s, "cube"));
        same_movement((&card, &card2), (&object, &object2));
    }
    // The inner members join the outer group as they are.
    let (card, object) = (flat_in_scene(&mut s, "card"), world(&mut s, "cube"));
    link(&mut s, "inner", None);
    ungroup(&mut s, "inner");
    same(&flat_in_scene(&mut s, "card"), &card);
    same(&world(&mut s, "cube"), &object);
    assert_eq!(layer(&s, "cube")["groupSpace"], "pixels");
    // `near` is turned, so `outer` only moves along the frame without it.
    link(&mut s, "outer", None);
    same(&world(&mut s, "cube"), &object);
    carries_both(&mut s, "outer");
}

#[test]
fn a_model_linked_to_a_null_in_its_own_group_moves_once() {
    let mut s = store();
    layer_add(&mut s, "rig", "null");
    set(&mut s, "rig", "position.x", 200.);
    layer_add(&mut s, "card", "shape");
    cube(&mut s);
    link(&mut s, "card", Some("rig"));
    link(&mut s, "cube", Some("rig"));
    group(&mut s, "g", &["card", "cube", "rig"]);
    carries_both(&mut s, "g");
}

#[test]
fn ungrouping_an_animated_group_bakes_the_models_path() {
    let mut s = store();
    layer_add(&mut s, "card", "shape");
    cube(&mut s);
    group(&mut s, "g", &["card", "cube"]);
    run(
        &mut s,
        PropertyCommand::ToggleStopwatch {
            layer_id: "g".into(),
            channel: "position.x".into(),
            time: 0.,
        },
    );
    let v = layer(&s, "g")["p"]["position.x"]["v"].as_f64().unwrap();
    run(
        &mut s,
        PropertyCommand::Set(SetProperty::new("g", "position.x", v + 120., 1.)),
    );
    let at = |s: &mut DocumentStore, t: f64| s.queries().world_3d(None, "cube", t, false).unwrap();
    let before: Vec<_> = [0., 0.5, 1.].map(|t| at(&mut s, t)).into();
    assert!((before[2][12] - before[0][12] - 120. * scene_units_per_pixel(H)).abs() < 1e-9);
    ungroup(&mut s, "g");
    for (t, before) in [0., 0.5, 1.].into_iter().zip(&before) {
        same(&at(&mut s, t), before);
    }
}

#[test]
fn a_camera_in_a_group_keeps_its_shot_and_follows() {
    let mut s = store();
    layer_add(&mut s, "card", "shape");
    studio(&mut s, json!({"operation":"add_camera","id":"cam"}));
    let aim = |s: &mut DocumentStore| {
        let snapshot = s.snapshot();
        let root = snapshot.root().unwrap();
        let comp = pm_kernel::model::comp_node(root, Some("C")).unwrap();
        let comp = pm_eval::Comp::at_node(root, comp, "C", 1);
        let mut ev = pm_eval::Evaluator::new();
        let mut scope = pm_eval::Scope::open(&mut ev, &comp);
        let camera = scope.active_camera_3d(0.).unwrap().unwrap();
        (camera.position, camera.target)
    };
    let before = aim(&mut s);
    group(&mut s, "g", &["card"]);
    regroup(&mut s, "cam", Some("g"));
    nudge(&mut s, "g", "position.x", 60.);
    let after = aim(&mut s);
    let u = scene_units_per_pixel(H);
    for (i, by) in [60. * u, 0., 0.].into_iter().enumerate() {
        assert!((after.0[i] - before.0[i] - by).abs() < 1e-9, "position {i}");
        assert!((after.1[i] - before.1[i] - by).abs() < 1e-9, "target {i}");
    }
}

/// `s` as a version that did not record a group's units saved it.
fn without_group_units(s: &DocumentStore) -> DocumentStore {
    let mut p: Value = from_model(&s.snapshot().root().unwrap().to_value()).unwrap();
    for l in p["comps"]["C"]["layers"].as_array_mut().unwrap() {
        l.as_object_mut().unwrap().remove("groupSpace");
    }
    DocumentStore::new_untitled(to_model(&p))
}

#[test]
fn saved_groups_keep_their_look_until_regrouped() {
    let mut s = store();
    layer_add(&mut s, "card", "shape");
    cube(&mut s);
    group(&mut s, "g", &["card", "cube"]);
    let mut s = without_group_units(&s);
    let before = world(&mut s, "cube");
    nudge(&mut s, "g", "position.x", 10.);
    let after = world(&mut s, "cube");
    assert!((after[12] - before[12] - 10.).abs() < 1e-9, "a saved group");
    // Grouping it again inside keeps its pose and converts it.
    group(&mut s, "inner", &["cube"]);
    same(&world(&mut s, "cube"), &after);
    s.undo().unwrap();
    regroup(&mut s, "cube", None);
    regroup(&mut s, "cube", Some("g"));
    same(&world(&mut s, "cube"), &after);
    carries_both(&mut s, "g");
}

/// Moving a model to the group it is in already changes nothing, even where
/// the group is skewed and the model turned, so that its pose has no channels
/// in other units.
#[test]
fn moving_to_the_same_group_keeps_a_saved_model_as_it_is() {
    let mut s = store();
    layer_add(&mut s, "card", "shape");
    cube(&mut s);
    group(&mut s, "g", &["card", "cube"]);
    let mut s = without_group_units(&s);
    set(&mut s, "g", "skew", 30.);
    set(&mut s, "cube", "rotation.y", 25.);
    let before = world(&mut s, "cube");
    regroup(&mut s, "cube", Some("g"));
    same(&world(&mut s, "cube"), &before);
    assert!(layer(&s, "cube").get("groupSpace").is_none());
}

/// A group made of models alone was placed in scene units. It stays so, and
/// what joins it converts.
#[test]
fn a_saved_group_of_models_stays_in_the_scene() {
    let mut s = store();
    cube(&mut s);
    group(&mut s, "g", &["cube"]);
    let mut s = without_group_units(&s);
    for key in ["position", "anchor"] {
        for axis in ["x", "y", "z"] {
            set(&mut s, "g", &format!("{key}.{axis}"), 0.);
        }
    }
    let object = world(&mut s, "cube");
    let b = s.queries().bounds(None, "g", 0.).unwrap().unwrap();
    assert!(b.x1 - b.x0 < 2., "{b:?}");
    layer_add(&mut s, "card", "shape");
    let card = flat_in_scene(&mut s, "card");
    regroup(&mut s, "card", Some("g"));
    assert_eq!(layer(&s, "card")["groupSpace"], "scene");
    nudge(&mut s, "g", "position.x", 1.);
    let (card2, object2) = (flat_in_scene(&mut s, "card"), world(&mut s, "cube"));
    assert!((object2[12] - object[12] - 1.).abs() < 1e-9);
    same_movement((&card, &card2), (&object, &object2));
    // A new group in it is placed in pixels.
    group(&mut s, "inner", &["card", "cube"]);
    same(&world(&mut s, "cube"), &object2);
    assert_eq!(layer(&s, "inner")["groupSpace"], "scene");
    carries_both(&mut s, "inner");
}

#[test]
fn a_released_pre_comp_places_its_models_in_pixels() {
    let mut s = store();
    layer_add(&mut s, "card", "shape");
    cube(&mut s);
    let object = world(&mut s, "cube");
    run(
        &mut s,
        CompCommand::Precompose {
            layer_ids: vec!["card".into(), "cube".into()],
            new_comp_id: "inside".into(),
            precomp_layer_id: "pre".into(),
            name: None,
            mode: pm_kernel::commands::comps::PrecomposeMode::MoveAll,
            adjust_duration: false,
            size_to_selection: false,
            time: 0.,
        },
    );
    nudge(&mut s, "pre", "position.x", 100.);
    run(
        &mut s,
        CompCommand::ReleasePrecomp {
            layer_id: "pre".into(),
        },
    );
    let p: Value = from_model(&s.snapshot().root().unwrap().to_value()).unwrap();
    let layers = p["comps"]["C"]["layers"].as_array().unwrap();
    let cube = layers
        .iter()
        .find(|l| l["d"]["definition"] == "powermove.3d.object")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let after = world(&mut s, &cube);
    assert!(
        (after[12] - object[12] - 100. * scene_units_per_pixel(H)).abs() < 1e-9,
        "{after:?}"
    );
}
