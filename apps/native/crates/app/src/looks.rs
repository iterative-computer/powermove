//! The look selection (`pm_design::look::select`) as the app keeps it: one
//! for the app, persisted in the `activeTheme` and `themeRequests` settings,
//! read once at launch and written through on every change. Each editor
//! window resolves it against its own themes (`Controller::resolve_look`).
use gpui::{App, Global};
use pm_design::look::select::Selection;
use pm_kernel::KernelHandle;
use serde_json::Value;

/// `activeTheme`: the selected key (one key for v1–3 and v4 themes).
pub(crate) const ACTIVE: &str = "activeTheme";
/// `themeRequests`: who chose, and the extension requests already acted on.
pub(crate) const REQUESTS: &str = "themeRequests";

/// The app's selection, loaded from the settings on first use.
struct Looks(Selection);
impl Global for Looks {}

fn setting(kernel: &KernelHandle, key: &str) -> Option<Value> {
    let state = kernel.state();
    let value = state.settings.get(key)?;
    serde_json::from_str(&pm_model::json::to_canonical_string(value)).ok()
}

/// The selection, read from the settings the first time.
pub(crate) fn selection(kernel: &KernelHandle, cx: &mut App) -> Selection {
    if let Some(Looks(s)) = cx.try_global::<Looks>() {
        return s.clone();
    }
    let s = Selection::from_settings(
        setting(kernel, ACTIVE).as_ref(),
        setting(kernel, REQUESTS).as_ref(),
    );
    cx.set_global(Looks(s.clone()));
    s
}

/// Changes the selection with `change` (which says whether it changed).
/// A change is saved and every editor window resolves its look again.
pub(crate) fn update(
    kernel: &KernelHandle,
    cx: &mut App,
    change: impl FnOnce(&mut Selection) -> bool,
) {
    let mut s = selection(kernel, cx);
    let before = s.clone();
    let changed = change(&mut s);
    if s == before {
        return;
    }
    cx.set_global(Looks(s.clone()));
    let (active, record) = s.to_settings();
    let value = |v: Option<Value>| v.and_then(|v| pm_model::json::parse(&v.to_string()).ok());
    drop(kernel.state_transaction(pm_kernel::state::StateTransaction {
        expected_revision: None,
        ops: vec![
            pm_kernel::state::StateOp::Setting {
                key: ACTIVE.into(),
                value: value(active),
            },
            pm_kernel::state::StateOp::Setting {
                key: REQUESTS.into(),
                value: value(record),
            },
        ],
    }));
    // A request remembered without showing changes no window.
    if changed {
        cx.defer(|cx| {
            for editor in crate::entry::editors(cx) {
                editor.update(cx, |c, cx| c.resolve_look(cx));
            }
        });
    }
}
