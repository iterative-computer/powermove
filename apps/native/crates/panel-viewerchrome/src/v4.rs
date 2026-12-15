//! Worker-side adapter for the built-in v4 viewer. No surface/platform dependency.
//! The application routes project channel `viewer.chrome` and command
//! `viewer.chrome.drive` here. These routes still need application registration.
use crate::*;
use pm_model::{Map, Value};

pub const CHANNEL: &str = "viewer.chrome";
pub const COMMAND: &str = "viewer.chrome.drive";

fn node_text(node: &Node) -> Option<&str> {
    match node.kind() {
        NodeKind::String(text) => text.as_str(),
        _ => None,
    }
}

/// One instance per panel/realm generation, retired with that generation.
/// `m.viewer_3d_collapse`: below this stage width the 3D group becomes one
/// pull-down (3d-studio.md §2). A test keeps it equal to the token.
pub const VIEWER_3D_COLLAPSE: f64 = 560.;
/// An opaque ticket keeps full-width revisions and selection guards in Rust;
/// it avoids shipping 60k selected IDs to JS for every chrome publication.
#[derive(Default)]
pub struct Session {
    ticket: u64,
    stamp: Option<Stamp>,
    viewport: Option<Viewport>,
}
impl Session {
    /// Native Controls/BindingSink entry for the two UI-kit pop-ups. The binding
    /// name is the control ID; menu action sentinels aren't numeric zoom values.
    /// The app chooses this OR worker change delivery, never both for one input.
    pub fn popup(
        &self,
        model: &ViewModel,
        request: &Value,
        viewport: Viewport,
        caller: Caller,
    ) -> Result<Plan, Error> {
        let mut normalized = request.clone();
        match request.get("element").and_then(Value::as_str) {
            Some("viewer.quality")
            | Some("viewer.studio.menu")
            | Some("viewer.studio.views")
            | Some("viewer.studio.tier") => {}
            Some(s) if s.starts_with("viewer.studio.light") => {}
            Some("viewer.zoom") => {
                let (element, argument) = match request.get("argument") {
                    Some(Value::String(s)) if s == "fit" => ("viewer.fit", Value::Null),
                    Some(Value::String(s)) if s == "actual" => ("viewer.zoom", Value::Number(1.0)),
                    Some(Value::String(s)) if s == "viewer.zoom.in" => {
                        ("viewer.zoom.in", Value::Null)
                    }
                    Some(Value::String(s)) if s == "viewer.zoom.out" => {
                        ("viewer.zoom.out", Value::Null)
                    }
                    Some(Value::String(s)) if s == "viewer.fit" => ("viewer.fit", Value::Null),
                    Some(Value::Number(n)) if ZOOM_PRESETS.contains(n) => {
                        ("viewer.zoom", Value::Number(*n))
                    }
                    _ => return Err(Error::Invalid("zoom menu choice")),
                };
                let map = normalized
                    .as_object_mut()
                    .ok_or(Error::Invalid("viewer request"))?;
                map.insert("element", Value::from(element));
                map.insert("argument", argument);
            }
            _ => return Err(Error::Invalid("viewer pop-up")),
        }
        self.drive(model, &normalized, viewport, caller)
    }

