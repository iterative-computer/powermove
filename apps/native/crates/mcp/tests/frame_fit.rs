//! An agent places a picture in the frame through `pm.layers.set({ fit })`,
//! the same kernel command as Layer ▸ Transform (w267): a 720×1280 clip in a
//! 1920×1080 composition is 607.5×1080 fitted and 1920×3413 filled, centred,
//! each one undo step.
use pm_kernel::{MediaCommand, Origin};
use pm_mcp::{Automation, McpSession};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

fn ok(v: Value) -> Value {
    assert_eq!(v["isError"], false, "{v}");
    serde_json::from_str(v["content"][0]["text"].as_str().unwrap()).unwrap()
}

#[test]
fn a_script_fits_and_fills_a_vertical_clip_in_one_step_each() {
    let root = std::env::temp_dir().join(pm_kernel::new_id("mcp-frame-fit"));
    let mut host = Automation::new(root.clone(), root.join("exports")).unwrap();
    let id: String = host
        .create_project(&json!({"name":"Fit","width":1920,"height":1080,"duration":10}))
        .unwrap()["projectId"]
        .as_str()
        .unwrap()
        .into();
    let r = host.revision(&id).unwrap();
    host.apply_commands(
        &id,
        vec![MediaCommand::AddAsset{asset_id:"a".into(),asset:pm_model::json::parse(r#"{"id":"a","name":"Phone","kind":"video","dur":10,"w":720,"h":1280,"persisted":true,"sourcePath":"/synthetic/phone.mp4"}"#).unwrap()}.into()],
        "Fit fixture",
        Origin::Mcp,
        r,
        1,
    )
    .unwrap();
    let host = Arc::new(Mutex::new(host));
    let mut s = McpSession::new(host.clone());
    ok(s.call("start_session", json!({"prompt":"Fit"})));
    ok(s.call(
        "apply_commands",
        json!({"commands":[
        {"type":"add_layer","id":"clip","layerType":"video","name":"Phone","from":0,"duration":10,
         "content":{"asset":"a","trim":0,"speed":1,"w":720,"h":1280,"fit":"cover"},
         "properties":{"position.x":1036,"position.y":747}}]}),
    ));
    let out = ok(s.call(
        "run_script",
        json!({"script": "const clip = pm.ids.layer(\"clip\");\n\
            const scale = async () => { const [l] = await pm.layers.get([clip]); return Object.fromEntries(l.properties.map((p) => [p.path, p.value])); };\n\
            await pm.layers.set(clip, { fit: \"frame\" });\n\
            const fitted = await scale();\n\
            await pm.layers.set([clip], { fit: \"fill\", name: \"Filled\" });\n\
            const filled = await scale();\n\
            let refused = \"\";\n\
            try { await pm.layers.set(clip, { fit: \"stretch\" as never }); } catch (e) { refused = String(e); }\n\
            return { fitted, filled, refused } as unknown as Json;"}),
    ));
    assert_eq!(out["ok"], true, "{out}");
    let v = &out["value"];
    let n = |p: &Value, k: &str| {
        p[k].as_f64().unwrap_or_else(|| panic!("{k} in {p}"))
    };
    for (key, scale) in [("fitted", 84.375), ("filled", 100. * 1920. / 720.)] {
        let p = &v[key];
        assert!((n(p, "scale.x") - scale).abs() < 1e-3, "{key}: {p}");
        assert!((n(p, "scale.y") - scale).abs() < 1e-3, "{key}: {p}");
        assert_eq!((n(p, "position.x"), n(p, "position.y")), (960., 540.), "{key}");
    }
    assert!(v["refused"].as_str().unwrap().contains("fit is"), "{v}");
    ok(s.call("finish_session", json!({"commit":true})));
    let document = host.lock().unwrap().read_document(&id).unwrap();
    let clip = &document["layers"][0];
    assert_eq!(clip["name"], "Filled");
    let _ = std::fs::remove_dir_all(&root);
}
