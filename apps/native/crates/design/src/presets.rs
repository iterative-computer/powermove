//! The editors Powermove can look and work like, one file each in
//! `data/presets/<id>.json`: its theme, control styles, layout, panel
//! headers, toolbar, timeline and keys. A file with only `controls` is a
//! control style preset.
use serde::Deserialize;
use serde_json::{Map, Value};
use std::sync::LazyLock;

/// The editors, in menu order.
pub const EDITORS: [&str; 4] =
    ["after-effects", "premiere-pro", "final-cut-pro", "davinci-resolve"];

static FILES: LazyLock<Map<String, Value>> = LazyLock::new(|| {
    [
        ("after-effects", include_str!("../data/presets/after-effects.json")),
        ("premiere-pro", include_str!("../data/presets/premiere-pro.json")),
        ("final-cut-pro", include_str!("../data/presets/final-cut-pro.json")),
        ("davinci-resolve", include_str!("../data/presets/davinci-resolve.json")),
        ("liquid-glass", include_str!("../data/presets/liquid-glass.json")),
        ("blender", include_str!("../data/presets/blender.json")),
        ("capcut", include_str!("../data/presets/capcut.json")),
    ]
    .into_iter()
    .map(|(id, text)| (id.to_owned(), serde_json::from_str(text).expect("shipped preset")))
    .collect()
});

/// The id behind a preset's short names.
pub fn canonical(id: &str) -> &str {
    match id {
        "fcp" | "fcpx" => "final-cut-pro",
        _ => id,
    }
}

/// One section of preset `id`'s file, or `None` when it has none.
pub fn section<T: Deserialize<'static>>(id: &str, name: &str) -> Option<T> {
    let value = FILES.get(id)?.get(name)?;
    Some(T::deserialize(value).expect("shipped preset"))
}
