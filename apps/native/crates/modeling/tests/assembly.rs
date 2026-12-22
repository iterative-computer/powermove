use pm_modeling::evaluate;
use serde_json::{Value, json};

fn bottle(height: f64) -> Value {
    json!({"parts":[
        {"id":"cap","on":"body","solid":{"shape":{"kind":"cylinder","radius":0.23,"height":0.24}}},
        {"id":"body","floor":true,"solid":{"shape":{"kind":"revolve","profile":[[0.43,0.0],[0.48,0.05],[0.48,1.1],[0.22,1.36],[0.2,height]]},"smooth":40}}
    ],"pairs":[["body","cap"]],"preview":"quad","bake":true,"section":0.5,"strict":true})
}

#[test]
fn reflow_and_inspect_in_y_up_coordinates() {
    for height in [1.52, 1.976] {
        let out = evaluate(&bottle(height)).unwrap();
        assert!(out.preview.unwrap().starts_with(b"\x89PNG"));
        let r = &out.value["report"];
        assert_eq!(r["parts"][0]["id"], "body");
        assert_eq!(r["parts"][0]["section"]["loops"], 1);
        assert_eq!(r["contacts"][0]["kind"], "CONTACT");
        assert_eq!(r["clearances"][0]["distance"], 0.);
        assert!((r["parts"][1]["min"][1].as_f64().unwrap() - height).abs() < 1e-8);
        let mesh = &out.value["sources"][0]["mesh"];
        assert_eq!(
            mesh["positions"].as_array().unwrap().len(),
            mesh["normals"].as_array().unwrap().len()
        );
    }
}

#[test]
fn machined_plate_with_uv_seams_and_a_through_bore() {
    let out = evaluate(&json!({"parts":[{"id":"plate","solid":{
        "shape":{"kind":"box","size":[4,1,3]},"unwrap":true,
        "ops":[{"op":"bevel","edges":"vertical","width":0.15,"segments":3},
            {"op":"boolean","mode":"cut","tool":{"kind":"cylinder","radius":0.3,"height":2}}]
    }}],"section":0.0,"bake":true}))
    .unwrap();
    let r = &out.value["report"]["parts"][0];
    assert_eq!(r["genus"], 1);
    assert_eq!(r["section"]["loops"], 2);
    assert_eq!(r["min"], json!([-2., -0.5, -1.5]));
    let m = &out.value["sources"][0]["mesh"];
    assert_eq!(
        m["uvs"].as_array().unwrap().len() * 3,
        m["positions"].as_array().unwrap().len() * 2
    );
}

#[test]
fn bad_inputs_and_collisions_fail_before_baking() {
    for bad in [
        json!({"on":"body"}),
        json!({"on":"missing"}),
        json!({"id":"body"}),
        json!({"on":null,"at":[0,0.7,0]}),
        json!({"on":null,"floor":true,"at":[0,0.7,0]}),
        json!({"solid":{"shape":{"kind":"box","size":[1,0,2]}}}),
        json!({"solid":{"shape":{"kind":"load","path":"x"}}}),
        json!({"solid":{"shape":{"kind":"tube","radius":1,"path":[]}}}),
    ] {
        let mut v = bottle(1.5);
        if bad == json!({"on":"body"}) {
            v["parts"][1]["on"] = json!("cap");
            v["parts"][1]["floor"] = json!(false);
        } else {
            for (k, val) in bad.as_object().unwrap() {
                v["parts"][0][k] = val.clone();
            }
        }
        assert!(evaluate(&v).is_err(), "{bad}");
    }
}

#[test]
fn profiles_patterns_and_modifiers_produce_valid_meshes() {
    let square = json!([[-1, -1], [1, -1], [1, 1], [-1, 1]]);
    let path = json!([[0, 0, 0], [0, 3, 0]]);
    let cube = json!({"kind":"box","size":[1,1,1]});
    let cases = [
        json!({"shape":{"kind":"loft","sections":[[0,square],[1,square]]}}),
        json!({"shape":{"kind":"sweep","path":path,"profile":square}}),
        json!({"shape":{"kind":"tube","radius":0.2,"path":path}}),
        json!({"shape":{"kind":"sphere","radius":1,"segments":12},"ops":[{"op":"simplify","ratio":0.8}]}),
        json!({"shape":cube,"ops":[{"op":"inset","faces":"top","amount":0.1}]}),
        json!({"shape":cube,"ops":[{"op":"extrude","faces":"top","distance":0.2}]}),
        json!({"shape":cube,"ops":[{"op":"shell","openTop":true,"thickness":0.1}]}),
        json!({"shape":cube,"ops":[{"op":"subdivide"}]}),
        json!({"shape":cube,"ops":[{"op":"radial","radius":3,"count":6}]}),
        json!({"shape":cube,"ops":[{"op":"array","step":[2,0,0],"count":5}]}),
    ];
    for solid in cases {
        let input = json!({"parts":[{"id":"part","solid":solid}],"bake":true,"features":true});
        let r = evaluate(&input).unwrap_or_else(|e| panic!("{solid}: {e}"));
        let facts = &r.value["report"]["parts"][0];
        assert_eq!(facts["watertight"], true);
        assert!(facts["features"]["planes"].is_number());
        let m = &r.value["sources"][0]["mesh"];
        let vertices = m["positions"].as_array().unwrap().len() / 3;
        let indices = m["indices"].as_array().unwrap();
        assert_eq!(
            indices.len(),
            facts["triangles"].as_u64().unwrap() as usize * 3
        );
        assert!(
            indices
                .iter()
                .all(|v| (v.as_u64().unwrap() as usize) < vertices)
        );
    }
}

#[test]
fn a_part_has_no_clearance_to_itself() {
    let mut request = bottle(1.52);
    request["pairs"] = json!([["body", "body"]]);
    let error = evaluate(&request).err().unwrap();
    assert!(error.contains("two different parts"), "{error}");
}
