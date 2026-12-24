//! A text layer's outline (`stroke`, `strokeColor`) through run_script: set
//! as it is added, changed, by property path and keyed. Text without one is
//! saved without the members.
use pm_mcp::{Automation, McpSession};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

#[test]
fn text_outlines_are_written_through_scripts() {
    let root = std::env::temp_dir().join(pm_kernel::new_id("mcp-text-outline"));
    let mut host = Automation::new(root.clone(), root.join("exports")).unwrap();
    let project = json!({"name": "Synthetic text", "duration": 10});
    let id = host.create_project(&project).unwrap()["projectId"]
        .as_str()
        .unwrap()
        .to_owned();
    let host = Arc::new(Mutex::new(host));
    let mut s = McpSession::new(host.clone());
    s.call("start_session", json!({"prompt": "Synthetic text"}));
    let mut run = |body: &str| -> Value {
        let reply = s.call("run_script", json!({"script": body}));
        serde_json::from_str(reply["content"][0]["text"].as_str().unwrap()).unwrap_or(reply)
    };
    let out = run(r##"
        const added = await pm.text.add("Added", { size: 90, stroke: 8, strokeColor: "#FF0000" });
        const plain = await pm.text.add("Plain");
        const later = await pm.text.add("Later");
        await pm.text.set(later, { stroke: 4, color: "#FFFFFF00" });
        const path = await pm.text.add("Path");
        await pm.properties.set(path, "c.stroke", 6);
        await pm.properties.set(path, "c.strokeColor", "#00FF00");
        const keyed = await pm.text.add("Keyed");
        await pm.keyframes.set(keyed, "c.stroke", [{ time: 0, value: 0 }, { time: 1, value: 12 }]);
        return { added, plain, later, path, keyed };
    "##);
    assert_eq!(out["ok"], true, "{out}");
    let doc = host.lock().unwrap().read_document(&id).unwrap();
    let content = |name: &str| {
        let layer = doc["layers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|l| l["id"] == out["value"][name])
            .unwrap();
        assert_eq!(layer["type"], "text", "{name}: {layer}");
        layer["d"].clone()
    };
    // A member's value, held as a plain value or as a channel.
    let value = |v: Value| if v["v"].is_null() { v } else { v["v"].clone() };
    let of = |name: &str| {
        let d = content(name);
        (value(d["stroke"].clone()), value(d["strokeColor"].clone()))
    };
    assert_eq!(of("added"), (json!(8), json!("#FF0000")));
    assert_eq!(of("path"), (json!(6), json!("#00FF00")));
    assert_eq!(of("later").0, json!(4));
    assert_eq!(value(content("later")["color"].clone()), json!("#FFFFFF00"));
    let keyed = content("keyed")["stroke"].clone();
    assert_eq!(keyed["kf"].as_array().map(Vec::len), Some(2), "{keyed}");
    let plain = content("plain");
    assert!(
        plain.get("stroke").is_none() && plain.get("strokeColor").is_none(),
        "{plain}"
    );

    // The width goes by the name shapes use, and a wrong one says so.
    let refused = run(r#"return await pm.text.add("Wrong", { strokeWidth: 3 } as any);"#);
    assert!(refused.to_string().contains("stroke"), "{refused}");
    assert_ne!(refused["ok"], true, "{refused}");
    let _ = std::fs::remove_dir_all(&root);
}
