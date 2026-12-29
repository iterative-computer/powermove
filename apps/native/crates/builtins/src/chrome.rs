//! v4 `timeline.chrome`: a reversible adapter over the workspace's stored
//! `chrome.timeline` (v1–3's `workspace.chrome.timeline`). Each extension's
//! calls are an owner-scoped contribution held here, in the window, and
//! never written into the workspace: the workspace keeps what the person (or
//! a v1–3 extension, through `workspace.mutate`) saved, and an extension's
//! values show over it while that extension runs. Leaving (unload, a failed
//! generation, a closed window) drops them, so nothing has to be put back.
//!
//! Readers see the effective workspace ([`Contributions::published`]): the
//! stored one with the contributions over it, decoded by the one path that
//! decodes stored workspace defaults (the timeline's metrics, layer numbers,
//! type badges, toolbar density and surface order), legacy ranges, the
//! 224-point gutter sentinel and the 5-point clip radius cap included.
//!
//! Per field the latest call wins; a contribution leaving shows the one
//! under it, then the stored value. Partial calls add to what that owner set.
use pm_kernel::Published;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

/// An extension's panel, its generation and the value it set.
type Owner = (String, u64, Value);

#[derive(Default)]
struct State {
    /// Moves on every change.
    revision: u64,
    /// Per field (`timeline.rowHeight`, `timelineSurfaceOrder`): its owners,
    /// latest last.
    fields: BTreeMap<String, Vec<Owner>>,
    /// The window shows no interface of its own ([`Contributions::show_interface`]).
    interface_off: bool,
    /// The last effective publication, by its source and revision.
    cache: Option<(Arc<Published>, u64, Arc<Published>)>,
}

/// The window's `timeline.chrome` contributions.
#[derive(Default)]
pub struct Contributions(Mutex<State>);

impl Contributions {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
    /// Fields from `timeline_patch` an extension's generation set; true when
    /// what shows changed. A null field withdraws this extension's value, so
    /// whatever was underneath (another extension's, or the workspace's own)
    /// shows again.
    pub(crate) fn set(&self, panel: &str, generation: u64, patch: &Value) -> bool {
        let mut state = self.state();
        let before = state.fields.clone();
        for (key, value) in patch.as_object().into_iter().flatten() {
            let mut fields = vec![format!("timeline.{key}")];
            // `surfaceOrder` also sets the sibling field v1–3 read.
            if key == "surfaceOrder" {
                fields.push("timelineSurfaceOrder".into());
            }
            for field in fields {
                let owners = state.fields.entry(field.clone()).or_default();
                owners.retain(|(p, _, _)| p != panel);
                if value.is_null() {
                    if owners.is_empty() {
                        state.fields.remove(&field);
                    }
                } else {
                    owners.push((panel.into(), generation, value.clone()));
                }
            }
        }
        let changed = state.fields != before;
        state.revision += u64::from(changed);
        changed
    }
    /// The extension (one generation of it, or all) left; true when what
    /// shows changed.
    pub(crate) fn forget(&self, panel: &str, generation: Option<u64>) -> bool {
        let mut state = self.state();
        let before = state.fields.len();
        let mut changed = false;
        state.fields.retain(|_, owners| {
            let top = owners.last().cloned();
            owners.retain(|(p, g, _)| !(p == panel && generation.is_none_or(|n| n == *g)));
            changed |= owners.last() != top.as_ref();
            !owners.is_empty()
        });
        changed |= state.fields.len() != before;
        state.revision += u64::from(changed);
        changed
    }
    /// Whether the window's interface sets the timeline. A workspace saved
    /// with an interface keeps the timeline that interface drew; while the
    /// interface is off, the timeline is Powermove's own again, and the saved
    /// values wait for it. True when what shows may have changed.
    pub(crate) fn show_interface(&self, on: bool) -> bool {
        let mut state = self.state();
        let changed = state.interface_off == on;
        state.interface_off = !on;
        state.revision += u64::from(changed);
        changed
    }
    /// Moves whenever what shows changes.
    pub(crate) fn revision(&self) -> u64 {
        self.state().revision
    }
    /// Owners of live timeline chrome, including contributions underneath
    /// another owner (these can become visible when that owner unloads).
    pub(crate) fn owners(&self) -> std::collections::BTreeSet<String> {
        self.state().fields.values().flatten().map(|(id, _, _)| id.clone()).collect()
    }
    /// What shows, per field, over the stored workspace.
    fn shown(state: &State) -> impl Iterator<Item = (&str, &Value)> {
        state
            .fields
            .iter()
            .filter_map(|(field, owners)| Some((field.as_str(), &owners.last()?.2)))
    }
    /// `workspace` with the contributions over its `chrome`.
    #[cfg(test)]
    fn effective(&self, workspace: &pm_model::Value) -> pm_model::Value {
        let state = self.state();
        let own = own_timeline(workspace, state.interface_off);
        overlay(own.as_ref().unwrap_or(workspace), Self::shown(&state))
    }
    /// The publication readers see: `p` itself with no contribution, else a
    /// copy whose workspace carries them (one copy per publication and
    /// change, so readers comparing publications by identity stay cheap).
    pub(crate) fn published(&self, p: Arc<Published>) -> Arc<Published> {
        let mut state = self.state();
        if state.fields.is_empty() && !(state.interface_off && leftover_timeline(&p.workspace)) {
            return p;
        }
        if let Some((source, revision, out)) = &state.cache
            && Arc::ptr_eq(source, &p)
            && *revision == state.revision
        {
            return out.clone();
        }
        let mut out = (*p).clone();
        if let Some(own) = own_timeline(&p.workspace, state.interface_off) {
            out.workspace = own;
        }
        if !state.fields.is_empty() {
            out.workspace = overlay(&out.workspace, Self::shown(&state));
        }
        let out = Arc::new(out);
        state.cache = Some((p, state.revision, out.clone()));
        out
    }
    /// The fields each owner shows, for tests and the read path.
    #[cfg(test)]
    fn chrome(&self) -> Value {
        let state = self.state();
        let mut w = json!({});
        for (field, value) in Self::shown(&state) {
            write(&mut w, field, value.clone());
        }
        w["chrome"].clone()
    }
}

