//! The app's preferences, in a file beside the shell's layouts.
use serde_json::{Map, Value};
use std::{cell::RefCell, path::PathBuf};

thread_local! {
    static KEPT: RefCell<Option<Map<String, Value>>> = const { RefCell::new(None) };
}
fn path() -> Option<PathBuf> {
    Some(crate::view::shell_state()?.with_file_name("preferences.json"))
}
fn kept<T>(with: impl FnOnce(&mut Map<String, Value>) -> T) -> T {
    KEPT.with_borrow_mut(|kept| {
        with(kept.get_or_insert_with(|| {
            path()
                .and_then(|path| std::fs::read(path).ok())
                .and_then(|bytes| serde_json::from_slice(&bytes).ok())
                .unwrap_or_default()
        }))
    })
}
pub fn viewer_preference(key: &str, default: bool) -> bool {
    kept(|kept| kept.get(key).and_then(Value::as_bool)).unwrap_or(default)
}
pub fn set_viewer_preference(key: &str, value: bool) {
    set(key, value.into());
}
pub(crate) fn text(key: &str) -> Option<String> {
    kept(|kept| kept.get(key)?.as_str().map(str::to_owned))
}
pub(crate) fn set(key: &str, value: Value) {
    let bytes = kept(|kept| {
        kept.insert(key.into(), value);
        serde_json::to_vec_pretty(kept)
    });
    let (Some(path), Ok(bytes)) = (path(), bytes) else { return };
    // Whole or not at all: a file cut short would lose every switch.
    let whole = path.with_extension("json.new");
    let written = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::write(&whole, bytes))
        .and_then(|()| std::fs::rename(&whole, &path));
    if let Err(error) = written {
        eprintln!("Preferences could not be saved: {error}");
    }
}
