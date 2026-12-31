use crate::common;
use pm_kernel::commands::{
    keyframes::{CopiedKey, KeyframeSpec, ReplaceKeyframes},
    layers::LayerPatch,
    properties::{KeyMode, SetProperty},
};
use pm_kernel::{
    Command, DocumentStore, GroupCommand, KeyframeCommand, LayerCommand, Origin, PropertyCommand,
    Scene3dCommand,
};
use pm_scene3d::{from_model, to_model};
use serde_json::{Value, json};
fn store() -> DocumentStore {
    DocumentStore::new_untitled(to_model(
        &json!({"id":"P","name":"3D","compId":"C","w":640,"h":360,"fps":30,"dur":10,"layers":[],"assets":{}}),
    ))
}
fn command(args: Value) -> Command {
    Scene3dCommand::Apply {
        comp: None,
        args: to_model(&args),
        selection: vec![],
        time: 0.,
        autokey: false,
    }
    .into()
}
fn apply(s: &mut DocumentStore, args: Value) {
    s.execute(command(args), Origin::Interface).unwrap();
}
fn project(s: &DocumentStore) -> Value {
    from_model(&s.snapshot().root().unwrap().to_value()).unwrap()
}
fn layer(s: &DocumentStore, id: &str) -> Value {
    let p = project(s);
    p["comps"]["C"]["layers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["id"] == id)
        .unwrap()
        .clone()
}

fn delayed_camera() -> DocumentStore {
    let mut s = store();
    apply(&mut s, json!({"operation":"add_camera","id":"cam"}));
    s.execute(
        LayerCommand::Set {
            layer_id: "cam".into(),
            patch: LayerPatch {
                from: Some(8.),
                duration: Some(2.),
                ..Default::default()
            },
        }
        .into(),
        Origin::Interface,
    )
    .unwrap();
    assert_eq!(layer(&s, "cam")["from"].as_f64(), Some(8.));
    s
}

fn camera_fov_keys(s: &DocumentStore) -> Value {
    let channel = layer(s, "cam")["d"]["data"]["camera"]["p"]["fov"].clone();
    pm_scene3d::schema::validate_channel("camera", "fov", channel).unwrap()["kf"].clone()
}

fn add_camera_key(s: &mut DocumentStore, time: f64, toggle: bool) {
    let command = if toggle {
        KeyframeCommand::Toggle {
            layer_id: "cam".into(),
            channel: "camera.fov".into(),
            time,
            key_id: "fov-key".into(),
            value: Some(60.0.into()),
        }
    } else {
        KeyframeCommand::Add {
            layer_id: "cam".into(),
            channel: "camera.fov".into(),
            time,
            key_id: "fov-key".into(),
            value: Some(60.0.into()),
        }
    };
    s.execute(command.into(), Origin::Interface).unwrap();
}

#[test]
fn camera_keyframe_add_and_toggle_before_the_layer_start() {
    let mut s = delayed_camera();
    add_camera_key(&mut s, 4.5, false);
    assert_eq!(camera_fov_keys(&s)[0]["t"].as_f64(), Some(-3.5));
    add_camera_key(&mut s, 4.5, true);
    assert_eq!(camera_fov_keys(&s), json!([]));
    add_camera_key(&mut s, 4.5, true);
    assert_eq!(camera_fov_keys(&s)[0]["t"].as_f64(), Some(-3.5));
    s.execute(
        KeyframeCommand::Add {
            layer_id: "cam".into(),
            channel: "camera.fov".into(),
            time: 8.,
            key_id: "fov-at-start".into(),
            value: Some(45.0.into()),
        }
        .into(),
        Origin::Interface,
    )
    .unwrap();
    let resolved = pm_kernel::commands::scene3d::resolve_scene_with_camera(
        &s.snapshot(),
        None,
        4.5,
        Some("cam"),
    )
    .unwrap();
    assert_eq!(resolved.scene["camera"]["p"]["fov"]["v"].as_f64(), Some(60.));
}

#[test]
fn camera_keyframe_move_before_the_layer_start() {
    let mut s = delayed_camera();
    add_camera_key(&mut s, 8., false);
    assert_eq!(camera_fov_keys(&s)[0]["t"].as_f64(), Some(0.));
    for (delta, expected) in [(-3.5, -3.5), (-10., -8.)] {
        s.execute(
            KeyframeCommand::Move {
                key_ids: vec!["fov-key".into()],
                delta,
            }
            .into(),
            Origin::Interface,
        )
        .unwrap();
        assert_eq!(camera_fov_keys(&s)[0]["t"].as_f64(), Some(expected));
    }
}

#[test]
fn camera_keyframe_edit_and_paste_before_the_layer_start() {
    let mut s = delayed_camera();
    add_camera_key(&mut s, 8., false);
    s.execute(
        KeyframeCommand::Edit {
            key_id: "fov-key".into(),
            time: Some(4.5),
            value: None,
        }
        .into(),
        Origin::Interface,
    )
    .unwrap();
    let edited = camera_fov_keys(&s);
    assert_eq!(edited[0]["t"].as_f64(), Some(-3.5));

    s.execute(
        KeyframeCommand::Paste {
            layer_id: "cam".into(),
            channel: "camera.fov".into(),
            time: 6.,
            keys: vec![CopiedKey {
                at: 0.,
                key: to_model(&edited[0]),
            }],
            new_ids: vec!["pasted".into()],
        }
        .into(),
        Origin::Interface,
    )
    .unwrap();
    assert_eq!(camera_fov_keys(&s)[1]["t"].as_f64(), Some(-2.));
}

#[test]
fn camera_keyframe_replace_preserves_negative_times_and_clamps_to_comp_start() {
    let mut s = delayed_camera();
    for native in [false, true] {
        let mut early = KeyframeSpec::new(-9., 50.);
        let mut later = KeyframeSpec::new(-3.5, 60.);
        if native {
            early.id = Some("early".into());
            later.id = Some("later".into());
        }
        s.execute(
            KeyframeCommand::Replace(Box::new(ReplaceKeyframes {
                layer_id: "cam".into(),
                channel: "camera.fov".into(),
                keyframes: vec![early, later],
                replace: true,
                expression: None,
                preserve_hand_edits: false,
                time: 8.,
            }))
            .into(),
            Origin::Interface,
        )
        .unwrap();
        let keys = camera_fov_keys(&s);
        assert_eq!(keys[0]["t"].as_f64(), Some(-8.), "native: {native}");
        assert_eq!(keys[1]["t"].as_f64(), Some(-3.5), "native: {native}");
    }
}

#[test]
fn create_update_undo_redo_is_exact() {
    let mut s = store();
    let before = project(&s);
    apply(
        &mut s,
        json!({"operation":"add_object","id":"model","object":{"source":{"primitive":"box"},"p":{"sx":2}}}),
    );
    assert_eq!(layer(&s, "model")["p"]["scale.x"]["v"], 200.);
    let created = project(&s);
    s.undo().unwrap();
    assert_eq!(project(&s), before);
    s.redo().unwrap();
    assert_eq!(project(&s), created);
    apply(
        &mut s,
        json!({"operation":"update_object","target":"model","patch":{"material":{"p":{"transmission":1},"maps":{"color":"texture"}}}}),
    );
    let l = layer(&s, "model");
    assert_eq!(
        l["d"]["data"]["object"]["material"]["p"]["transmission"]["v"],
        1
    );
    assert_eq!(
        l["d"]["data"]["object"]["material"]["maps"]["color"],
        "texture"
    );
    s.undo().unwrap();
    assert_eq!(project(&s), created);
}
#[test]
fn sparse_material_commands_channels_history_and_pmv_roundtrip() {
    let mut s = store();
    apply(
        &mut s,
        json!({"operation":"add_object","id":"model","object":{"source":{"primitive":"box"}}}),
    );
    let before = project(&s);
    s.execute(command(json!({"operation":"update_object","target":"model","patch":{
        "materialProperties":{"opacity":75,"roughness":0.6,"emissionIntensity":2,"ambientResponse":25},
        "sourceMaterialProperties":{"1":{"metallic":0.3,"emissionColor":"#00FF00"}},
        "sourceMaterials":{"1":{"color":"paint","emissive":"paint"}}
    }})), Origin::Mcp).unwrap();
    let authored = project(&s);
    s.undo().unwrap();
    assert_eq!(project(&s), before);
    s.redo().unwrap();
    assert_eq!(project(&s), authored);
    s.execute(
        PropertyCommand::Set(SetProperty::new("model", "mi.1.metallic", 0.8, 0.)).into(),
        Origin::Interface,
    )
    .unwrap();
    let resolved = pm_kernel::commands::scene3d::resolve_scene(&s.snapshot(), None, 0.).unwrap();
    assert_eq!(
        resolved.scene["objects"][0]["sourceMaterialProperties"]["1"]["metallic"]["v"],
        0.8
    );
    let saved = project(&s);
    let mut dir = common::TempDir::new("sparse-material");
    dir.0 = std::fs::canonicalize(&dir.0).unwrap();
    let path = dir.path("scene.pmv");
    common::save_as(&mut s, &path).unwrap();
    let mut reopened = DocumentStore::open(
        pm_kernel::project_io::open_project(&path, Default::default()).unwrap(),
    );
    assert_eq!(project(&reopened), saved);
    reopened.undo().unwrap();
    assert_eq!(project(&reopened), authored);
    reopened.redo().unwrap();
    assert_eq!(project(&reopened), saved);
}
#[test]
fn failure_is_atomic_and_preserves_history() {
    let mut s = store();
    apply(&mut s, json!({"operation":"add_camera","id":"cam"}));
    let p = project(&s);
    let revision = s.revision();
    assert!(
        s.execute(
            command(
                json!({"operation":"set_camera","target":"cam","patch":{"p":{"near":2000,"far":1}}})
            ),
            Origin::Mcp
        )
        .is_err()
    );
    assert_eq!(s.revision(), revision);
    assert_eq!(project(&s), p);
}
#[test]
fn coupled_camera_pair_is_validated_at_end() {
    let mut s = store();
    apply(&mut s, json!({"operation":"add_camera","id":"cam"}));
    apply(
        &mut s,
        json!({"operation":"set_camera","target":"cam","patch":{"p":{"near":2000,"far":3000}}}),
    );
    assert_eq!(
        layer(&s, "cam")["d"]["data"]["camera"]["p"]["near"]["v"],
        2000
    );
}
#[test]
fn ordinary_property_commands_find_3d_channels() {
    let mut s = store();
    apply(&mut s, json!({"operation":"add_object","id":"model"}));
    s.execute(
        PropertyCommand::Set(SetProperty::new("model", "m.clearcoat", 0.7, 0.)).into(),
        Origin::Interface,
    )
    .unwrap();
    assert_eq!(
        layer(&s, "model")["d"]["data"]["object"]["material"]["p"]["clearcoat"]["v"],
        0.7
    );
    let before = project(&s);
    assert!(
        s.execute(
            PropertyCommand::Set(SetProperty::new("model", "m.clearcoat", 2., 0.)).into(),
            Origin::Mcp
        )
        .is_err()
    );
    assert_eq!(project(&s), before);
}
#[test]
fn agents_can_change_materials_before_a_layer_is_locked() {
    let mut s = store();
    apply(&mut s, json!({"operation":"add_object","id":"model"}));
    let mut property = SetProperty::new("model", "m.roughness", 0.6, 0.);
    property.mark_intent = true;
    s.execute(PropertyCommand::Set(property).into(), Origin::Interface)
        .unwrap();
    s.execute(
        command(json!({"operation":"update_object","target":"model","patch":{"material":{"p":{"roughness":0.4}}}})),
        Origin::Mcp,
    ).unwrap();
    s.execute(
        LayerCommand::Set {
            layer_id: "model".into(),
            patch: LayerPatch {
                locked: Some(true),
                ..Default::default()
            },
        }
        .into(),
        Origin::Interface,
    )
    .unwrap();
    assert!(
        s.execute(
            command(json!({"operation":"remove","target":"model"})),
            Origin::Mcp
        )
        .is_err()
    );
}
#[test]
fn native_channels_preserve_temporal_metadata_on_full_assignment() {
    let mut s = store();
    apply(&mut s, json!({"operation":"add_object","id":"model"}));
    let c = json!({"v":0.5,"kf":[{"t":0,"v":0.3,"i":"authored","ei":[-0.2,0.1],"eo":[0.1,0.2],"hold":true,"future":"keep"}],"expr":null});
    apply(
        &mut s,
        json!({"operation":"update_object","target":"model","patch":{"material":{"p":{"roughness":c}}}}),
    );
    assert_eq!(
        layer(&s, "model")["d"]["data"]["object"]["material"]["p"]["roughness"],
        c
    );
}
#[test]
fn agents_edit_the_original_hand_keyed_camera_in_place() {
    for origin in [Origin::Agent, Origin::Mcp] {
        let mut s = store();
        apply(&mut s, json!({"operation":"add_camera","id":"cam"}));
        for (channel, value) in [("position.x", 100.), ("camera.fov", 50.)] {
            let mut p = SetProperty::new("cam", channel, value, 7.43);
            p.mode = KeyMode::Keyframe;
            p.mark_intent = true;
            s.execute(PropertyCommand::Set(p).into(), Origin::Interface)
                .unwrap();
        }
        let before = project(&s);
        let commands = [
            PropertyCommand::Set(SetProperty::new("cam", "position.x", 140., 7.43)).into(),
            KeyframeCommand::Replace(Box::new(ReplaceKeyframes {
                layer_id: "cam".into(),
                channel: "camera.fov".into(),
                keyframes: vec![KeyframeSpec::new(7.43, 60.)],
                replace: true,
                expression: None,
                preserve_hand_edits: true,
                time: 7.43,
            }))
            .into(),
        ];
        assert!(s.transact("Camera", Origin::Extension, &commands).is_err());
        s.transact("Camera", origin, &commands).unwrap();
        let cam = layer(&s, "cam");
        assert_eq!(cam["p"]["position.x"]["kf"].as_array().unwrap().len(), 1);
        assert_eq!(cam["p"]["position.x"]["kf"][0]["v"], 140.);
        assert_eq!(camera_fov_keys(&s)[0]["v"], 60.);
        s.undo().unwrap();
        assert_eq!(project(&s), before);
        s.execute(
            command(json!({"operation":"shot","shot":"orbit","duration":4})),
            origin,
        )
        .unwrap();
        assert_eq!(
            layer(&s, "cam")["p"]["position.x"]["kf"]
                .as_array()
                .unwrap()
                .len(),
            9
        );
    }
}

#[test]
fn shots_are_normal_tracks_and_one_undo() {
    let mut s = store();
    apply(&mut s, json!({"operation":"add_camera","id":"cam"}));
    let p = project(&s);
    apply(
        &mut s,
        json!({"operation":"shot","shot":"orbit","duration":4}),
    );
    assert_eq!(
        layer(&s, "cam")["p"]["position.x"]["kf"]
            .as_array()
            .unwrap()
            .len(),
        9
    );
    s.undo().unwrap();
    assert_eq!(project(&s), p);
}
#[test]
fn duplicate_remaps_all_3d_key_ids() {
    let mut s = store();
    apply(
        &mut s,
        json!({"operation":"add_object","id":"model","object":{"source":{"primitive":"sphere"},"material":{"p":{"roughness":{"v":0.4,"kf":[{"t":0,"v":0.5,"i":"key"}]}}}}}),
    );
    apply(
        &mut s,
        json!({"operation":"duplicate","target":"model","name":"Copy"}),
    );
    let p = project(&s);
    let ls = p["comps"]["C"]["layers"].as_array().unwrap();
    let copy = ls.iter().find(|l| l["name"] == "Copy").unwrap();
    assert_ne!(
        copy["d"]["data"]["object"]["material"]["p"]["roughness"]["kf"][0]["i"],
        "key"
    );
    assert_eq!(
        layer(&s, "model")["d"]["data"]["object"]["material"]["p"]["roughness"]["kf"][0]["i"],
        "key"
    );
}
#[test]
fn saved_pmv_reopens_exact_content_and_undo() {
    let mut dir = common::TempDir::new("scene3d");
    dir.0 = std::fs::canonicalize(&dir.0).unwrap();
    let mut s = store();
    apply(
        &mut s,
        json!({"operation":"add_object","id":"model","object":{"source":{"primitive":"roundedBox"},"material":{"screen":"screen","p":{"iridescence":700}}}}),
    );
    let p = project(&s);
    let path = dir.path("scene.pmv");
    common::save_as(&mut s, &path).unwrap();
    let mut reopened = DocumentStore::open(
        pm_kernel::project_io::open_project(&path, Default::default()).unwrap(),
    );
    assert_eq!(project(&reopened), p);
    reopened.undo().unwrap();
    assert!(
        project(&reopened)["comps"]["C"]["layers"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}
#[test]
fn animated_legacy_upgrade_uses_original_expression_context() {
    let p = json!({"id":"P","name":"Legacy","compId":"C","w":640,"h":360,"fps":30,"dur":2,"layers":[{"id":"old","name":"Old","type":"extension","from":0,"dur":1,"p":{},"d":{"definition":"powermove.3d.obj-model","data":{"assetId":"asset"},"params":{"yaw":{"v":0,"kf":[],"expr":"time * 90"},"autoRotate":{"v":true,"kf":[],"expr":null},"speed":{"v":25,"kf":[],"expr":null}}}}],"assets":{}});
    let s = DocumentStore::new_untitled(to_model(&p));
    let root = project(&s);
    let layers = root["comps"]["C"]["layers"].as_array().unwrap();
    assert_eq!(layers[0]["type"], "group");
    let camera = layers
        .iter()
        .find(|l| l["d"]["definition"] == "powermove.3d.camera")
        .unwrap();
    assert_eq!(
        camera["p"]["position.x"]["kf"].as_array().unwrap().len(),
        31
    );
    let model = layers
        .iter()
        .find(|l| l["d"]["definition"] == "powermove.3d.object")
        .unwrap();
    assert_eq!(model["p"]["rotation.y"]["kf"].as_array().unwrap().len(), 31);
    assert_eq!(model["p"]["rotation.y"]["kf"][30]["v"], 50.);
}
#[test]
fn deferred_undo_migrates_escaped_legacy_definition() {
    let dir = common::TempDir::new("scene3d-deferred");
    let file = dir.path("escaped.pmv");
    let path = json!(["comps", "C", "layers"]);
    let old = json!({"id":"old","name":"Old","type":"extension","from":0,"dur":5,"p":{},
        "d":{"definition":"powermove.3d.object","data":{"object":{"source":{"primitive":"box"}}}}});
    let envelope = json!({
        "proj":{"id":"P","name":"History","compId":"C","w":640,"h":360,"fps":30,"dur":10,"layers":[],"assets":{}},
        "history":{"version":1,"paths":"composition","index":0,"padding":"x".repeat(256 * 1024),
            "entries":[{"label":"Remove","forward":[{"path":path,"exists":true,"value":[]}],
                "backward":[{"path":path,"exists":true,"value":[old]}]}]}
    });
    // Plain JSON opens eagerly. A wrapped PMV3 header retains raw history.
    let header = json!({"document":envelope,"media":[]})
        .to_string()
        .replace("3d.object", r"3d.\u006fbject");
    let mut bytes = b"PMV3\n".to_vec();
    bytes.extend_from_slice(&(header.len() as u32).to_le_bytes());
    bytes.extend_from_slice(header.as_bytes());
    std::fs::write(&file, bytes).unwrap();
    let opened = pm_kernel::project_io::open_project_deferred(&file, Default::default()).unwrap();
    assert!(opened.history.is_none());
    let mut store = DocumentStore::open(opened);
    assert!(store.upgraded_on_open());
    store.undo().unwrap();
    let mut eager = DocumentStore::open(
        pm_kernel::project_io::open_project(&file, Default::default()).unwrap(),
    );
    eager.undo().unwrap();
    assert_eq!(layer(&store, "old")["threeD"], true);
    assert_eq!(project(&store), project(&eager));
}

#[test]
fn legacy_history_and_redo_are_upgraded_without_duplicate_archive() {
    let mut dir = common::TempDir::new("scene3d-history");
    dir.0 = std::fs::canonicalize(&dir.0).unwrap();
    let p = json!({"id":"P","name":"History","compId":"C","w":640,"h":360,"fps":30,"dur":10,"layers":[{"id":"old","name":"Edited","type":"extension","from":0,"dur":5,"p":{},"d":{"definition":"powermove.3d.scene","data":{"scene":{"objects":[{"id":"box","source":{"primitive":"box"}}]}}}}],"assets":{}});
    let path = json!(["comps", "C", "layers", 0, "name"]);
    let history = json!({"version":1,"paths":"composition","index":0,"entries":[{"label":"Rename","forward":[{"path":path,"exists":true,"value":"Edited"}],"backward":[{"path":path,"exists":true,"value":"Original"}]},{"label":"Rename again","forward":[{"path":path,"exists":true,"value":"Redo"}],"backward":[{"path":path,"exists":true,"value":"Edited"}]}]});
    let file = dir.path("legacy.json");
    std::fs::write(&file, json!({"proj":p,"history":history}).to_string()).unwrap();
    let mut s = DocumentStore::open(
        pm_kernel::project_io::open_project(&file, Default::default()).unwrap(),
    );
    assert_eq!(layer(&s, "old")["type"], "group");
    assert_eq!(layer(&s, "old")["name"], "Edited");
    assert!(project(&s).get("native3dHistoryArchive").is_none());
    s.undo().unwrap();
    assert_eq!(layer(&s, "old")["name"], "Original");
    assert_eq!(layer(&s, "old")["type"], "group");
    s.redo().unwrap();
    s.redo().unwrap();
    assert_eq!(layer(&s, "old")["name"], "Redo");
    let output = dir.path("native.pmv");
    common::save_as(&mut s, &output).unwrap();
    let p = project(&s);
    let mut s = DocumentStore::open(
        pm_kernel::project_io::open_project(&output, Default::default()).unwrap(),
    );
    assert_eq!(project(&s), p);
    s.undo().unwrap();
    assert_eq!(layer(&s, "old")["name"], "Edited");
}
fn geometric(s: &mut DocumentStore, args: Value) {
    let geometry = pm_kernel::commands::scene3d::prepare_geometry(
        &s.snapshot(),
        None,
        &to_model(&args),
        &[],
        0.,
        &pm_scene3d::geometry::NoAssets,
    )
    .unwrap();
    s.execute(
        Scene3dCommand::ApplyPrepared {
            comp: None,
            args: to_model(&args),
            selection: vec![],
            time: 0.,
            autokey: false,
            geometry,
        }
        .into(),
        Origin::Interface,
    )
    .unwrap();
}
#[test]
fn drop_to_floor_uses_real_bounds_and_rejects_stale_preflight() {
    let mut s = store();
    apply(
        &mut s,
        json!({"operation":"add_object","id":"model","object":{"source":{"primitive":"box"},"p":{"y":5}}}),
    );
    let args = json!({"operation":"drop_to_floor","target":"model"});
    let geometry = pm_kernel::commands::scene3d::prepare_geometry(
        &s.snapshot(),
        None,
        &to_model(&args),
        &[],
        0.,
        &pm_scene3d::geometry::NoAssets,
    )
    .unwrap();
    apply(
        &mut s,
        json!({"operation":"update_object","target":"model","patch":{"name":"Changed"}}),
    );
    let before = project(&s);
    assert!(
        s.execute(
            Scene3dCommand::ApplyPrepared {
                comp: None,
                args: to_model(&args),
                selection: vec![],
                time: 0.,
                autokey: false,
                geometry
            }
            .into(),
            Origin::Mcp
        )
        .is_err()
    );
    assert_eq!(project(&s), before);
    geometric(&mut s, args);
    assert_eq!(layer(&s, "model")["p"]["position.y"]["v"], 0.5);
}
#[test]
fn auto_studio_is_one_atomic_edit() {
    let mut s = store();
    apply(&mut s, json!({"operation":"add_object","id":"model"}));
    let before = project(&s);
    geometric(&mut s, json!({"operation":"auto_studio"}));
    let p = project(&s);
    let ls = p["comps"]["C"]["layers"].as_array().unwrap();
    assert_eq!(ls.len(), 5);
    assert_eq!(
        ls.iter()
            .filter(|l| l["d"]["definition"] == "powermove.3d.light"
                && l["d"]["data"]["light"]["type"] == "area")
            .count(),
        3
    );
    s.undo().unwrap();
    assert_eq!(project(&s), before);
}
#[test]
fn place_on_uses_world_bounds() {
    let mut s = store();
    apply(
        &mut s,
        json!({"operation":"add_object","id":"stand","object":{"source":{"primitive":"box"},"p":{"x":4,"y":1,"sy":2}}}),
    );
    apply(
        &mut s,
        json!({"operation":"add_object","id":"model","object":{"source":{"primitive":"sphere"},"p":{"x":-2,"y":5}}}),
    );
    geometric(
        &mut s,
        json!({"operation":"place_on","target":"model","on_target":"stand"}),
    );
    assert_eq!(layer(&s, "model")["p"]["position.x"]["v"], 4.);
    let args = to_model(&json!({"operation":"place_on","target":"model","on_target":"stand"}));
    let g = pm_kernel::commands::scene3d::prepare_geometry(
        &s.snapshot(),
        None,
        &args,
        &[],
        0.,
        &pm_scene3d::geometry::NoAssets,
    )
    .unwrap();
    assert!(
        (g.bounds["model"][1].as_f64().unwrap() - g.bounds["stand"][4].as_f64().unwrap()).abs()
            < 1e-10
    );
}

fn group(s: &mut DocumentStore, ids: &[&str]) {
    s.execute(
        GroupCommand::Group {
            layer_ids: ids.iter().map(|id| (*id).to_owned()).collect(),
            group_id: "group".into(),
            name: None,
            time: 0.,
        }
        .into(),
        Origin::Interface,
    )
    .unwrap();
}

/// Where a group's `key` channels, in the pixels it is placed in, are in the
/// scene.
fn in_scene(group: &Value, key: &str) -> [f64; 3] {
    let m = pm_eval::space3d::pixel_to_scene(640., 360.);
    let v = ["x", "y", "z"].map(|axis| group["p"][format!("{key}.{axis}")]["v"].as_f64().unwrap());
    [0, 1, 2].map(|i| m[i] * v[0] + m[4 + i] * v[1] + m[8 + i] * v[2] + m[12 + i])
}

#[test]
fn group_studio_objects_centers_their_extents_and_preserves_world_poses() {
    let mut s = store();
    apply(
        &mut s,
        json!({"operation":"add_object","id":"a","object":{
            "source":{"primitive":"box","parameters":{"width":2,"height":2,"depth":2}},
            "p":{"x":2,"y":3,"z":4}
        }}),
    );
    apply(
        &mut s,
        json!({"operation":"add_object","id":"b","object":{
            "source":{"primitive":"roundedBox","parameters":{"width":4,"height":6,"depth":8}},
            "p":{"x":9,"y":9,"z":9}
        }}),
    );
    let before = project(&s);
    let worlds = |s: &DocumentStore| {
        pm_kernel::commands::scene3d::resolve_scene(&s.snapshot(), None, 0.)
            .unwrap()
            .model_worlds
    };
    let original = worlds(&s);
    group(&mut s, &["a", "b"]);
    let g = layer(&s, "group");
    assert_eq!(g["threeD"], true);
    // The union runs from (1, 2, 3) to (11, 12, 13).
    for key in ["anchor", "position"] {
        let center = in_scene(&g, key);
        for (at, center) in center.into_iter().zip([6., 7., 8.]) {
            assert!((at - center).abs() < 1e-9, "{key}: {at} != {center}");
        }
    }
    assert_eq!(worlds(&s), original);
    s.undo().unwrap();
    assert_eq!(project(&s), before);
    s.redo().unwrap();
    assert_eq!(worlds(&s), original);
    s.execute(
        GroupCommand::Ungroup {
            group_ids: vec!["group".into()],
            time: 0.,
        }
        .into(),
        Origin::Interface,
    )
    .unwrap();
    assert_eq!(worlds(&s), original);
}

#[test]
fn group_imported_model_uses_retained_bounds_with_a_3d_null() {
    let mut s = store();
    apply(&mut s, json!({"operation":"add_object","id":"model"}));
    let mut p = project(&s);
    p["assets"]["mesh"] = json!({"kind":"model","native3dBounds":{
        "version":1,"bounds":[-1,-1,-2,1,1,2]
    }});
    let layers = p["comps"]["C"]["layers"].as_array_mut().unwrap();
    layers[0]["d"]["data"]["object"]["source"] = json!({"assetId":"mesh"});
    layers.push(
        // A null is placed in pixels: this one stands at 10 in the scene.
        json!({"id":"pivot","type":"null","threeD":true,"from":0,"dur":10,
        "on":true,"p":{"position.z":{"v":-600,"kf":[]}},"d":{}}),
    );
    let mut s = DocumentStore::new_untitled(to_model(&p));
    group(&mut s, &["model", "pivot"]);
    let g = layer(&s, "group");
    // The model reaches from -2 to 2.
    for key in ["anchor", "position"] {
        let z = in_scene(&g, key)[2];
        assert!((z - 4.).abs() < 1e-9, "{key}: {z}");
    }
}

#[test]
fn enabling_3d_on_an_existing_model_group_centers_depth() {
    let mut s = store();
    apply(
        &mut s,
        json!({"operation":"add_object","id":"box","object":{"source":{"primitive":"box"},"p":{"z":7}}}),
    );
    let mut p = project(&s);
    let layers = p["comps"]["C"]["layers"].as_array_mut().unwrap();
    layers[0]["group"] = json!("g");
    layers.insert(
        0,
        json!({"id":"g","type":"group","threeD":false,"on":true,"from":0,"dur":10,"p":{},"d":{}}),
    );
    let mut s = DocumentStore::new_untitled(to_model(&p));
    s.execute(
        LayerCommand::Set {
            layer_id: "g".into(),
            patch: LayerPatch {
                three_d: Some(true),
                ..Default::default()
            },
        }
        .into(),
        Origin::Interface,
    )
    .unwrap();
    let g = layer(&s, "g");
    assert_eq!(g["p"]["anchor.z"]["v"], 7.);
    assert_eq!(g["p"]["position.z"]["v"], 7.);
}

#[test]
fn exploded_group_writes_normal_position_tracks() {
    let mut s = store();
    for (id, x) in [("left", -2), ("right", 2)] {
        apply(
            &mut s,
            json!({"operation":"add_object","id":id,"object":{"source":{"primitive":"box"},"p":{"x":x}}}),
        );
    }
    group(&mut s, &["left", "right"]);
    let before = project(&s);
    geometric(
        &mut s,
        json!({"operation":"explode","target":"group","duration":2}),
    );
    assert_eq!(
        layer(&s, "left")["p"]["position.x"]["kf"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        layer(&s, "right")["p"]["position.x"]["kf"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    s.undo().unwrap();
    assert_eq!(project(&s), before);
}
#[test]
fn imported_glb_and_originals_survive_undo_reopen_and_archive_recovery() {
    use pm_scene3d::import::{self, ImportFile, archive::Archive};
    let mut dir = common::TempDir::new("scene3d-import");
    dir.0 = std::fs::canonicalize(&dir.0).unwrap();
    let bytes = import::triangle_glb(&[[0., 0., 0.], [1., 0., 0.], [0., 1., 0.]], &[0, 1, 2]);
    let archive = Archive::open(&dir.path("archive")).unwrap();
    let receipt = std::sync::Arc::new(
        archive
            .admit(
                import::prepare(
                    vec![ImportFile {
                        name: "product.glb".into(),
                        mime: "model/gltf-binary".into(),
                        bytes: bytes.clone(),
                    }],
                    None,
                )
                .unwrap(),
            )
            .unwrap(),
    );
    let mut s = store();
    let before = project(&s);
    s.execute(
        Scene3dCommand::Import {
            comp: None,
            asset_id: "asset".into(),
            layer_id: "model".into(),
            receipt: receipt.clone(),
            time: 0.,
            setup_studio: true,
        }
        .into(),
        Origin::Interface,
    )
    .unwrap();
    assert_eq!(
        project(&s)["comps"]["C"]["layers"]
            .as_array()
            .unwrap()
            .len(),
        5
    );
    assert_eq!(s.media().len(), 1);
    let imported = project(&s);
    s.undo().unwrap();
    assert_eq!(project(&s), before);
    assert!(receipt.primary().path().exists());
    s.redo().unwrap();
    assert_eq!(project(&s), imported);
    let path = dir.path("import.pmv");
    common::save_as(&mut s, &path).unwrap();
    let mut reopened = DocumentStore::open(
        pm_kernel::project_io::open_project(&path, Default::default()).unwrap(),
    );
    assert_eq!(reopened.media().len(), 1);
    assert_eq!(
        imported["assets"]["asset"]["native3dSources"][0]["id"],
        "asset"
    );
    let out = dir.path("asset.bin");
    reopened
        .media()
        .get("asset")
        .unwrap()
        .copy_to(&out)
        .unwrap();
    assert_eq!(std::fs::read(out).unwrap(), bytes);
    reopened.undo().unwrap();
    assert!(project(&reopened)["assets"].get("asset").is_none());
    // Simulate journal/library recovery with metadata and the durable content
    // archive, without relying on a PMV media range or an original source file.
    let mut recovered = DocumentStore::new_untitled(to_model(&imported));
    let recovered_receipt =
        std::sync::Arc::new(archive.recover(&imported["assets"]["asset"]).unwrap());
    let rev = recovered.revision();
    recovered
        .execute(
            Scene3dCommand::BindImport {
                asset_id: "asset".into(),
                receipt: recovered_receipt,
            }
            .into(),
            Origin::Interface,
        )
        .unwrap();
    assert_eq!(recovered.revision(), rev);
    assert_eq!(recovered.media().len(), 1);
    common::save_as(&mut recovered, &dir.path("recovered.pmv")).unwrap();
}
#[test]
fn normal_add_layer_and_content_commands_support_registered_3d_definitions() {
    use pm_kernel::commands::layers::AddLayer;
    let mut s = store();
    let content=to_model(&json!({"definition":"powermove.3d.object","data":{"object":{"source":{"primitive":"box"}}}})).as_object().unwrap().clone();
    s.execute(
        LayerCommand::Add(Box::new(AddLayer {
            id: "model".into(),
            layer_type: "extension".into(),
            comp: None,
            name: None,
            from: None,
            duration: None,
            content,
            properties: to_model(&json!({"opacity":40}))
                .as_object()
                .unwrap()
                .clone(),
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
        .into(),
        Origin::Extension,
    )
    .unwrap();
    assert_eq!(layer(&s, "model")["p"]["opacity"]["v"], 40);
    let patch = to_model(&json!({"data":{"object":{"source":{"primitive":"sphere"}}}}))
        .as_object()
        .unwrap()
        .clone();
    s.execute(
        pm_kernel::ContentCommand::Set {
            layer_id: "model".into(),
            patch,
            time: 0.,
        }
        .into(),
        Origin::Extension,
    )
    .unwrap();
    assert_eq!(
        layer(&s, "model")["d"]["data"]["object"]["source"]["primitive"],
        "sphere"
    );
}
#[test]
fn full_channel_assignment_validates_expression_and_keeps_keys_addressable() {
    let mut s = store();
    apply(
        &mut s,
        json!({"operation":"add_object","id":"model","object":{"source":{"primitive":"box"},"p":{"sx":{"v":1,"kf":[{"t":0,"v":1}]},"sy":{"v":1,"kf":[{"t":0,"v":1}]}}}}),
    );
    let l = layer(&s, "model");
    let a = &l["p"]["scale.x"]["kf"][0]["i"];
    let b = &l["p"]["scale.y"]["kf"][0]["i"];
    assert!(a.is_string() && b.is_string());
    assert_ne!(a, b);
    let before = project(&s);
    assert!(s.execute(command(json!({"operation":"update_object","target":"model","patch":{"material":{"p":{"roughness":{"v":0.5,"kf":[],"expr":"("}}}}})),Origin::Interface).is_err());
    assert_eq!(project(&s), before);
}
#[test]
fn resolved_service_uses_the_native_world_and_opacity_evaluator() {
    let mut s = store();
    apply(
        &mut s,
        json!({"operation":"add_object","id":"model","object":{"source":{"primitive":"box"},"p":{"x":3,"y":4,"z":5}}}),
    );
    s.execute(
        PropertyCommand::Set(SetProperty::new("model", "opacity", 40., 0.)).into(),
        Origin::Interface,
    )
    .unwrap();
    apply(
        &mut s,
        json!({"operation":"add_light","id":"light","light":{"type":"area"}}),
    );
    apply(&mut s, json!({"operation":"add_camera","id":"camera"}));
    let resolved = pm_kernel::commands::scene3d::resolve_scene(&s.snapshot(), None, 0.).unwrap();
    assert_eq!(&resolved.model_worlds["model"][12..15], &[3., 4., 5.]);
    assert_eq!(resolved.opacities["model"], 0.4);
    assert_eq!(resolved.camera_id.as_deref(), Some("camera"));
    assert_eq!(resolved.targets["light"], [0.; 3]);
}

#[test]
fn unrepresentable_unicode_keeps_original_units_and_reports_failed_upgrade() {
    let input = pm_model::json::parse(r#"{"id":"P","compId":"C","w":8,"h":8,"fps":30,"dur":1,"unknown":"\ud800","layers":[{"id":"legacy","ty":"extension","d":{"definition":"powermove.3d.obj-model","data":{"assetId":"a"}}}],"assets":{}}"#).unwrap();
    let original = input.get("layers").unwrap().as_array().unwrap()[0].clone();
    let mut s = DocumentStore::new_untitled(input.clone());
    let root = s.snapshot().root().unwrap().to_value();
    assert_eq!(root.get("unknown"), input.get("unknown"));
    let l = &root
        .get("comps")
        .unwrap()
        .get("C")
        .unwrap()
        .get("layers")
        .unwrap()
        .as_array()
        .unwrap()[0];
    assert_eq!(
        l.get("native3dArchive").unwrap().get("source"),
        Some(&original)
    );
    assert_eq!(
        l.get("d").unwrap().get("definition").unwrap().as_str(),
        Some("powermove.3d.unupgraded")
    );
    assert!(l.get("native3dUpgradeIssue").is_some());
    let mut dir = common::TempDir::new("scene3d-unicode");
    dir.0 = std::fs::canonicalize(&dir.0).unwrap();
    let path = dir.path("retained.pmv");
    common::save_as(&mut s, &path).unwrap();
    let reopened = DocumentStore::open(
        pm_kernel::project_io::open_project(&path, Default::default()).unwrap(),
    );
    assert_eq!(
        reopened.snapshot().root().unwrap().to_value(),
        s.snapshot().root().unwrap().to_value()
    );
}

#[test]
fn splat_import_undo_reopen_preserves_exact_source() {
    use pm_scene3d::import::{self, ImportFile, archive::Archive};
    let mut dir = common::TempDir::new("scene3d-splat-save");
    dir.0 = std::fs::canonicalize(&dir.0).unwrap();
    let mut bytes = [0f32, 0., 0., 1., 1., 1.]
        .into_iter()
        .flat_map(f32::to_le_bytes)
        .collect::<Vec<_>>();
    bytes.extend([255, 128, 32, 255, 255, 128, 128, 128]);
    let receipt = std::sync::Arc::new(
        Archive::open(&dir.path("archive"))
            .unwrap()
            .admit(
                import::prepare(
                    vec![ImportFile {
                        name: "scene.splat".into(),
                        mime: "".into(),
                        bytes: bytes.clone(),
                    }],
                    None,
                )
                .unwrap(),
            )
            .unwrap(),
    );
    let mut s = store();
    apply(&mut s, json!({"operation":"add_camera","id":"cam"}));
    s.execute(
        Scene3dCommand::Import {
            comp: None,
            asset_id: "splat".into(),
            layer_id: "model".into(),
            receipt,
            time: 0.,
            setup_studio: true,
        }
        .into(),
        Origin::Interface,
    )
    .unwrap();
    let imported = project(&s);
    let path = dir.path("splat.pmv");
    common::save_as(&mut s, &path).unwrap();
    let mut reopened = DocumentStore::open(
        pm_kernel::project_io::open_project(&path, Default::default()).unwrap(),
    );
    assert_eq!(project(&reopened), imported);
    let out = dir.path("source.splat");
    reopened
        .media()
        .get("splat")
        .unwrap()
        .copy_to(&out)
        .unwrap();
    assert_eq!(std::fs::read(out).unwrap(), bytes);
    reopened.undo().unwrap();
    assert!(project(&reopened)["assets"].get("splat").is_none());
}

#[test]
fn studio_environment_quality_channels_undo_and_pmv_are_exact() {
    let mut s = store();
    let edits = [
        json!({"operation":"set_world","id":"world","world":{"mode":"sky","preset":"golden-hour","p":{"elevation":8,"fogDensity":0.003}}}),
        json!({"operation":"add_fog","id":"mist","fog":{"p":{"density":0.035}}}),
        json!({"operation":"add_terrain","id":"ground","terrain":{"p":{"resolution":8,"seed":41},"regions":[{"p":{"minSlope":32,"color":"#8C7D64"}}]}}),
        json!({"operation":"add_scatter","id":"trees","scatter":{"model":"nature:conifer","surface":"ground","p":{"count":12,"seed":71}}}),
        json!({"operation":"update_fog","target":"mist","patch":{"p":{"density":{"v":0.02,"kf":[{"t":2,"v":0.05,"i":"fog-key","future":"keep"}],"expr":null}}}}),
        json!({"operation":"set_material_options","target":"ground","patch":{"castsShadows":"only","appearsInReflections":false}}),
        json!({"operation":"set_render_quality","preset":"preview"}),
        json!({"operation":"set_render_quality","patch":{"maxSamples":128}}),
    ];
    for edit in edits {
        let before = project(&s);
        apply(&mut s, edit);
        let after = project(&s);
        s.undo().unwrap();
        assert_eq!(project(&s), before);
        s.redo().unwrap();
        assert_eq!(project(&s), after);
    }
    s.execute(
        PropertyCommand::Set(SetProperty::new("world", "world.azimuth", 30., 0.)).into(),
        Origin::Interface,
    )
    .unwrap();
    s.execute(
        PropertyCommand::Set(SetProperty::new(
            "ground",
            "terrain.region0.roughness",
            0.7,
            0.,
        ))
        .into(),
        Origin::Interface,
    )
    .unwrap();
    assert_eq!(
        layer(&s, "world")["d"]["data"]["object"]["world"]["p"]["azimuth"]["v"],
        30.
    );
    assert_eq!(
        layer(&s, "ground")["d"]["data"]["object"]["terrain"]["regions"][0]["p"]["roughness"]["v"],
        0.7
    );
    let saved = project(&s);
    let mut dir = common::TempDir::new("studio-contract");
    dir.0 = std::fs::canonicalize(&dir.0).unwrap();
    let path = dir.path("scene.pmv");
    common::save_as(&mut s, &path).unwrap();
    let reopened = DocumentStore::open(
        pm_kernel::project_io::open_project(&path, Default::default()).unwrap(),
    );
    assert_eq!(project(&reopened), saved);
    assert_eq!(saved["comps"]["C"]["studioQuality"]["preset"], "custom");
}

/// One World per shot, as pasting a shot's layers leaves them.
fn two_worlds(first: (f64, f64), second: (f64, f64)) -> DocumentStore {
    let mut s = store();
    apply(&mut s, json!({"operation":"set_world","id":"first"}));
    let mut copy = layer(&s, "first");
    copy["id"] = json!("second");
    let mut root = project(&s);
    let layers = root["comps"]["C"]["layers"].as_array_mut().unwrap();
    // The later shot on top, as a paste puts it.
    layers.insert(0, copy);
    for l in layers {
        let (from, dur) = if l["id"] == "first" { first } else { second };
        (l["from"], l["dur"]) = (json!(from), json!(dur));
    }
    DocumentStore::new_untitled(to_model(&root))
}

#[test]
fn a_world_per_shot_leaves_the_composition_editable() {
    // 3.4 + 3.0333… is no exact float: shots that touch don't overlap.
    let mut s = two_worlds((0., 3.4), (3.4, 3.0333333333333337));
    let before = project(&s);
    apply(
        &mut s,
        json!({"operation":"add_object","id":"laptop","object":{"source":{"primitive":"box"}}}),
    );
    assert_eq!(layer(&s, "laptop")["d"]["data"]["object"]["source"]["primitive"], "box");
    s.undo().unwrap();
    assert_eq!(project(&s), before);
}

#[test]
fn set_world_edits_the_named_world_or_the_one_on_screen() {
    let intensity = |s: &DocumentStore, id: &str| {
        layer(s, id)["d"]["data"]["object"]["world"]["p"]["intensity"]["v"].as_f64()
    };
    let mut s = two_worlds((0., 3.), (3., 3.));
    apply(&mut s, json!({"operation":"set_world","target":"first","world":{"p":{"intensity":2}}}));
    assert_eq!((intensity(&s, "first"), intensity(&s, "second")), (Some(2.), Some(1.)));
    // At 0 s, where `command` edits, only the first shot's World is up.
    apply(&mut s, json!({"operation":"set_world","world":{"p":{"intensity":3}}}));
    assert_eq!((intensity(&s, "first"), intensity(&s, "second")), (Some(3.), Some(1.)));
}

#[test]
fn worlds_that_already_overlap_block_only_another_overlap() {
    let mut s = two_worlds((0., 4.), (2., 4.));
    apply(
        &mut s,
        json!({"operation":"add_object","id":"laptop","object":{"source":{"primitive":"box"}}}),
    );
    let before = project(&s);
    let error = s
        .execute(command(json!({"operation":"duplicate","target":"first"})), Origin::Interface)
        .unwrap_err();
    assert!(error.to_string().contains("one World layer"), "{error}");
    assert_eq!(project(&s), before);
}

#[test]
fn environment_cycles_and_invalid_ranges_fail_atomically() {
    let mut s = store();
    apply(&mut s, json!({"operation":"set_world","id":"world"}));
    apply(
        &mut s,
        json!({"operation":"add_terrain","id":"ground","terrain":{"p":{"resolution":8},"regions":[{"p":{}}]}}),
    );
    for edit in [
        json!({"operation":"set_world","patch":{"source":{"layerId":"world"}}}),
        json!({"operation":"add_scatter","scatter":{"model":"ground","surface":"ground","p":{"scaleMin":2,"scaleMax":1}}}),
        json!({"operation":"update_terrain","target":"ground","patch":{"heights":[0,1]}}),
        json!({"operation":"set_render_quality","patch":{"minSamples":4000,"maxSamples":32}}),
    ] {
        let before = project(&s);
        assert!(s.execute(command(edit), Origin::Mcp).is_err());
        assert_eq!(project(&s), before);
    }
    let mut property = SetProperty::new("world", "world.intensity", 2., 0.);
    property.mark_intent = true;
    s.execute(PropertyCommand::Set(property).into(), Origin::Interface)
        .unwrap();
    s.execute(
        command(json!({"operation":"set_world","patch":{"p":{"intensity":3}}})),
        Origin::Mcp,
    ).unwrap();
    assert_eq!(layer(&s, "world")["d"]["data"]["object"]["world"]["p"]["intensity"]["v"], 3.);
}

#[test]
fn agents_replace_hand_edited_terrain_regions() {
    let mut s = store();
    apply(
        &mut s,
        json!({"operation":"add_terrain","id":"ground","terrain":{"regions":[{"p":{}}]}}),
    );
    let mut p = SetProperty::new("ground", "terrain.region0.roughness", 0.7, 0.);
    p.mark_intent = true;
    s.execute(PropertyCommand::Set(p).into(), Origin::Interface)
        .unwrap();
    s.execute(
        command(json!({"operation":"update_terrain","target":"ground","patch":{"regions":[{"p":{"roughness":0.4}}]}})),
        Origin::Mcp,
    ).unwrap();
    assert_eq!(layer(&s, "ground")["d"]["data"]["object"]["terrain"]["regions"][0]["p"]["roughness"]["v"], 0.4);
}

#[test]
fn fbx_import_undo_and_pmv_keep_converted_and_original_bytes() {
    use pm_scene3d::import::{self, ImportFile, archive::Archive};
    let original =
        include_bytes!("../../../../../engine/crates/pm-import-fbx/fixtures/tiny-animated.fbx");
    let prepared = import::prepare(
        vec![ImportFile {
            name: "animated.fbx".into(),
            mime: "model/fbx".into(),
            bytes: original.to_vec(),
        }],
        None,
    )
    .unwrap();
    let converted = prepared.bytes.clone();
    let mut dir = common::TempDir::new("fbx-roundtrip");
    dir.0 = std::fs::canonicalize(&dir.0).unwrap();
    let archive = Archive::open(&dir.path("archive")).unwrap();
    let receipt = std::sync::Arc::new(archive.admit(prepared).unwrap());
    let mut s = store();
    s.execute(
        Scene3dCommand::Import {
            comp: None,
            asset_id: "fbx".into(),
            layer_id: "product".into(),
            receipt,
            time: 0.,
            setup_studio: false,
        }
        .into(),
        Origin::Interface,
    )
    .unwrap();
    assert_eq!(project(&s)["assets"]["fbx"]["format"], "glb");
    let saved = project(&s);
    let path = dir.path("scene.pmv");
    common::save_as(&mut s, &path).unwrap();
    let mut reopened = DocumentStore::open(
        pm_kernel::project_io::open_project(&path, Default::default()).unwrap(),
    );
    assert_eq!(project(&reopened), saved);
    for (id, expected) in [
        ("fbx", converted.as_slice()),
        ("fbx-source-0", original.as_slice()),
    ] {
        let output = dir.path(&format!("{id}.bin"));
        reopened.media().get(id).unwrap().copy_to(&output).unwrap();
        assert_eq!(std::fs::read(output).unwrap(), expected);
    }
    reopened.undo().unwrap();
    assert!(project(&reopened)["assets"].get("fbx").is_none());
    reopened.redo().unwrap();
    assert_eq!(project(&reopened), saved);
}

#[test]
fn sky_presets_write_source_defaults_and_quality_combines_preset_with_patch() {
    let mut s = store();
    apply(
        &mut s,
        json!({"operation":"set_world","id":"world","world":{"preset":"golden-hour","p":{"haze":5}}}),
    );
    assert_eq!(
        layer(&s, "world")["d"]["data"]["object"]["world"]["p"]["elevation"]["v"],
        6.
    );
    assert_eq!(
        layer(&s, "world")["d"]["data"]["object"]["world"]["p"]["haze"]["v"],
        5.
    );
    let before = project(&s);
    apply(
        &mut s,
        json!({"operation":"set_world","patch":{"preset":"night"}}),
    );
    assert_eq!(
        layer(&s, "world")["d"]["data"]["object"]["world"]["p"]["elevation"]["v"],
        -20.
    );
    s.undo().unwrap();
    assert_eq!(project(&s), before);
    apply(
        &mut s,
        json!({"operation":"set_render_quality","preset":"draft","patch":{"maxSamples":8}}),
    );
    let q = &project(&s)["comps"]["C"]["studioQuality"];
    assert_eq!(q["minSamples"], 4);
    assert_eq!(q["maxSamples"], 8);
    assert_eq!(q["maxBounces"], 4);
}

#[test]
fn legacy_sample_command_updates_composition_quality_in_one_undo_step() {
    let mut s = store();
    apply(&mut s, json!({"operation":"add_camera","id":"cam"}));
    let before = project(&s);
    apply(
        &mut s,
        json!({"operation":"set_environment","patch":{"samples":12}}),
    );
    let after = project(&s);
    let q = &after["comps"]["C"]["studioQuality"];
    assert_eq!(q["maxSamples"], 12);
    assert_eq!(q["minSamples"], 8);
    assert_eq!(q["preset"], "custom");
    assert_eq!(layer(&s, "cam")["d"]["data"]["environment"]["samples"], 12);
    s.undo().unwrap();
    assert_eq!(project(&s), before);
    s.redo().unwrap();
    assert_eq!(project(&s), after);
    let revision = s.revision();
    assert!(
        s.execute(
            command(json!({"operation":"set_environment","patch":{"samples":0}})),
            Origin::Interface
        )
        .is_err()
    );
    assert_eq!(s.revision(), revision);
    assert_eq!(project(&s), after);
    apply(&mut s, json!({"operation":"set_environment","patch":{"samples":4}}));
    let lowered=project(&s);
    assert_eq!(lowered["comps"]["C"]["studioQuality"]["minSamples"],4);
    assert_eq!(lowered["comps"]["C"]["studioQuality"]["maxSamples"],4);
    s.undo().unwrap();assert_eq!(project(&s),after);
}

#[test]
fn extrusion_surfaces_channels_undo_and_pmv_roundtrip() {
    let mut s=DocumentStore::new_untitled(to_model(&json!({"id":"P","compId":"C","w":640,"h":360,"fps":30,"dur":10,"assets":{},"layers":[{"id":"title","name":"Title","type":"text","on":true,"from":0,"dur":10,"p":{},"d":{"text":"Studio","font":"Arial","fontSize":60,"color":"#E8E2CF"}}]})));
    let flat=project(&s);
    apply(&mut s,json!({"operation":"set_extrusion","target":"title","patch":{"enabled":true,"depth":30,"bevelStyle":"convex","bevelDepth":4}}));
    let extruded=project(&s);
    assert_eq!(layer(&s,"title")["threeD"],true);
    assert_eq!(layer(&s,"title")["d"]["extrusion"]["p"]["depth"]["v"],30);
    s.undo().unwrap();assert_eq!(project(&s),flat);s.redo().unwrap();assert_eq!(project(&s),extruded);
    for (i,surface) in pm_scene3d::extrusion::SURFACES.iter().enumerate() {
        apply(&mut s,json!({"operation":"set_surface_material_properties","target":"title","materialIndex":i,"patch":{"color":"#FFFFFF","roughness":0.25,"metallic":0.8}}));
        apply(&mut s,json!({"operation":"set_surface_material_map","target":"title","surface":surface,"slot":"normal","map":"paint"}));
        s.execute(PropertyCommand::Set(SetProperty::new("title",format!("ms.{surface}.roughness"),0.7,0.)).into(),Origin::Mcp).unwrap();
        assert_eq!(layer(&s,"title")["d"]["extrusion"]["surfaces"][surface]["properties"]["roughness"]["v"],0.7);
    }
    let authored=project(&s);
    assert!(s.execute(command(json!({"operation":"set_extrusion","target":"title","patch":{"depth":-1}})),Origin::Mcp).is_err());
    assert!(s.execute(command(json!({"operation":"set_material_map","target":"title","slot":"normal","map":{"layerId":"title"}})),Origin::Mcp).is_err());
    assert_eq!(project(&s),authored);
    let mut dir=common::TempDir::new("extrusion");dir.0=std::fs::canonicalize(&dir.0).unwrap();let path=dir.path("text.pmv");
    common::save_as(&mut s,&path).unwrap();
    let mut reopened=DocumentStore::open(pm_kernel::project_io::open_project(&path,Default::default()).unwrap());
    assert_eq!(project(&reopened),authored);reopened.undo().unwrap();reopened.redo().unwrap();assert_eq!(project(&reopened),authored);
    apply(&mut reopened,json!({"operation":"set_material_properties","target":"title","surface":"back","patch":{"roughness":null}}));
    assert!(layer(&reopened,"title")["d"]["extrusion"]["surfaces"]["back"]["properties"].get("roughness").is_none());
    reopened.undo().unwrap();assert_eq!(project(&reopened),authored);
}

#[test]
fn live_material_source_records_undo_and_reopen_without_rewriting_sources() {
    let mut s=DocumentStore::new_untitled(to_model(&json!({"id":"P","compId":"C","w":640,"h":360,"fps":30,"dur":10,"assets":{},"layers":[{"id":"art","name":"Art","type":"group","on":false,"from":0,"dur":10,"p":{}},{"id":"paint","name":"Paint","type":"solid","group":"art","on":true,"from":0,"dur":10,"p":{},"d":{"w":32,"h":32,"color":"#FF0000"}}]})));
    apply(&mut s,json!({"operation":"add_object","id":"model","object":{"source":{"primitive":"box"}}}));
    let before=project(&s);let source=layer(&s,"art");
    s.execute(command(json!({"operation":"update_object","target":"model","patch":{"material":{"screen":"screen","maps":{"color":{"layerId":"art"}}},"sourceMaterials":{"1":{"emissive":{"compositionId":"screen"}}}}})),Origin::Mcp).unwrap();
    let saved=project(&s);assert_eq!(layer(&s,"art"),source);assert_eq!(layer(&s,"model")["d"]["data"]["object"]["material"]["maps"]["color"],json!({"layerId":"art"}));
    s.undo().unwrap();assert_eq!(project(&s),before);s.redo().unwrap();assert_eq!(project(&s),saved);
    let mut dir=common::TempDir::new("live-material");dir.0=std::fs::canonicalize(&dir.0).unwrap();let path=dir.path("material.pmv");common::save_as(&mut s,&path).unwrap();let mut opened=DocumentStore::open(pm_kernel::project_io::open_project(&path,Default::default()).unwrap());assert_eq!(project(&opened),saved);opened.undo().unwrap();assert_eq!(project(&opened),before);opened.redo().unwrap();assert_eq!(project(&opened),saved);
}

#[test]
fn repeated_imports_are_grounded_separated_framed_and_one_undo_each() {
    use pm_scene3d::import::{self, ImportFile, archive::Archive};
    let mut dir = common::TempDir::new("placed-imports");
    dir.0 = std::fs::canonicalize(&dir.0).unwrap();
    let archive = Archive::open(&dir.path("archive")).unwrap();
    let bytes = import::triangle_glb(&[[0., 0., 0.], [1., 0., 0.], [0., 1., 0.]], &[0, 1, 2]);
    let receipt = std::sync::Arc::new(
        archive
            .admit(
                import::prepare(
                    vec![ImportFile {
                        name: "part.glb".into(),
                        mime: "model/gltf-binary".into(),
                        bytes,
                    }],
                    None,
                )
                .unwrap(),
            )
            .unwrap(),
    );
    let mut s = store();
    let import = |s: &mut DocumentStore, asset: &str, id: &str, setup_studio: bool| {
        s.execute(
            Scene3dCommand::Import {
                comp: None,
                asset_id: asset.into(),
                layer_id: id.into(),
                receipt: receipt.clone(),
                time: 0.,
                setup_studio,
            }
            .into(),
            Origin::Interface,
        )
        .unwrap()
    };
    import(&mut s, "a", "one", true);
    let first = project(&s);
    let camera = first["comps"]["C"]["layers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| pm_scene3d::schema::role(l) == Some(pm_scene3d::schema::Role::Camera))
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let old_camera = layer(&s, &camera);
    import(&mut s, "b", "two", true);
    let placed = project(&s);
    assert_eq!(
        placed["comps"]["C"]["layers"].as_array().unwrap().len(),
        6,
        "the existing rig must be reused"
    );
    assert_ne!(
        layer(&s, &camera),
        old_camera,
        "studio imports frame the two models"
    );
    let mut geometry = pm_scene3d::geometry::LoadedAssets::default();
    for asset in ["a", "b"] {
        geometry.insert_shared(
            asset.into(),
            placed["assets"][asset].clone(),
            receipt.model(),
        );
    }
    let bounds = |id: &str| {
        let args = to_model(&json!({"operation":"drop_to_floor","target":id}));
        let result = pm_kernel::commands::scene3d::prepare_geometry(
            &s.snapshot(),
            None,
            &args,
            &[],
            0.,
            &geometry,
        )
        .unwrap();
        let v = &result.bounds[id];
        std::array::from_fn::<_, 6, _>(|i| v[i].as_f64().unwrap())
    };
    let a = bounds("one");
    let b = bounds("two");
    assert!(pm_kernel::commands::scene3d::prepare_geometry(&s.snapshot(),None,&to_model(&json!({"operation":"auto_studio","target":camera})),&[],0.,&geometry).is_err());
    assert!(
        a[1].abs() < 1e-6 && b[1].abs() < 1e-6,
        "models must meet the ground: {a:?} {b:?}"
    );
    assert!(
        (0..3).any(|i| a[i + 3] < b[i] || b[i + 3] < a[i]),
        "model bounds overlap: {a:?} {b:?}"
    );
    s.undo().unwrap();
    assert_eq!(project(&s), first);
    s.redo().unwrap();
    assert_eq!(project(&s), placed);
    let path = dir.path("placed.pmv");
    common::save_as(&mut s, &path).unwrap();
    let mut opened = DocumentStore::open(
        pm_kernel::project_io::open_project(&path, Default::default()).unwrap(),
    );
    assert_eq!(project(&opened), placed);
    opened.undo().unwrap();
    assert_eq!(project(&opened), first);
    opened.redo().unwrap();
    assert_eq!(project(&opened), placed);
    // A locked shot remains exact while a subsequent import is still placed.
    s.execute(
        Command::SetLayerLocked {
            layer_id: camera.clone(),
            locked: true,
        },
        Origin::Interface,
    )
    .unwrap();
    let locked = layer(&s, &camera);
    let before = project(&s);
    import(&mut s, "c", "three", true);
    assert_eq!(layer(&s, &camera), locked);
    s.undo().unwrap();
    assert_eq!(project(&s), before);
    // setup_studio=false adds no rig/camera edits but still grounds the import.
    let mut bare = store();
    import(&mut bare, "a", "one", false);
    assert_eq!(
        project(&bare)["comps"]["C"]["layers"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert!(
        layer(&bare, "one")["p"]["position.y"]["v"]
            .as_f64()
            .unwrap()
            > 0.
    );
    // Pre-bounds projects still bind their exact retained archive without an edit.
    let mut legacy = first.clone();
    legacy["assets"]["a"]
        .as_object_mut()
        .unwrap()
        .remove("native3dBounds");
    let retained = std::sync::Arc::new(archive.recover(&legacy["assets"]["a"]).unwrap());
    let mut legacy = DocumentStore::new_untitled(to_model(&legacy));
    let before = project(&legacy);
    let revision = legacy.revision();
    legacy
        .execute(
            Scene3dCommand::BindImport {
                asset_id: "a".into(),
                receipt: retained,
            }
            .into(),
            Origin::Interface,
        )
        .unwrap();
    assert_eq!(legacy.revision(), revision);
    assert_eq!(project(&legacy), before);
}

#[test]
fn constant_scene_channels_match_the_expression_evaluator_with_animation() {
    fn express_constants(v:&mut Value) {
        match v {
            Value::Object(m) if m.contains_key("v") && m.get("kf").is_some_and(|k|k.as_array().is_some_and(Vec::is_empty)) && m.get("expr").is_none_or(Value::is_null) => {m.insert("expr".into(),json!("value"));}
            Value::Object(m)=>for v in m.values_mut(){express_constants(v)},
            Value::Array(a)=>for v in a{express_constants(v)},
            _=>{}
        }
    }
    let mut s=store();
    apply(&mut s,json!({"operation":"add_object","id":"model","object":{"source":{"primitive":"box"},"p":{"rx":{"v":0,"kf":[{"t":0,"v":0},{"t":2,"v":90}],"expr":null}},"material":{"p":{"color":"#33AA77","roughness":{"v":0.2,"kf":[],"expr":"time * 0.1 + value"},"metalness":0.4,"emissive":"#223344"}}}}));
    apply(&mut s,json!({"operation":"add_light","id":"key","light":{"type":"area"}}));
    apply(&mut s,json!({"operation":"add_camera","id":"camera"}));
    let mut expressed=project(&s);express_constants(&mut expressed);
    let other=DocumentStore::new_untitled(to_model(&expressed));
    for t in [0.,0.5,1.5] {
        let direct=pm_kernel::commands::scene3d::resolve_scene(&s.snapshot(),None,t).unwrap();
        let evaluated=pm_kernel::commands::scene3d::resolve_scene(&other.snapshot(),None,t).unwrap();
        assert_eq!(direct.scene,evaluated.scene,"t={t}");assert_eq!(direct.model_worlds,evaluated.model_worlds);assert_eq!(direct.targets,evaluated.targets);assert_eq!(direct.opacities,evaluated.opacities);
        let object=direct.scene["objects"].as_array().unwrap().iter().find(|o|o["id"]=="model").unwrap();
        assert!((object["material"]["p"]["roughness"]["v"].as_f64().expect("numeric roughness")-(0.2+t*0.1)).abs()<1e-6,"{object}");
    }
}

#[test]
fn animated_channels_stay_separate_per_layer_and_follow_edits() {
    let track = |from: f64, to: f64| json!({"v":from,"kf":[{"t":0,"v":from,"i":"linear"},{"t":2,"v":to,"i":"linear"}],"expr":null});
    let mut s = store();
    for (id, from, to) in [("a", 10., 30.), ("b", 100., 300.)] {
        apply(&mut s, json!({"operation":"add_light","id":id,"light":{"type":"area","p":{"intensity":track(from,to)}}}));
    }
    apply(&mut s, json!({"operation":"add_camera","id":"cam"}));
    let read = |s: &DocumentStore, id: &str, t: f64| {
        let scene = pm_kernel::commands::scene3d::resolve_scene(&s.snapshot(), None, t).unwrap().scene;
        let lights = scene["lights"].as_array().unwrap();
        let light = lights.iter().find(|l| l["id"] == id).unwrap();
        light["p"]["intensity"]["v"].as_f64().unwrap()
    };
    // Repeated frames of one revision reuse the prepared tracks.
    for _ in 0..3 {
        for (t, a, b) in [(0., 10., 100.), (1., 20., 200.), (2., 30., 300.)] {
            assert!((read(&s, "a", t) - a).abs() < 1e-6);
            assert!((read(&s, "b", t) - b).abs() < 1e-6);
        }
    }
    s.execute(
        KeyframeCommand::Add {
            layer_id: "a".into(),
            channel: "light.intensity".into(),
            time: 1.,
            key_id: "edit".into(),
            value: Some(50.0.into()),
        }
        .into(),
        Origin::Interface,
    )
    .unwrap();
    assert!((read(&s, "a", 1.) - 50.).abs() < 1e-6);
    assert!((read(&s, "b", 1.) - 200.).abs() < 1e-6);
    s.undo().unwrap();
    assert!((read(&s, "a", 1.) - 20.).abs() < 1e-6);
}

#[test]
fn enabling_untouched_legacy_landscape_fog_migrates_with_undo_and_reopen() {
    let mut s = store();
    apply(&mut s, json!({"operation":"set_world","id":"world"}));
    apply(&mut s, json!({"operation":"add_terrain","id":"terrain"}));
    let before = project(&s);
    s.execute(
        PropertyCommand::Set(SetProperty::new("world", "world.fogDensity", 0.004, 0.)).into(),
        Origin::Interface,
    )
    .unwrap();
    let p = layer(&s, "world")["d"]["data"]["object"]["world"]["p"].clone();
    assert_eq!(p["fogHeightFalloff"]["v"], 0.06);
    assert_eq!(p["fogDistance"]["v"], 400.);
    let enabled = project(&s);
    s.undo().unwrap();
    assert_eq!(project(&s), before);
    s.redo().unwrap();
    assert_eq!(project(&s), enabled);
    let mut dir = common::TempDir::new("legacy-fog");
    dir.0 = std::fs::canonicalize(&dir.0).unwrap();
    let path = dir.path("fog.pmv");
    common::save_as(&mut s, &path).unwrap();
    let mut reopened = DocumentStore::open(
        pm_kernel::project_io::open_project(&path, Default::default()).unwrap(),
    );
    assert_eq!(project(&reopened), project(&s));
    reopened.undo().unwrap();
    assert_eq!(project(&reopened), before);
}
#[test]
fn authored_or_active_legacy_fog_is_preserved_in_studios_and_landscapes() {
    for (channels, terrain) in [
        (json!({"fogDensity":0.002,"fogDistance":10000.,"fogHeightFalloff":0.}), false),
        (json!({"fogHeightFalloff":0.03}), true),
        (json!({"fogBaseHeight":5}), true),
        (
            json!({"fogDistance":{"v":10000,"kf":[{"t":0,"v":10000}],"expr":null}}),
            true,
        ),
        (
            json!({"fogHeightFalloff":{"v":0,"kf":[],"expr":"time*0"}}),
            true,
        ),
    ] {
        let mut s = store();
        apply(
            &mut s,
            json!({"operation":"set_world","id":"world","world":{"p":channels}}),
        );
        if terrain {
            apply(&mut s, json!({"operation":"add_terrain","id":"terrain"}));
        }
        let before = layer(&s, "world")["d"]["data"]["object"]["world"]["p"].clone();
        s.execute(
            PropertyCommand::Set(SetProperty::new("world", "world.fogDensity", 0.004, 0.)).into(),
            Origin::Mcp,
        )
        .unwrap();
        let after = layer(&s, "world")["d"]["data"]["object"]["world"]["p"].clone();
        for key in ["fogBaseHeight", "fogHeightFalloff", "fogDistance"] {
            assert_eq!(after[key], before[key]);
        }
    }
}

#[test]
fn world_density_migration_respects_an_explicit_shape_patch() {
    for explicit in [false, true] {
        let mut s = store();
        apply(&mut s, json!({"operation":"set_world","id":"world"}));
        let mut p = json!({"fogDensity":0.004});
        if explicit {
            p["fogDistance"] = json!(10000);
            p["fogHeightFalloff"] = json!(0);
        }
        apply(&mut s, json!({"operation":"set_world","patch":{"p":p}}));
        let p = layer(&s, "world")["d"]["data"]["object"]["world"]["p"].clone();
        assert_eq!(p["fogDistance"]["v"], if explicit { 10000. } else { 400. });
        assert_eq!(p["fogHeightFalloff"]["v"], if explicit { 0. } else { 0.06 });
    }
}

#[test]
fn offline_sampling_limits_are_undoable_saved_and_legacy_quality_still_opens() {
    let mut s=store();let before=project(&s);
    apply(&mut s,json!({"operation":"set_render_quality","preset":"production"}));
    let q=project(&s)["comps"]["C"]["studioQuality"].clone();
    assert_eq!(q["minSamples"],8);assert_eq!(q["maxSamples"],128);
    assert_eq!(q["edgeSamplesMultiplier"],2);assert_eq!(q["transmissionBounces"],8);
    let authored=project(&s);s.undo().unwrap();assert_eq!(project(&s),before);s.redo().unwrap();
    let mut dir=common::TempDir::new("sampling-policy");dir.0=std::fs::canonicalize(&dir.0).unwrap();
    let path=dir.path("sampling.pmv");common::save_as(&mut s,&path).unwrap();
    let mut reopened=common::open_store(&path);assert_eq!(project(&reopened),authored);
    reopened.undo().unwrap();assert_eq!(project(&reopened),before);
    let mut legacy=pm_scene3d::quality::preset("production").unwrap();
    for key in ["perceptualNoise","edgeSamplesMultiplier","diffuseBounces","glossyBounces","transmissionBounces"]{legacy.as_object_mut().unwrap().remove(key);}
    legacy["minSamples"]=json!(32);legacy["maxSamples"]=json!(256);legacy["noiseThreshold"]=json!(0.03);
    assert_eq!(pm_scene3d::quality::validate(legacy.clone()).unwrap(),legacy);
    // Production is Final now, whichever numbers were saved with either name;
    // authored numbers stay as they are.
    let current=pm_scene3d::quality::preset("final").unwrap();
    assert_eq!(pm_scene3d::quality::preset("production").unwrap(),current);
    let mut old_final=legacy.clone();old_final["preset"]=json!("final");
    old_final["minSamples"]=json!(512);old_final["maxSamples"]=json!(1024);old_final["noiseThreshold"]=json!(0.015);
    let mut custom=old_final.clone();custom["preset"]=json!("custom");
    for (stored,want) in [(None,&current),(Some(&legacy),&current),(Some(&old_final),&current),(Some(&custom),&custom)] {
        assert_eq!(&pm_scene3d::quality::saved(stored).unwrap(),want);
    }
    legacy["diffuseBounces"]=json!(33);assert!(pm_scene3d::quality::validate(legacy.clone()).is_err());
    assert!(pm_scene3d::quality::saved(Some(&legacy)).is_err());
}

#[test]
fn enabling_untouched_legacy_studio_fog_migrates_without_terrain() {
    let mut s=store();
    apply(&mut s,json!({"operation":"set_world","id":"world"}));
    let before=project(&s);
    s.execute(PropertyCommand::Set(SetProperty::new("world","world.fogDensity",0.004,0.)).into(),Origin::Interface).unwrap();
    let p=layer(&s,"world")["d"]["data"]["object"]["world"]["p"].clone();
    assert_eq!(p["fogHeightFalloff"]["v"],0.06);
    assert_eq!(p["fogDistance"]["v"],400.);
    let enabled=project(&s);s.undo().unwrap();assert_eq!(project(&s),before);
    s.redo().unwrap();assert_eq!(project(&s),enabled);
    let mut dir=common::TempDir::new("studio-fog");dir.0=std::fs::canonicalize(&dir.0).unwrap();
    let path=dir.path("fog.pmv");common::save_as(&mut s,&path).unwrap();
    let mut reopened=common::open_store(&path);assert_eq!(project(&reopened),enabled);
    reopened.undo().unwrap();assert_eq!(project(&reopened),before);
}

#[test]
fn studio_world_fog_activation_and_creation_migrate_only_untouched_shapes() {
    for existing in [false,true] { for explicit in [false,true] {
        let mut s=store();
        if existing {apply(&mut s,json!({"operation":"set_world","id":"world"}));}
        let before=project(&s);
        let mut p=json!({"fogDensity":0.004});
        if explicit {p["fogDistance"]=json!(10000.);p["fogHeightFalloff"]=json!(0.);}
        apply(&mut s,json!({"operation":"set_world","id":"world","world":{"p":p}}));
        let p=layer(&s,"world")["d"]["data"]["object"]["world"]["p"].clone();
        assert_eq!(p["fogDistance"]["v"],if explicit {10000.}else{400.});
        assert_eq!(p["fogHeightFalloff"]["v"],if explicit {0.}else{0.06});
        let after=project(&s);s.undo().unwrap();assert_eq!(project(&s),before);
        s.redo().unwrap();assert_eq!(project(&s),after);
    }}
}

#[test]
fn inline_meshes_resolve_once_and_keep_the_vertex_budget() {
    use pm_kernel::commands::scene3d::resolve_scene;
    let mesh = |vertices: usize, z: f64| {
        let positions: Vec<f64> = (0..vertices)
            .flat_map(|i| [(i % 100) as f64, (i / 100) as f64, z])
            .collect();
        json!({"mesh":{"positions":positions}})
    };
    let mut s = store();
    for (id, source) in [("leaf", mesh(300, 0.)), ("twin", mesh(300, 0.)), ("other", mesh(300, 1.))] {
        apply(&mut s, json!({"operation":"add_object","id":id,"object":{"source":source}}));
    }
    apply(&mut s, json!({"operation":"add_object","id":"box","object":{"source":{"primitive":"box"}}}));
    let first = resolve_scene(&s.snapshot(), None, 0.).unwrap();
    let object = |r: &pm_scene3d::service::ResolvedScene, id: &str| {
        r.scene["objects"].as_array().unwrap().iter().find(|o| o["id"] == id).unwrap().clone()
    };
    // The frame names the mesh; the document keeps its only copy.
    assert_eq!(object(&first, "leaf")["source"], json!({"mesh":{"shared":&*first.meshes["leaf"].key}}));
    assert_eq!(object(&first, "box")["source"]["primitive"], "box");
    assert!(!first.meshes.contains_key("box"));
    assert_eq!(first.meshes["leaf"].vertices, 300);
    assert_eq!(first.meshes["leaf"].key, first.meshes["twin"].key);
    assert_ne!(first.meshes["leaf"].key, first.meshes["other"].key);
    assert_eq!(
        from_model(&first.meshes["leaf"].source.to_value()).unwrap(),
        layer(&s, "leaf")["d"]["data"]["object"]["source"],
    );
    // A model that also keeps its recipe draws like any other mesh.
    let mut modeled = project(&s);
    let layers = modeled["comps"]["C"]["layers"].as_array_mut().unwrap();
    let leaf = layers.iter_mut().find(|l| l["id"] == "leaf").unwrap();
    leaf["d"]["data"]["object"]["modeling"] = json!({"version":1,"solid":{"shape":{}}});
    let modeled = DocumentStore::new_untitled(to_model(&modeled));
    let modeled = resolve_scene(&modeled.snapshot(), None, 0.).unwrap();
    assert_eq!(object(&modeled, "leaf"), object(&first, "leaf"));
    assert_eq!(modeled.meshes["leaf"].key, first.meshes["leaf"].key);
    // Editing a material changes the frame, not the mesh's identity.
    s.execute(
        PropertyCommand::Set(SetProperty::new("leaf", "m.roughness", 0.9, 0.)).into(),
        Origin::Interface,
    )
    .unwrap();
    let edited = resolve_scene(&s.snapshot(), None, 0.).unwrap();
    assert_eq!(object(&edited, "leaf")["material"]["p"]["roughness"]["v"], 0.9);
    assert_eq!(edited.meshes, first.meshes);
    // Shared meshes still count towards one scene's vertex limit.
    let mut large = project(&s);
    let source = mesh(99_900, 0.);
    let layers = large["comps"]["C"]["layers"].as_array_mut().unwrap();
    let leaf = layers.iter().find(|l| l["id"] == "leaf").unwrap().clone();
    for i in 0..6 {
        let mut copy = leaf.clone();
        copy["id"] = json!(format!("large{i}"));
        copy["d"]["data"]["object"]["source"] = source.clone();
        layers.push(copy);
    }
    let large = DocumentStore::new_untitled(to_model(&large));
    let error = resolve_scene(&large.snapshot(), None, 0.).unwrap_err().to_string();
    assert!(error.contains("geometry budget"), "{error}");
    // A broken mesh is never shared, so the scene still reports it. (Opening
    // a project already sets such a layer aside.)
    let broken = json!({"mesh":{"positions":[0, 1]}});
    let error = pm_scene3d::service::SharedMesh::identify(&broken).unwrap_err();
    assert!(error.0.contains("xyz triples"), "{error}");
}

#[test]
fn a_group_centers_a_code_model_at_the_size_its_controls_give_it() {
    let mut s = store();
    let code = "size=1\nbox([size,1,1],{at:[size/2,0,0]})";
    apply(&mut s, json!({"operation":"add_object","id":"a","object":{"source":{"code":code},"code":{"p":{"size":8}}}}));
    apply(&mut s, json!({"operation":"add_object","id":"b","object":{
        "source":{"primitive":"box","parameters":{"width":2,"height":2,"depth":2}},"p":{"x":-1}
    }}));
    group(&mut s, &["a", "b"]);
    // The box runs from -2 to 0 and the model from 0 to 8.
    let x = in_scene(&layer(&s, "group"), "position")[0];
    assert!((x - 3.).abs() < 1e-6, "{x}");
}
