use pm_scene3d::{
    schema,
    service::{self, Evaluator, WorldEvaluator},
};
use serde_json::{Value, json};
struct Host;
impl Evaluator for Host {
    fn value(&mut self, _: &Value, _: &str, c: &Value, _: f64) -> pm_scene3d::Result<Value> {
        Ok(c["v"].clone())
    }
    fn active(&mut self, l: &Value, _: f64) -> pm_scene3d::Result<bool> {
        Ok(l["on"] != false)
    }
}
impl WorldEvaluator for Host {
    fn world(&mut self, _: &Value, _: f64) -> pm_scene3d::Result<[f64; 16]> {
        Ok(identity())
    }
    fn parent(&mut self, _: &Value, _: f64) -> pm_scene3d::Result<[f64; 16]> {
        Ok(identity())
    }
    fn opacity(&mut self, l: &Value, _: f64) -> pm_scene3d::Result<f64> {
        Ok(l["opacity"].as_f64().unwrap_or(1.))
    }
}
fn identity() -> [f64; 16] {
    let mut m = [0.; 16];
    for i in [0, 5, 10, 15] {
        m[i] = 1.;
    }
    m
}
fn model(id: &str) -> Value {
    json!({"id":id,"d":{"definition":schema::OBJECT},"on":true})
}
#[test]
fn depth_sets_respect_active_2d_barriers_and_nonzero_authored_opacity() {
    let mut faint = model("faint");
    faint["opacity"] = json!(0.0000001);
    let layers = vec![
        model("a"),
        faint,
        json!({"id":"barrier","type":"shape","on":true}),
        model("b"),
    ];
    let comp = json!({"layers":layers});
    let ids = service::depth_ids(
        &comp,
        comp["layers"].as_array().unwrap(),
        "a",
        0.,
        &mut Host,
    )
    .unwrap();
    assert_eq!(ids.into_iter().collect::<Vec<_>>(), vec!["a", "faint"]);
    let mut comp = comp;
    comp["layers"][2]["on"] = json!(false);
    let ids = service::depth_ids(
        &comp,
        comp["layers"].as_array().unwrap(),
        "a",
        0.,
        &mut Host,
    )
    .unwrap();
    assert!(ids.contains("b"));
}
#[test]
fn depth_sets_honor_solo_model_groups() {
    let mut a = model("a");
    a["group"] = json!("group");
    let layers = vec![a, model("b")];
    let comp = json!({"layers":[{"id":"group","type":"group","solo":true},layers[0],layers[1]]});
    let ids = service::depth_ids(&comp, &layers, "a", 0., &mut Host).unwrap();
    assert_eq!(ids.into_iter().collect::<Vec<_>>(), vec!["a"]);
}
#[test]
fn transparent_ordering_retains_barriers_and_stable_ties() {
    let layers = vec![
        model("far"),
        model("near"),
        json!({"id":"2d","type":"shape"}),
        model("after"),
    ];
    let mut worlds = std::collections::BTreeMap::new();
    for (id, z) in [("far", -5.), ("near", -1.), ("after", 0.)] {
        let mut m = identity();
        m[14] = z;
        worlds.insert(id.into(), m);
    }
    let ordered = service::ordered_layers(&layers, &worlds, identity()).unwrap();
    assert_eq!(
        ordered
            .iter()
            .map(|l| l["id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        vec!["near", "far", "2d", "after"]
    );
    worlds.get_mut("far").unwrap()[14] = -1.;
    let ordered = service::ordered_layers(&layers, &worlds, identity()).unwrap();
    assert_eq!(ordered[0]["id"], "far");
}

#[test]
fn normalized_and_authored_layers_resolve_the_same_without_mutating_channels() {
    let mut comp = json!({"dur": 3, "fps": 30});
    let mut layer = service::new_layer(
        &comp,
        "model",
        "Cabinet",
        schema::Role::Object,
        json!({"object":{"source":{"primitive":"box"},"material":{"p":{"roughness":0.37}}}}),
        json!({"position.y":3.5, "rotation":15., "orientation.z":4.}),
        true,
        None,
        0.,
    ).unwrap();
    layer["p"].as_object_mut().unwrap().remove("scale.x");
    comp["layers"] = json!([layer]);
    let reference = service::composition(&comp, 0., &mut Host).unwrap();
    comp["layers"][0]["d"]["_pm_normalized"] = json!(true);
    let before = comp.clone();
    let result = service::composition(&comp, 0., &mut Host).unwrap();
    assert_eq!(comp, before);
    assert_eq!(serde_json::to_vec(&result).unwrap(), serde_json::to_vec(&reference).unwrap());
    let model = &result["objects"][0];
    assert_eq!(model["p"]["sx"], schema::channel(json!(1.)));
    assert_eq!(model["p"]["rz"], schema::channel(json!(19.)));
    assert_eq!(model["material"]["p"]["roughness"], schema::channel(json!(0.37)));
    assert_eq!(schema::parse_scene(result.clone()).unwrap(), result);
    comp["layers"][0]["d"]["data"]["object"]["material"]["p"]["roughness"]["v"] = json!(2.);
    assert!(service::composition(&comp, 0., &mut Host).is_err());
}
