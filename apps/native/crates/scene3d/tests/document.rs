use pm_scene3d::{
    migration,
    operations::{self, Action},
    schema::{self, Role},
    service,
};
use serde_json::{Value, json};
fn comp() -> Value {
    json!({"id":"C","w":640,"h":360,"fps":30,"dur":10,"layers":[]})
}
fn plan(args: Value) -> pm_scene3d::Result<operations::Plan> {
    let mut n = 0;
    operations::plan(&comp(), &args, &[], &mut |p| {
        n += 1;
        format!("{p}{n}")
    })
}
#[test]
fn schema_defaults_are_idempotent() {
    let scene = schema::parse_scene(json!({})).unwrap();
    assert_eq!(schema::parse_scene(scene.clone()).unwrap(), scene);
    assert_eq!(scene["environment"]["samples"], 64);
    assert_eq!(scene["camera"]["p"]["fStop"]["v"], 0.);
}
#[test]
fn every_studio_material_field_roundtrips() {
    let p = json!({"clearcoat":1,"clearcoatRoughness":0.002,"transmission":1,"ior":2.6,"specular":0.4,"sheen":1,"iridescence":1200,"dispersion":1,"droplets":1,"anisotropy":-1,"subsurface":1000});
    let m = schema::material(json!({"p":p,"screen":"C2"})).unwrap();
    for (k, v) in p.as_object().unwrap() {
        assert_eq!(m["p"][k]["v"], *v);
    }
    assert_eq!(m["screen"], "C2");
}
#[test]
fn preserves_authored_key_metadata() {
    let p = json!({"v":0.5,"kf":[{"t":1,"v":0.7,"i":"key1","ei":[-0.2,-0.3],"eo":[0.2,0.3],"hold":true,"future":{"keep":true}}],"expr":"value"});
    assert_eq!(
        schema::validate_channel("material", "roughness", p.clone()).unwrap(),
        p
    );
}
#[test]
fn camera_keyframes_use_signed_layer_local_times() {
    let channel = |t| json!({"v":45,"kf":[{"t":t,"v":60,"i":"fov-key"}],"expr":null});
    for t in [-100000., -3.5, 100000.] {
        let p = channel(t);
        assert_eq!(
            schema::validate_channel("camera", "fov", p.clone()).unwrap(),
            p
        );
    }
    for t in [-100001., 100001.] {
        assert!(schema::validate_channel("camera", "fov", channel(t)).is_err());
    }
}
#[test]
fn rejects_graph_cycles_missing_parents_and_reserved_ids() {
    for objects in [
        json!([{"id":"a","source":{"primitive":"box"},"parent":"b"},{"id":"b","source":{"primitive":"box"},"parent":"a"}]),
        json!([{"id":"a","source":{"primitive":"box"},"parent":"missing"}]),
        json!([{"id":"camera","source":{"primitive":"box"}}]),
    ] {
        assert!(schema::parse_scene(json!({"objects":objects})).is_err());
    }
}
#[test]
fn rejects_malformed_sources() {
    for source in [
        json!({"primitive":"box","parameters":{"segments":2}}),
        json!({"lathe":[[-1,0],[1,1]]}),
        json!({"extrude":[[0,0],[1,0]],"depth":1}),
        json!({"mesh":{"positions":[0,0,0,1,0,0,0,1,0],"indices":[0,1,3]}}),
        json!({"mesh":{"positions":[0,0,0,1,0,0,0,1,0],"normals":[0,0,1]}}),
    ] {
        assert!(schema::source(&source).is_err(), "{source}");
    }
}
#[test]
fn rejects_unknowns_and_unsafe_edits() {
    for v in [
        json!({"operation":"create","__proto__":{}}),
        json!({"operation":"create","future":true}),
        json!({"operation":"add_object","object":{"source":{"primitive":"cube"}}}),
    ] {
        assert!(plan(v).is_err());
    }
}
#[test]
fn material_map_slots_replace_not_merge() {
    let l=service::new_layer(&comp(),"model","Model",Role::Object,json!({"object":{"source":{"primitive":"box"},"material":{"maps":{"color":"a","normal":"b"}}}}),json!({}),true,None,0.).unwrap();
    let mut c = comp();
    c["layers"] = json!([l]);
    let p=operations::plan(&c,&json!({"operation":"update_object","target":"model","patch":{"material":{"maps":{"roughness":"c"}}}}),&[],&mut|_|"id".into()).unwrap();
    let Action::Data { data, .. } = &p.actions[0] else {
        panic!()
    };
    assert_eq!(data["object"]["material"]["maps"], json!({"roughness":"c"}));
}
#[test]
fn enforces_mesh_budget_and_camera_planes() {
    let object =
        json!({"id":"a","source":{"primitive":"roundedBox","parameters":{"segments":128}}});
    assert!(
        schema::parse_scene(
            json!({"objects":[object.clone(),{"id":"b", "source":object["source"]}]})
        )
        .is_err()
    );
    assert!(schema::camera(json!({"p":{"near":10,"far":1}})).is_err());
}
#[test]
fn large_expanded_scene_exceeding_legacy_8mb_json_is_allowed() {
    // 6 valid inline meshes (30,000 vertices each = 180,000 < 500,000 budget)
    // with positions + normals + uvs serialize well past the legacy 8 MB cap.
    let n = 30_000usize;
    let positions: Vec<f64> = (0..n * 3).map(|i| (i % 7) as f64 * 0.1234567).collect();
    let normals: Vec<f64> = (0..n).flat_map(|_| [0.0, 1.0, 0.0]).collect();
    let uvs: Vec<f64> = (0..n * 2).map(|i| (i % 5) as f64 * 0.25).collect();
    let mesh = json!({"positions": positions, "normals": normals, "uvs": uvs});
    let objects: Vec<_> = (0..6)
        .map(|i| json!({"id": format!("mesh{i}"), "source": {"mesh": mesh}}))
        .collect();
    let input = json!({"objects": objects});
    let serialized_len = serde_json::to_vec(&input).unwrap().len();
    assert!(
        serialized_len > 8_000_000,
        "expected valid scene to exceed 8 MB, got {serialized_len}"
    );
    assert!(schema::parse_scene(input).is_ok());
}
#[test]
fn source_defaults_light_names_and_visibility() {
    for (kind, name) in [
        ("area", "Softbox"),
        ("spot", "Spotlight"),
        ("point", "Bulb"),
        ("sun", "Sun"),
    ] {
        let p = plan(json!({"operation":"add_light","light":{"type":kind}})).unwrap();
        let Action::Add { name: actual, .. } = &p.actions[0] else {
            panic!()
        };
        assert_eq!(actual, name);
    }
    assert!(plan(json!({"operation":"create","object":{"source":{"primitive":"box"},"p":{"visible":{"v":true,"kf":[{"t":0,"v":false}]}}}})).is_err());
}
#[test]
fn topology_is_parent_first() {
    let p=plan(json!({"operation":"create","scene":{"objects":[{"id":"child","parent":"root","source":{"primitive":"sphere"}},{"id":"root","source":{"primitive":"box"}}]}})).unwrap();
    let Action::Add {
        id: root,
        parent: None,
        ..
    } = &p.actions[0]
    else {
        panic!()
    };
    let Action::Add {
        parent: Some(p), ..
    } = &p.actions[1]
    else {
        panic!()
    };
    assert_eq!(p, root);
}
#[test]
fn layer_data_separates_native_transform() {
    for role in [Role::Object, Role::Light, Role::Camera] {
        let data = match role {
            Role::Object => json!({"object":{"source":{"primitive":"box"}}}),
            Role::Light => json!({"light":{}}),
            Role::Camera => json!({"camera":{}}),
        };
        let d = schema::layer_data(role, data).unwrap();
        assert!(d[role.key()].get("id").is_none());
        if role != Role::Object {
            assert!(d[role.key()]["p"].get("x").is_none());
        }
        assert_eq!(schema::layer_data(role, d.clone()).unwrap(), d);
    }
}
#[test]
fn assembly_refuses_animated_fallback() {
    let mut c = comp();
    let mut l = service::new_layer(
        &c,
        "m",
        "Model",
        Role::Object,
        json!({"object":{"source":{"primitive":"box"}}}),
        json!({}),
        true,
        None,
        0.,
    )
    .unwrap();
    l["p"]["position.x"]["expr"] = json!("time");
    c["layers"] = json!([l]);
    assert!(service::composition(&c, 1., &mut service::StaticEvaluator).is_err());
}
#[test]
fn static_assembly_keeps_new_fields_and_default_light() {
    let mut c = comp();
    let l=service::new_layer(&c,"m","Model",Role::Object,json!({"object":{"source":{"primitive":"roundedBox"},"material":{"screen":"C2","p":{"transmission":1}}}}),json!({}),true,None,0.).unwrap();
    c["layers"] = json!([l]);
    let s = service::composition(&c, 1., &mut service::StaticEvaluator).unwrap();
    assert_eq!(s["objects"][0]["material"]["screen"], "C2");
    assert_eq!(s["objects"][0]["material"]["p"]["transmission"]["v"], 1);
    assert_eq!(s["lights"][0]["type"], "sun");
}
#[test]
fn world_lighting_does_not_add_an_implicit_sun() {
    for mode in ["hdri", "sky", "none"] {
        let mut c = comp();
        let world = service::new_layer(
            &c, "world", "World", Role::Object,
            json!({"object":{"source":{"primitive":"box"},"world":{"mode":mode,"source":"studio-map"}}}),
            json!({}), true, None, 0.,
        ).unwrap();
        c["layers"] = json!([world]);
        let scene = service::composition(&c, 1., &mut service::StaticEvaluator).unwrap();
        assert_eq!(scene["lights"].as_array().unwrap().len(), usize::from(mode == "none"), "{mode}");
        // A hidden or out-of-range World must not change legacy lighting.
        c["layers"][0]["on"] = json!(false);
        let scene = service::composition(&c, 1., &mut service::StaticEvaluator).unwrap();
        assert_eq!(scene["lights"][0]["type"], "sun");
    }
}
#[test]
fn legacy_container_archive_and_outer_intent_survive() {
    let mut c = comp();
    let old = json!({"id":"old","name":"Old","type":"extension","from":2,"dur":5,"p":{"position.x":{"v":14,"kf":[],"expr":null}},"fx":[{"id":"fx"}],"masks":[],"lock":true,"future":{"keep":true},"d":{"definition":schema::SCENE,"data":{"scene":{"objects":[{"id":"a","source":{"primitive":"box"}}]}}}});
    c["layers"] = json!([old.clone()]);
    let r = migration::upgrade_project(&mut c).unwrap();
    assert_eq!(r.upgraded, 1);
    assert!(r.issues.is_empty());
    assert_eq!(c["layers"][0]["id"], "old");
    assert_eq!(c["layers"][0]["type"], "group");
    assert_eq!(c["layers"][0]["native3dArchive"]["source"], old);
    let saved = c.clone();
    assert_eq!(migration::upgrade_project(&mut c).unwrap().upgraded, 0);
    assert_eq!(c, saved);
}
#[test]
fn legacy_failure_is_visible_and_lossless() {
    let mut c = comp();
    let old = json!({"id":"old","dur":100,"d":{"definition":"powermove.3d.obj-model","params":{"autoRotate":{"v":true}},"data":{"assetId":"source"}}});
    c["layers"] = json!([old.clone()]);
    let r = migration::upgrade_project(&mut c).unwrap();
    assert_eq!(r.issues.len(), 1);
    assert_eq!(c["layers"][0]["d"]["data"], old["d"]["data"]);
    assert!(c["layers"][0]["native3dUpgradeIssue"].is_string());
}
#[test]
fn every_material_preset_is_valid() {
    let presets = service::presets();
    assert_eq!(presets.as_array().unwrap().len(), 11);
    for p in presets.as_array().unwrap() {
        schema::material(json!({"p":p["p"]})).unwrap();
    }
}