/// Whether `workspace` holds the timeline of an interface it was saved with.
fn leftover_timeline(workspace: &pm_model::Value) -> bool {
    workspace.get("interfaceMod").is_some_and(|m| !m.is_null())
        && workspace.get("chrome").and_then(|c| c.get("timeline")).is_some_and(|t| !t.is_null())
}

/// `workspace` without the timeline its interface left, when that is off.
fn own_timeline(workspace: &pm_model::Value, interface_off: bool) -> Option<pm_model::Value> {
    if !(interface_off && leftover_timeline(workspace)) {
        return None;
    }
    let mut own = workspace.clone();
    if let pm_model::Value::Object(record) = &mut own
        && let Some(pm_model::Value::Object(chrome)) = record.get_mut("chrome")
    {
        chrome.remove("timeline");
    }
    Some(own)
}

fn overlay<'a>(workspace: &pm_model::Value, shown: impl Iterator<Item = (&'a str, &'a Value)>) -> pm_model::Value {
    let mut w = serde_json::from_str::<Value>(&pm_model::json::to_canonical_string(workspace))
        .unwrap_or(Value::Null);
    for (field, value) in shown {
        write(&mut w, field, value.clone());
    }
    pm_model::json::parse(&w.to_string()).unwrap_or_else(|_| workspace.clone())
}

/// Sets `field` (`timeline.<key>` or a `chrome` sibling) in `workspace`.
fn write(workspace: &mut Value, field: &str, value: Value) {
    if !workspace.is_object() {
        *workspace = json!({});
    }
    if !workspace["chrome"].is_object() {
        workspace["chrome"] = json!({});
    }
    let (parent, key) = match field.strip_prefix("timeline.") {
        Some(key) => {
            if !workspace["chrome"]["timeline"].is_object() {
                workspace["chrome"]["timeline"] = json!({});
            }
            (&mut workspace["chrome"]["timeline"], key)
        }
        None => (&mut workspace["chrome"], field),
    };
    parent
        .as_object_mut()
        .expect("made an object above")
        .insert(key.into(), value);
}

