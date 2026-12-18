//! Generated test documents in the shape the app stores (`loaded.json`):
//! a root composition, layers with every transform channel, assets.

#![allow(dead_code)]

include!("../../../../test_support/document.rs");
/// A 3D object layer with a primitive (`parseLayer3DData` shape).
pub fn object3d(
    id: &str,
    primitive: &str,
    parameters: Value,
    color: &str,
    w: u32,
    h: u32,
    dur: f64,
) -> Value {
    let mut l = layer(
        id,
        "extension",
        json!({
            "definition": "powermove.3d.object", "version": 1, "w": w, "h": h, "params": {},
            "data": { "object": {
                "source": { "primitive": primitive, "parameters": parameters },
                "material": { "p": {
                    "color": ch(json!(color)), "roughness": ch(json!(0.4)), "metalness": ch(json!(0.1)),
                    "emissive": ch(json!("#000000")), "emissiveIntensity": ch(json!(1)), "opacity": ch(json!(1))
                }, "maps": {}, "doubleSided": true },
                "useSourceMaterials": false, "slots": [], "castShadow": true, "receiveShadow": true
            } }
        }),
        0.0,
        0.0,
        dur,
    );
    l["threeD"] = json!(true);
    for k in ["scale.x", "scale.y", "scale.z"] {
        set(&mut l, k, json!(100));
    }
    l
}

/// A sun light layer at `position`.
pub fn sun(id: &str, position: [f64; 3], cast: bool, dur: f64) -> Value {
    let mut l = layer(
        id,
        "extension",
        json!({
            "definition": "powermove.3d.light", "version": 1, "w": 0, "h": 0, "params": {},
            "data": { "light": { "type": "sun", "castShadow": cast, "p": {
                "targetX": ch(json!(0)), "targetY": ch(json!(0)), "targetZ": ch(json!(0)),
                "color": ch(json!("#FFFFFF")), "intensity": ch(json!(3)), "distance": ch(json!(0)),
                "decay": ch(json!(2)), "angle": ch(json!(45)), "penumbra": ch(json!(0.4)),
                "width": ch(json!(1)), "height": ch(json!(1))
            } } }
        }),
        position[0],
        position[1],
        dur,
    );
    l["threeD"] = json!(true);
    set(&mut l, "position.z", json!(position[2]));
    l
}

/// A camera layer at `position` aimed at the origin; `shadows` for the environment.
pub fn camera(id: &str, position: [f64; 3], shadows: bool, dur: f64) -> Value {
    let mut l = layer(
        id,
        "extension",
        json!({
            "definition": "powermove.3d.camera", "version": 1, "w": 0, "h": 0, "params": {},
            "data": {
                "camera": { "projection": "perspective", "p": {
                    "targetX": ch(json!(0)), "targetY": ch(json!(0)), "targetZ": ch(json!(0)),
                    "fov": ch(json!(45)), "zoom": ch(json!(1)), "near": ch(json!(0.01)), "far": ch(json!(1000))
                } },
                "environment": { "p": {
                    "ambient": ch(json!(0.5)), "ambientColor": ch(json!("#FFFFFF")), "exposure": ch(json!(1))
                }, "background": null, "shadows": shadows }
            }
        }),
        position[0],
        position[1],
        dur,
    );
    l["threeD"] = json!(true);
    set(&mut l, "position.z", json!(position[2]));
    l
}

/// The document as the renderer loads it.
pub fn load(doc: &Value) -> pm_model::Document {
    let value = pm_model::json::parse(&doc.to_string()).unwrap();
    pm_model::Document::new(Some(value), 1)
}