    pub fn publish(&mut self, model: &ViewModel, viewport: Viewport) -> Result<Value, Error> {
        if viewport.composition != model.size {
            return Err(Error::Invalid("viewport composition"));
        }
        let shown = model.chrome.navigation.shown(viewport)?;
        let lost = model.chrome.navigation.out_of_view(viewport, false)?;
        let root = model.snapshot.root().ok_or(Error::Closed)?;
        let comp = pm_kernel::model::comp_node(root, model.composition.as_deref())
            .ok_or(Error::Invalid("composition"))?;
        let title = match comp.get("name").map(Node::kind) {
            Some(NodeKind::String(name)) => name.clone(),
            None => pm_model::JsString::from(""),
            _ => return Err(Error::Invalid("composition name")),
        };
        let layers = match comp.get("layers").map(Node::kind) {
            Some(NodeKind::Array(layers)) => layers,
            _ => return Err(Error::Invalid("layers")),
        };
        let empty = layers.is_empty();
        let mut studio = false;
        let mut studio_3d = false;
        for layer in layers.iter() {
            let data = layer.get("d");
            let definition = data.and_then(|d| d.get("definition")).and_then(node_text);
            let plane = matches!(
                layer.get("threeD").map(Node::kind),
                Some(NodeKind::Bool(true))
            );
            studio |= plane || definition.is_some_and(|id| id.starts_with("powermove.3d."));
            studio_3d |= definition == Some("powermove.3d.object")
                || (plane
                    && matches!(
                        layer.get("type").and_then(node_text),
                        Some("text" | "shape")
                    )
                    && matches!(
                        data.and_then(|d| d.get("extrusion"))
                            .and_then(|e| e.get("enabled"))
                            .map(Node::kind),
                        Some(NodeKind::Bool(true))
                    ));
        }
        let ticket = self
            .ticket
            .checked_add(1)
            .ok_or(Error::Invalid("ticket exhausted"))?;
        let mut value = Map::new();
        value.insert("ticket", Value::from(ticket.to_string()));
        value.insert("project", Value::from(model.stamp.project.as_str()));
        value.insert(
            "composition",
            model
                .composition
                .as_deref()
                .map(Value::from)
                .unwrap_or(Value::Null),
        );
        value.insert("name", Value::String(title));
        // Only composition identities, names and links cross the chrome boundary.
        let mut compositions = Vec::new();
        if let Some(NodeKind::Object(comps)) = root.get("comps").map(Node::kind) {
            let mut parents: std::collections::HashMap<String, Vec<Value>> = Default::default();
            for (id, comp) in comps.iter() {
                for layer in pm_kernel::model::layers_of(comp) {
                    if layer.get("type").and_then(node_text) != Some("precomp") {
                        continue;
                    }
                    if let Some(child) = layer
                        .get("d")
                        .and_then(|d| d.get("comp"))
                        .and_then(node_text)
                    {
                        let list = parents.entry(child.to_owned()).or_default();
                        let parent = Value::from(id.to_string_lossy());
                        if !list.contains(&parent) {
                            list.push(parent);
                        }
                    }
                }
            }
            for (id, comp) in comps.iter() {
                let name = id.to_string_lossy();
                let mut entry = Map::new();
                entry.insert("id", Value::from(name.as_str()));
                entry.insert(
                    "name",
                    comp.get("name")
                        .map(Node::to_value)
                        .unwrap_or(Value::from("Composition")),
                );
                entry.insert(
                    "parents",
                    Value::Array(parents.remove(&name).unwrap_or_default()),
                );
                compositions.push(Value::Object(entry));
            }
        }
        value.insert("compositions", Value::Array(compositions));

        // Focused group chain inside the active composition (outermost to innermost).
        let focused_group = model
            .ui
            .timeline
            .get("nativeModel")
            .and_then(|v| v.get("focusedGroup"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty());
        if let Some(mut cur) = focused_group {
            let layers = pm_kernel::model::list_layers(root, model.composition.as_deref());
            let mut chain = Vec::new();
            let mut seen = std::collections::HashSet::new();
            while seen.insert(cur.to_owned()) {
                let Some(layer) = layers.iter().find(|l| l.id == cur && l.kind == "group") else {
                    break;
                };
                let mut item = Map::new();
                item.insert("id", Value::from(layer.id.as_str()));
                item.insert(
                    "name",
                    Value::from(if layer.name.is_empty() {
                        "Group"
                    } else {
                        layer.name.as_str()
                    }),
                );
                chain.push(Value::Object(item));
                match layer.group.as_deref() {
                    Some(parent) => cur = parent,
                    None => break,
                }
            }
            if !chain.is_empty() {
                chain.reverse();
                value.insert("focusedGroups", Value::Array(chain));
            }
        }

        value.insert("fit", Value::Bool(model.chrome.navigation.fit));
        value.insert("shownZoom", Value::Number(shown));
        value.insert("quality", Value::from(model.chrome.quality.id()));
        value.insert(
            "effectiveQuality",
            Value::Number(model.chrome.effective_quality),
        );
        value.insert("canvasLost", Value::Bool(lost));
        value.insert(
            "studio",
            if studio {
                let tier = match model.ui.viewer.get("studioTier").and_then(Value::as_str) {
                    Some("refine") => "refine",
                    Some("live") => "live",
                    // Unset: the Fast raster (the engine's default too).
                    _ => "fast",
                };
                let read = |k: &str, d: &'static str| {
                    model
                        .ui
                        .viewer
                        .get(k)
                        .and_then(Value::as_str)
                        .map(|s| Value::from(s))
                        .unwrap_or_else(|| Value::from(d))
                };
                let mut m = Map::new();
                m.insert("tier", Value::from(tier));
                m.insert("hasScene", Value::Bool(studio_3d));
                m.insert("tool", read("studioTool", "move"));
                m.insert("look", read("studioLook", "camera"));
                m.insert("axes", read("studioAxes", "scene"));
                m.insert("views", read("studioViews", "1"));
                // Below the collapse width the group becomes one pull-down.
                m.insert(
                    "compact",
                    // The bar spans every pane: 2 and 4 views are two columns.
                    Value::Bool({
                        let columns =
                            match model.ui.viewer.get("studioViews").and_then(Value::as_str) {
                                Some("2" | "4") => 2.,
                                _ => 1.,
                            };
                        viewport.stage.width * columns < VIEWER_3D_COLLAPSE
                    }),
                );
                Value::Object(m)
            } else {
                Value::Null
            },
        );
        value.insert("showControls", Value::Bool(model.chrome.show_controls));
        value.insert("empty", Value::Bool(empty));
        value.insert(
            "selectionCount",
            Value::Number(model.selection.layers().len() as f64),
        );
        self.ticket = ticket;
        self.stamp = Some(model.stamp.clone());
        self.viewport = Some(viewport);
        Ok(Value::Object(value))
    }

