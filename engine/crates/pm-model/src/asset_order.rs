//! The order a file lists `assets` in, which people see and sorted object
//! members would lose. `nativeAssetOrder` maps an asset id to a sequence
//! number; a list already in key order has no such member.

use std::borrow::Borrow;

use crate::json::{JsString, Map, Value, member_order};

pub const FIELD: &str = "nativeAssetOrder";

/// The stored project's member from the keys a file listed, if they need one.
pub fn adopt(project: &mut Value, keys: Option<Vec<JsString>>) {
    let Some(map) = project.as_object_mut() else {
        return;
    };
    map.remove(FIELD);
    let Some(keys) = keys else { return };
    if keys.is_sorted() {
        return;
    }
    let mut order = Map::new();
    for (index, key) in keys.into_iter().enumerate() {
        order.insert(key, Value::from(index as f64));
    }
    map.insert(FIELD, Value::Object(order));
}

/// [`adopt`] for an envelope or bare project parsed from `text`.
pub fn adopt_text(document: &mut Value, text: &str) {
    let bytes = text.as_bytes();
    let keys = member_order(bytes, &["proj", "assets"]);
    match document.as_object_mut().and_then(|d| d.get_mut("proj")) {
        Some(project) if project.is_truthy() => adopt(project, keys),
        _ => adopt(document, member_order(bytes, &["assets"])),
    }
}

/// Unnumbered ids first in key order, then numbered ids by number.
pub fn arrange<K: Borrow<JsString>>(
    keys: Vec<K>,
    sequence: &dyn Fn(&JsString) -> Option<f64>,
) -> Vec<K> {
    let mut keys: Vec<_> = keys
        .into_iter()
        .map(|id| (sequence(id.borrow()), id))
        .collect();
    keys.sort_by(|(a, x), (b, y)| {
        a.is_some()
            .cmp(&b.is_some())
            .then_with(|| a.unwrap_or(0.).total_cmp(&b.unwrap_or(0.)))
            .then_with(|| x.borrow().cmp(y.borrow()))
    });
    keys.into_iter().map(|(_, id)| id).collect()
}

/// The asset ids of a project in the order it lists them.
pub fn ordered(project: &Map) -> Vec<&JsString> {
    let Some(assets) = project.get("assets").and_then(Value::as_object) else {
        return Vec::new();
    };
    let order = project.get(FIELD).and_then(Value::as_object);
    arrange(assets.keys().collect(), &|id| order?.get_key(id)?.as_f64())
}

/// `Object.keys(assets)` of a project value.
pub fn keys(project: &Value) -> Vec<String> {
    let ordered = project.as_object().map(ordered).unwrap_or_default();
    ordered.into_iter().map(|id| id.to_string()).collect()
}