#[test]
fn standalone_upgrade_archives_original_three_d_flag() {
    let data = pm_scene3d::schema::layer_data(
        pm_scene3d::schema::Role::Object,
        json!({"object":{"source":{"primitive":"box"}}}),
    )
    .unwrap();
    let original = json!({"id":"object","type":"extension","threeD":false,"d":{"definition":"powermove.3d.object","data":data}});
    let mut project = json!({"layers":[original.clone()]});
    pm_scene3d::migration::upgrade_project(&mut project).unwrap();
    assert_eq!(project["layers"][0]["threeD"], true);
    assert_eq!(project["layers"][0]["native3dArchive"]["source"], original);
}

#[test]
fn scatter_keeps_hidden_prototype_resources_without_making_them_visible() {
    let mut c = comp();
    let source = service::new_layer(
        &c,
        "source",
        "Source",
        Role::Object,
        json!({"object":{"source":{"nature":"grass","seed":41}}}),
        json!({}),
        false,
        None,
        0.,
    )
    .unwrap();
    let surface = service::new_layer(
        &c,
        "surface",
        "Surface",
        Role::Object,
        json!({"object":{"source":{"primitive":"plane"}}}),
        json!({}),
        false,
        None,
        0.,
    )
    .unwrap();
    let scatter = service::new_layer(&c, "scatter", "Scatter", Role::Object,
        json!({"object":{"source":{"primitive":"plane"},"scatter":{"model":"source","surface":"surface"}}}), json!({}), true, None, 0.).unwrap();
    c["layers"] = json!([source, surface, scatter]);
    let scene = service::composition(&c, 1., &mut service::StaticEvaluator).unwrap();
    let objects = scene["objects"].as_array().unwrap();
    assert_eq!(objects.len(), 3);
    assert_eq!(
        objects.iter().find(|o| o["id"] == "source").unwrap()["p"]["visible"]["v"],
        false
    );
    assert_eq!(
        objects.iter().find(|o| o["id"] == "surface").unwrap()["p"]["visible"]["v"],
        false
    );
    let expired = service::composition(&c, 11., &mut service::StaticEvaluator).unwrap();
    assert!(expired["objects"].as_array().unwrap().is_empty());
    assert_eq!(
        c["layers"][0]["on"], false,
        "evaluation cannot edit authored visibility"
    );
}