    /// When a document edit leaves every viewer-visible input unchanged, the
    /// host skips republishing chrome; advance the session stamp's document
    /// revision so the existing ticket stays valid for that unchanged view.
    pub fn advance_unchanged_revision(&mut self, stamp: &Stamp) {
        if let Some(current) = &mut self.stamp
            && current.project == stamp.project
            && current.document == stamp.document
            && current.selection == stamp.selection
            && stamp.revision >= current.revision
            && stamp.state_revision >= current.state_revision
        {
            current.revision = stamp.revision;
            current.state_revision = stamp.state_revision;
        }
    }

    /// Plan only; Controller::submit preserves the real pending actor ack.
    /// The native binding adapter uses this same entry for pop-up writes;
    /// change notifications must not submit a second copy of a native write.
    pub fn drive(
        &self,
        model: &ViewModel,
        request: &Value,
        viewport: Viewport,
        caller: Caller,
    ) -> Result<Plan, Error> {
        let map = request
            .as_object()
            .ok_or(Error::Invalid("viewer request"))?;
        if map.len() != 3
            || request.get("ticket").and_then(Value::as_str)
                != Some(self.ticket.to_string().as_str())
            || self.stamp.as_ref() != Some(&model.stamp)
            || self.viewport != Some(viewport)
        {
            return Err(Error::Stale);
        }
        let id = request
            .get("element")
            .and_then(Value::as_str)
            .ok_or(Error::Invalid("viewer element"))?;
        let argument = request
            .get("argument")
            .ok_or(Error::Invalid("viewer argument"))?
            .clone();
        model.drive(id, argument, Some(viewport), caller)
    }
}

#[cfg(test)]
mod collapse_tests {
    #[test]
    fn the_collapse_width_is_the_token() {
        let t = pm_design::Tokens::new(Default::default(), Default::default());
        assert_eq!(
            super::VIEWER_3D_COLLAPSE,
            t.metrics.viewer_3d_collapse as f64
        );
    }
}
