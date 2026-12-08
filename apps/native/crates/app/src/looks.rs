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
        resolve_windows(cx);
    }
}

/// Restore the live choice after the caller has queued the same settings in
/// its interface-restore transaction. There is no second durable write.
pub(crate) fn restore(selection: Selection, cx: &mut App) {
    cx.set_global(Looks(selection));
    resolve_windows(cx);
}

fn resolve_windows(cx: &mut App) {
    cx.defer(|cx| {
        for editor in crate::entry::editors(cx) {
            editor.update(cx, |c, cx| {
                c.resolve_look(cx);
                crate::panel_bridge::refresh_interface_mod(c, cx);
            });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_kernel::{KernelActor, KernelConfig};

    /// Waits for the kernel to hold `key` as `want` (writes are queued).
    fn settled(kernel: &KernelHandle, key: &str, want: Option<Value>) {
        for _ in 0..200 {
            if setting(kernel, key) == want {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("{key} never became {want:?}: {:?}", setting(kernel, key));
    }
    /// A relaunch reads the selection from the settings again.
    fn relaunch(cx: &mut App) {
        cx.remove_global::<Looks>();
    }

    /// The selection is the app preference: written through to
    /// `activeTheme`/`themeRequests` on every change and read back after a
    /// relaunch, where the extension asking again (same source) changes
    /// nothing, a person's Reset included.
    #[gpui::test]
    fn the_selection_is_saved_and_read_back_after_a_relaunch(cx: &mut gpui::TestAppContext) {
        let actor = KernelActor::spawn(KernelConfig::default());
        let kernel = actor.handle();
        cx.update(|cx| {
            assert_eq!(selection(&kernel, cx), Selection::default());
            update(&kernel, cx, |s| s.request("looks-ink", Some("ink"), "h1"));
        });
        settled(&kernel, ACTIVE, Some(Value::from("looks-ink:ink")));
        cx.update(|cx| {
            relaunch(cx);
            let mut s = selection(&kernel, cx);
            assert_eq!(s.theme.as_deref(), Some("looks-ink:ink"));
            assert!(!s.request("looks-ink", Some("ink"), "h1"), "launch asks again: no change");
            update(&kernel, cx, |s| {
                s.choose(None);
                true
            });
        });
        settled(&kernel, ACTIVE, Some(Value::from("powermove")));
        cx.update(|cx| {
            relaunch(cx);
            assert!(selection(&kernel, cx).is_reset());
            update(&kernel, cx, |s| s.request("looks-ink", Some("ink"), "h1"));
            assert!(selection(&kernel, cx).is_reset(), "the person's Reset stands");
            update(&kernel, cx, |s| {
                s.choose(Some("looks-ink:ink"));
                true
            });
        });
        settled(&kernel, ACTIVE, Some(Value::from("looks-ink:ink")));
        settled(
            &kernel,
            REQUESTS,
            Some(serde_json::json!({"by":"person","seen":{"looks-ink":"ink@h1"}})),
        );
        actor.shutdown();
    }
}