#[test]
fn resolve_scene_applies_camera_rotation_on_top_of_point_of_interest() {
    use pm_scene3d::service::{Evaluator, WorldEvaluator};

    struct IdentityWorld;
    impl Evaluator for IdentityWorld {
        fn active(&mut self, l: &Value, time: f64) -> pm_scene3d::Result<bool> {
            service::StaticEvaluator.active(l, time)
        }
        fn value(
            &mut self,
            l: &Value,
            path: &str,
            c: &Value,
            time: f64,
        ) -> pm_scene3d::Result<Value> {
            service::StaticEvaluator.value(l, path, c, time)
        }
    }
    impl WorldEvaluator for IdentityWorld {
        fn world(&mut self, l: &Value, _: f64) -> pm_scene3d::Result<[f64; 16]> {
            let x = l["p"]["position.x"]["v"].as_f64().unwrap_or(0.);
            let y = l["p"]["position.y"]["v"].as_f64().unwrap_or(0.);
            let z = l["p"]["position.z"]["v"].as_f64().unwrap_or(0.);
            Ok([1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., x, y, z, 1.])
        }
        fn parent(&mut self, _: &Value, _: f64) -> pm_scene3d::Result<[f64; 16]> {
            Ok([1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.])
        }
        fn opacity(&mut self, _: &Value, _: f64) -> pm_scene3d::Result<f64> {
            Ok(1.)
        }
    }

    let mut c = comp();
    let cam = service::new_layer(
        &c,
        "cam",
        "Camera",
        Role::Camera,
        json!({"camera":{"autoOrient":"target","p":{"targetX":0,"targetY":0,"targetZ":0}}}),
        json!({"position.x":0,"position.y":0,"position.z":6,"rotation.x":15,"rotation.y":-20,"rotation":10}),
        true,
        None,
        0.,
    )
    .unwrap();
    c["layers"] = json!([cam]);
    let resolved = service::resolve(&c, 0., &mut IdentityWorld).unwrap();
    let target = resolved.targets["cam"];
    let up = resolved.camera_up.unwrap();
    assert!(target[0].abs() > 1.0 && target[1].abs() > 1.0, "target={target:?}");
    assert!(up[0].abs() > 0.1, "up={up:?}");
}
fn plan_on(comp: &Value, args: Value) -> pm_scene3d::Result<operations::Plan> {
    operations::plan(comp, &args, &[], &mut |p| p.to_owned())
}
/// An update's settings under the layer's own name, as an add takes them, used
/// to be dropped while the update answered as if it had been made.
#[test]
fn an_update_applies_its_settings_or_says_why_not() {
    let mut c = comp();
    c["layers"] = json!([
        {"id":"cam","type":"camera","on":true,"p":{},"d":{"definition":schema::CAMERA,"data":{"camera":{},"environment":{}}}},
        {"id":"key","type":"light","on":true,"p":{},"d":{"definition":schema::LIGHT,"data":{"light":{"type":"area"}}}}]);
    for (l, role) in c["layers"].as_array().unwrap().iter().zip([Role::Camera, Role::Light]) {
        assert_eq!(schema::role(l), Some(role), "the fixture is a 3D layer: {l}");
    }
    let wrote = |args: Value| {
        plan_on(&c, args).unwrap().actions.iter().filter_map(|a| match a {
            Action::Channel { id, path, value } => Some((id.clone(), path.clone(), value.clone())),
            _ => None,
        }).collect::<Vec<_>>()
    };
    let fov = vec![("cam".to_owned(), "camera.fov".to_owned(), json!(24))];
    assert_eq!(wrote(json!({"operation":"set_camera","target":"cam","patch":{"p":{"fov":24}}})), fov);
    assert_eq!(wrote(json!({"operation":"set_camera","target":"cam","camera":{"p":{"fov":24}}})), fov);
    assert_eq!(
        wrote(json!({"operation":"update_light","target":"key","light":{"p":{"intensity":3}}})),
        [("key".to_owned(), "light.intensity".to_owned(), json!(3))]
    );
    for (args, why) in [
        (json!({"operation":"set_camera","target":"cam"}), "without settings"),
        (json!({"operation":"set_camera","target":"cam","light":{"p":{}}}), "doesn't take light"),
        (json!({"operation":"set_environment","target":"cam","camera":{"p":{}}}), "doesn't take camera"),
        (json!({"operation":"update_light","target":"key","light":{"p":{}},"patch":{"p":{}}}), "once"),
    ] {
        let error = plan_on(&c, args.clone()).err().expect("refused").to_string();
        assert!(error.contains(why), "{args}: {error}");
    }
    // Added with `patch`, a light has what it says too.
    let added = plan(json!({"operation":"add_light","patch":{"type":"area","p":{"intensity":3}}})).unwrap();
    let Action::Add { data, .. } = &added.actions[0] else { panic!("{added:?}") };
    assert_eq!(data["light"]["type"], "area");
}