#[cfg(test)]
mod tests {
    use super::*;
    fn parse(v: Value) -> pm_model::Value {
        pm_model::json::parse(&v.to_string()).unwrap()
    }
    fn wire(v: &pm_model::Value) -> Value {
        serde_json::from_str(&pm_model::json::to_canonical_string(v)).unwrap()
    }
    #[test]
    fn owners_stack_per_field_and_leave_in_any_order() {
        let c = Contributions::default();
        let stored = parse(json!({"chrome":{"timeline":{"rowHeight":26}},"docks":{"left":300}}));
        assert!(c.set("a", 1, &json!({"rowHeight":40})));
        assert!(c.set("b", 1, &json!({"gutterWidth":340,"rowHeight":30})));
        assert_eq!(
            wire(&c.effective(&stored)),
            json!({"chrome":{"timeline":{"rowHeight":30,"gutterWidth":340}},"docks":{"left":300}})
        );
        // A leaving under B keeps B's values; B leaving shows the stored
        // value again, not A's.
        c.forget("a", None);
        assert_eq!(c.chrome(), json!({"timeline":{"rowHeight":30,"gutterWidth":340}}));
        c.forget("b", None);
        assert_eq!(wire(&c.effective(&stored)), wire(&stored));
        // On top, leaving shows the owner below.
        c.set("a", 1, &json!({"rowHeight":40}));
        c.set("b", 1, &json!({"rowHeight":30}));
        c.forget("b", None);
        assert_eq!(c.chrome()["timeline"]["rowHeight"], 40);
        c.forget("a", None);
        assert!(c.state().fields.is_empty());
    }
    /// `beatGrid: null` withdraws only that extension's grid: the grid
    /// under it (another extension's, then the stored one) shows again.
    #[test]
    fn a_null_field_withdraws_that_owners_value() {
        let c = Contributions::default();
        let stored = parse(json!({"chrome":{"timeline":{"beatGrid":{"beats":[1],"downbeats":[]}}}}));
        let grid = |beats: &[f64]| json!({"beatGrid":{"beats":beats,"downbeats":[]}});
        // Null from an extension that set nothing changes nothing.
        assert!(!c.set("b", 1, &json!({"beatGrid":null})));
        assert_eq!(wire(&c.effective(&stored)), wire(&stored));
        c.set("a", 1, &grid(&[2.]));
        c.set("b", 1, &json!({"rowHeight":30,"beatGrid":{"beats":[3.],"downbeats":[]}}));
        assert_eq!(c.chrome()["timeline"]["beatGrid"]["beats"], json!([3.]));
        assert!(c.set("b", 1, &json!({"beatGrid":null})));
        assert_eq!(c.chrome()["timeline"]["beatGrid"]["beats"], json!([2.]));
        assert_eq!(c.chrome()["timeline"]["rowHeight"], 30, "only that field");
        assert!(c.set("a", 1, &json!({"beatGrid":null})));
        assert_eq!(wire(&c.effective(&stored))["chrome"]["timeline"]["beatGrid"]["beats"], json!([1]));
        assert!(!c.state().fields.contains_key("timeline.beatGrid"));
    }
    /// An After Effects interface saved with a workspace leaves its table's
    /// columns, rows and ruler there: they show with it, and only with it.
    #[test]
    fn a_timeline_saved_by_an_interface_shows_only_with_it() {
        let c = Contributions::default();
        let table = json!({"rowHeight":22,"rulerHeight":44,"showColumnHeaders":true});
        let saved = parse(json!({"interfaceMod":{"version":1},"chrome":{"timeline":table,"timelineSurfaceOrder":"normal"}}));
        assert_eq!(wire(&c.effective(&saved))["chrome"]["timeline"], table);
        assert!(c.show_interface(false));
        assert!(!c.show_interface(false), "nothing moved");
        assert_eq!(wire(&c.effective(&saved))["chrome"], json!({"timelineSurfaceOrder":"normal"}));
        // An extension's own values still show, without the leftovers.
        c.set("a", 1, &json!({"keyframeSize":7.5}));
        assert_eq!(wire(&c.effective(&saved))["chrome"]["timeline"], json!({"keyframeSize":7.5}));
        c.forget("a", None);
        // A timeline set in a workspace with no interface is the person's.
        let own = parse(json!({"chrome":{"timeline":{"rowHeight":40}}}));
        assert_eq!(wire(&c.effective(&own)), wire(&own));
        assert!(c.show_interface(true));
        assert_eq!(wire(&c.effective(&saved)), wire(&saved), "back on, it all returns");
    }
    #[test]
    fn the_stored_workspace_is_never_written() {
        let c = Contributions::default();
        let stored = parse(json!({"chrome":{"timelineSurfaceOrder":"normal"}}));
        c.set("a", 1, &json!({"surfaceOrder":"reversed","keyframeSize":7.5}));
        let shown = wire(&c.effective(&stored));
        assert_eq!(shown["chrome"]["timelineSurfaceOrder"], "reversed");
        assert_eq!(shown["chrome"]["timeline"]["surfaceOrder"], "reversed");
        // The person changes the stored key size meanwhile: it is theirs,
        // and A's value shows over it only while A runs.
        let stored = parse(json!({"chrome":{"timelineSurfaceOrder":"normal","timeline":{"keyframeSize":10}}}));
        assert_eq!(wire(&c.effective(&stored))["chrome"]["timeline"]["keyframeSize"], 7.5);
        c.forget("a", None);
        assert_eq!(wire(&c.effective(&stored)), wire(&stored));
    }
    #[test]
    fn partial_calls_add_up_and_a_failed_generation_leaves_alone() {
        let c = Contributions::default();
        c.set("a", 1, &json!({"rowHeight":40}));
        c.set("a", 1, &json!({"gutterWidth":300}));
        assert_eq!(c.chrome(), json!({"timeline":{"rowHeight":40,"gutterWidth":300}}));
        c.set("a", 2, &json!({"rowHeight":44}));
        c.forget("a", Some(1));
        assert_eq!(c.chrome(), json!({"timeline":{"rowHeight":44}}));
        assert!(c.forget("a", Some(2)));
        assert!(!c.forget("a", None), "nothing left to change");
        assert!(!c.set("b", 1, &json!({})), "an empty call changes nothing");
    }
}
