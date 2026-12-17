use pm_modeling::evaluate;
use serde_json::{Value, json};

fn cube() -> Value {
    json!({"kind":"box","size":[2,2,2]})
}
fn one(shape: Value, ops: Value) -> Result<Value, String> {
    let r = evaluate(
        &json!({"parts":[{"id":"test","solid":{"shape":shape,"ops":ops}}],"features":true,"section":0.13,"bake":true}),
    )?;
    Ok(r.value["report"]["parts"][0].clone())
}
fn close(v: &Value, expected: f64) {
    assert!(
        (v.as_f64().unwrap() - expected).abs() < 1e-6,
        "{v} vs {expected}"
    )
}
#[test]
fn coplanar_csg_keeps_only_boundary_faces() {
    for (mode, volume) in [("cut", 4.), ("union", 12.), ("intersect", 4.)] {
        let r = one(
            cube(),
            json!([{"op":"boolean","mode":mode,"tool":cube(),"at":[1,0,0]}]),
        )
        .unwrap_or_else(|e| panic!("{mode}: {e}"));
        close(&r["volume"], volume);
        close(&r["section"]["area"], volume / 2.);
        assert_eq!(r["genus"], 0);
    }
}
#[test]
fn rotated_cutter_and_enclosed_cavity() {
    for rotation in [[0, 0, 0], [12, 23, 41]] {
        let r=one(cube(),json!([{"op":"boolean","mode":"cut","tool":{"kind":"box","size":[1,1,1]},"rotation":rotation}])).unwrap();
        close(&r["volume"], 7.);
        assert_eq!(r["section"]["loops"], 2);
    }
}
#[test]
fn distinguishes_overlap_touch_gap_and_containment() {
    for (x, size, kind) in [
        (0., 1., "INTERSECTING"),
        (0., 2., "INTERSECTING"),
        (1.99, 2., "INTERSECTING"),
        (2., 2., "CONTACT"),
        (2.0005, 2., "NEAR_GAP"),
        (3., 2., ""),
    ] {
        let r=evaluate(&json!({"parts":[{"id":"a","solid":{"shape":cube()}},{"id":"b","at":[x,0,0],"solid":{"shape":{"kind":"box","size":[size,size,size]}}}],"pairs":[["a","b"]]})).unwrap();
        let r = &r.value["report"];
        assert_eq!(
            r["contacts"][0]["kind"].as_str().unwrap_or_default(),
            kind,
            "{x} / {size}"
        );
        if x >= 2. {
            close(&r["clearances"][0]["distance"], x - 2.)
        }
    }
}
#[test]
fn sheet_measurements_and_features() {
    let r = one(cube(), json!([])).unwrap();
    close(&r["section"]["area"], 4.);
    close(&r["section"]["perimeter"], 8.);
    assert_eq!(r["features"]["planes"], 6);
    close(&r["features"]["wallThickness"]["min"], 2.);
    let c = one(
        json!({"kind":"cylinder","radius":1.25,"height":3}),
        json!([]),
    )
    .unwrap();
    close(&c["features"]["cylinders"][0]["radius"], 1.25);
    close(&c["features"]["cylinders"][0]["height"], 3.);
}
#[test]
fn rounded_parts_and_invalid_patterns() {
    for edges in ["all", "vertical", "horizontal", "top_rim", "bottom_rim"] {
        let r = one(
            cube(),
            json!([{"op":"bevel","edges":edges,"width":0.2,"segments":4}]),
        )
        .unwrap();
        assert!(r["volume"].as_f64().unwrap() < 8.);
    }
    let r = one(
        json!({"kind":"cylinder","radius":1,"height":2,"segments":16}),
        json!([{"op":"bevel","edges":"top_rim","width":0.1,"segments":3}]),
    )
    .unwrap();
    assert!(r["volume"].as_f64().unwrap() < 6.13);
    assert!(one(cube(), json!([{"op":"array","count":2,"step":[1,0,0]}])).is_err());
    assert!(one(cube(), json!([{"op":"shell","thickness":2}])).is_err());
}
#[test]
fn hollow_revolution_and_curved_tube() {
    let r = one(
        json!({"kind":"revolve","profile":[[1,-1],[1,1],[0.8,1],[0.8,-1],[1,-1]]}),
        json!([]),
    )
    .unwrap();
    assert_eq!(r["genus"], 1);
    assert_eq!(r["section"]["loops"], 2);
    let r = one(
        json!({"kind":"tube","path":[[0,0,0],[1,0,0],[1.5,0.5,0],[1.5,1,0]],"radius":0.1}),
        json!([]),
    )
    .unwrap();
    assert_eq!(r["genus"], 0);
}

