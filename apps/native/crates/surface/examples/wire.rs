//! The native half of the panel tests: applies each commit to a real surface,
//! prepares the kit panel and prints what it became, one JSON line per input.
//!
//! An input is a commit, or `{"commit", "appearance", "focus", "glass"}`. A
//! rejected commit keeps the last tree, and its line shows that tree.
use pm_design::{Accessibility, Scheme, Tokens};
use pm_surface::{
    Surface,
    kit::{Layout, Panel, focus_order},
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io::{self, BufRead},
    sync::Arc,
};

fn tokens(appearance: &Value) -> Tokens {
    let on = |key: &str| appearance[key].as_bool().unwrap_or(false);
    Tokens::new(
        if on("light") {
            Scheme::Light
        } else {
            Scheme::Dark
        },
        Accessibility {
            increase_contrast: on("contrast"),
            reduce_transparency: on("transparency"),
            reduce_motion: on("motion"),
        },
    )
}

const ACTIONS: [accesskit::Action; 5] = [
    accesskit::Action::Focus,
    accesskit::Action::Click,
    accesskit::Action::Expand,
    accesskit::Action::Collapse,
    accesskit::Action::SetValue,
];

fn main() {
    let mut surface = Surface::default();
    surface.allow_webview = std::env::var("PM_SURFACE_WEBVIEW").as_deref() == Ok("1");
    for line in io::stdin().lock().lines() {
        let line = line.expect("stdin");
        let input: Value = serde_json::from_str(&line).unwrap_or_default();
        let applied = match input.get("commit") {
            Some(commit) => surface.apply_json(&commit.to_string()),
            None => surface.apply_json(&line),
        };
        let mut output = match applied {
            Ok(wire) => {
                let panel = Panel::prepare(
                    Arc::new(surface.clone()),
                    &tokens(&input["appearance"]),
                    &Layout::new(),
                    input["focus"].as_u64(),
                    input["glass"].as_bool().unwrap_or(false),
                );
                let accessibility: Vec<_> = panel
                    .accessibility
                    .nodes
                    .iter()
                    .map(|(id, node)| {
                        json!({
                            "id": id.0,
                            "role": format!("{:?}", node.role()),
                            "label": node.label(),
                            "help": node.description(),
                            "value": node.value(),
                            "numericValue": node.numeric_value(),
                            "selected": node.is_selected(),
                            "toggled": format!("{:?}", node.toggled()),
                            "expanded": node.is_expanded(),
                            "disabled": node.is_disabled(),
                            "rowCount": node.row_count(),
                            "multiselectable": node.is_multiselectable(),
                            "actions": ACTIONS
                                .iter()
                                .filter(|action| node.supports_action(**action))
                                .map(|action| format!("{action:?}"))
                                .collect::<Vec<_>>(),
                            "children": node.children().iter().map(|id| id.0).collect::<Vec<_>>(),
                        })
                    })
                    .collect();
                json!({
                    "accepted": true,
                    "diagnostics": panel.diagnostics,
                    "wireDiagnostics": wire,
                    "components": panel.components.keys().collect::<Vec<_>>(),
                    "accessibility": accessibility,
                    "focusOrder": focus_order(&surface),
                })
            }
            Err(error) => json!({"accepted": false, "error": error}),
        };
        let nodes: BTreeMap<_, _> = surface
            .nodes()
            .iter()
            .map(|(id, node)| (id, node.as_ref()))
            .collect();
        output["revision"] = json!(surface.revision());
        output["nodes"] = json!(nodes);
        println!("{}", pm_surface::inspection_json(output));
    }
}
