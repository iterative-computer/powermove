//! Generated test documents in the shape the app stores (`loaded.json`): a root
//! composition, layers with every transform channel, assets (the same shapes as
//! pm-render's tests).

#![allow(dead_code)]

include!("../../../../test_support/document.rs");
/// An audio layer playing `asset` from `from` for `dur` seconds.
pub fn audio(id: &str, asset: &str, from: f64, dur: f64) -> Value {
    let mut l = layer(
        id,
        "audio",
        json!({ "asset": asset, "gain": 1, "trim": 0, "fadeIn": 0, "fadeOut": 0 }),
        0.0,
        0.0,
        dur,
    );
    l["from"] = json!(from);
    l
}

/// A text layer (not drawn by the Phase 2 renderer: routed).
pub fn text(id: &str, dur: f64) -> Value {
    layer(
        id,
        "text",
        json!({ "text": "Routed", "font": "Inter", "size": 48, "color": "#FFFFFF" }),
        100.0,
        100.0,
        dur,
    )
}

/// The document as the engine loads it.
pub fn load(doc: &Value) -> pm_model::Document {
    let value = pm_model::json::parse(&doc.to_string()).unwrap();
    pm_model::Document::new(Some(value), 1)
}