#[test]
fn small_controls_and_speaker_are_repeatable() {
    let parts = json!({"parts":[
        {"id":"dial","solid":{"shape":{"kind":"box","size":[0.013,0.115,0.012]},
        "ops":[{"op":"radial","count":100,"radius":0.436}]}},
        {"id":"grille","at":[3,0,0],"solid":{"shape":{"kind":"box","size":[2,0.062,0.101]},
        "ops":[{"op":"bevel","edges":"all","width":0.022,"segments":4},
               {"op":"array","count":12,"step":[0,0.105,0]}]}}
    ],"bake":true,"strict":true,"preview":"front"});
    let a = evaluate(&parts).unwrap();
    let b = evaluate(&parts).unwrap();
    assert_eq!(a.preview, b.preview);
    assert_eq!(a.value, b.value);
    assert_eq!(a.value["report"]["parts"][0]["triangles"], 1200);
}

#[test]
fn bevelled_support_is_in_contact_and_baked_in_local_space() {
    let r=evaluate(&json!({"parts":[
 {"id":"body","floor":true,"solid":{"shape":{"kind":"box","size":[1,1.5,1]},"ops":[{"op":"bevel","width":0.1,"edges":"vertical"}]}},
 {"id":"cap","on":"body","solid":{"shape":{"kind":"cylinder","radius":0.23,"height":0.24}}}
 ],"bake":true,"strict":true,"pairs":[["body","cap"]]})).unwrap().value;
    close(&r["report"]["parts"][1]["position"][1], 1.62);
    close(&r["report"]["clearances"][0]["distance"], 0.);
    close(&r["sources"][1]["mesh"]["positions"][1], -0.12);
}

#[test]
fn high_detail_tube_and_hollow_sphere() {
    let tube = one(
        json!({"kind":"tube","path":[[0,0,0],[0,2,0]],"radius":1,"segments":96}),
        json!([]),
    )
    .unwrap();
    assert_eq!(tube["section"]["loops"], 1);
    let sphere = one(
        json!({"kind":"sphere","radius":1,"segments":16}),
        json!([{"op":"shell","thickness":0.1,"openTop":true}]),
    )
    .unwrap();
    assert_eq!(sphere["section"]["loops"], 2);
}

#[test]
fn rejects_over_budget_and_degenerate_inputs() {
    for ops in [
        json!([{"op":"array","step":[3,0,0],"count":128},{"op":"array","step":[0,3,0],"count":128}]),
        json!([{"op":"bevel","width":0.1,"edges":"all","segments":0}]),
        json!([{"op":"boolean","mode":"cut","tool":cube()}]),
        json!([{"op":"boolean","mode":"intersect","tool":cube(),"at":[4,0,0]}]),
        json!([{"op":"simplify","ratio":0}]),
    ] {
        assert!(one(cube(), ops.clone()).is_err(), "{ops}")
    }
    assert!(
        one(
            json!({"kind":"sweep","profile":[[0,0],[1,0],[0,1]],"path":[[0,0,0],[0,1,0],[0,0,0]]}),
            json!([])
        )
        .is_err()
    );
}
