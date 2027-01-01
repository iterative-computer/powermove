//! Both windows read the same panel tree and dispatch through its listeners.
use crate::session::Controller;
use gpui::Context;
use pm_shell::native_control::Kind;
use pm_surface::{Id, Node, Surface, events::EventDetail, kit::Component};
use serde_json::{Value, json};

#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
pub(crate) use mac::*;

#[cfg(not(target_os = "macos"))]
mod drawn;
#[cfg(not(target_os = "macos"))]
pub(crate) use drawn::*;

pub(super) fn semantic(node: &Node) -> Option<&str> {
    node.props.get("id").and_then(Value::as_str)
}

fn label(node: &Node) -> &str {
    node.props
        .get("label")
        .and_then(Value::as_str)
        .unwrap_or("")
}

fn metadata(node: &Node) -> &Value {
    node.props.get("metadata").unwrap_or(&Value::Null)
}

fn layout(node: &Node) -> &str {
    metadata(node)["settingsLayout"].as_str().unwrap_or("")
}

fn disabled(node: &Node) -> bool {
    node.props
        .get("disabled")
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

fn button_title(surface: &Surface, node: &Node) -> String {
    let content = text(surface, node);
    if content.is_empty() {
        label(node).to_owned()
    } else {
        content
    }
}

fn text(surface: &Surface, node: &Node) -> String {
    if node.children.is_empty() {
        return node.text.clone();
    }
    node.children
        .iter()
        .filter_map(|id| surface.node(*id))
        .map(|child| text(surface, child))
        .collect()
}

fn control_value(
    surface: &Surface,
    node: &Node,
    component: Option<Component>,
) -> (Option<Kind>, Value, Vec<Value>) {
    let mut value = node.props.get("value").cloned().unwrap_or(Value::Null);
    let mut options = Vec::new();
    let kind = match component {
        Some(Component::PopUpButton) => {
            options = metadata(node)["pmKit"]["menu"]
                .as_array()
                .or_else(|| node.props.get("options").and_then(Value::as_array))
                .cloned()
                .unwrap_or_default();
            Kind::Popup
        }
        Some(Component::SegmentedControl) => {
            for (index, child) in node
                .children
                .iter()
                .filter_map(|id| surface.node(*id))
                .enumerate()
            {
                options.push(json!({"label": label(child), "v": index}));
                if child.props.get("aria-checked") == Some(&Value::Bool(true)) {
                    value = json!(index);
                }
            }
            Kind::Segmented
        }
        Some(Component::Switch) => Kind::Switch,
        Some(Component::ColourWell) => Kind::Well,
        Some(Component::Slider) => {
            options.push(json!({
                "min": node.props.get("min"),
                "max": node.props.get("max"),
                "step": node.props.get("step"),
            }));
            Kind::Slider
        }
        Some(Component::TextField) if metadata(node)["search"] == Value::Bool(true) => Kind::Search,
        Some(Component::PushButton) => Kind::Push,
        _ if node.r#type == "button" => Kind::Push,
        _ => return (None, value, options),
    };
    (Some(kind), value, options)
}

impl Controller {
    fn settings_node(&self, generation: u64, id: Id) -> Option<&Node> {
        let publication = self.builtins.settings_form.as_ref()?.publication.as_ref()?;
        (publication.generation == generation).then_some(())?;
        publication.surface.node(id)
    }

    fn settings_control(
        &mut self,
        generation: u64,
        id: Id,
        kind: Kind,
        value: Value,
        cx: &mut Context<Self>,
    ) {
        let Some(node) = self.settings_node(generation, id) else {
            return;
        };
        match kind {
            Kind::Push => self.settings_event(id, "click", EventDetail::default(), cx),
            Kind::Segmented => {
                if let Some(&child) = value
                    .as_u64()
                    .and_then(|index| node.children.get(index as usize))
                {
                    self.settings_event(child, "click", EventDetail::default(), cx);
                }
            }
            Kind::Search => self.settings_event(
                id,
                "input",
                EventDetail {
                    value: Some(value),
                    ..Default::default()
                },
                cx,
            ),
            _ => self.settings_event(
                id,
                "change",
                EventDetail {
                    value: Some(value),
                    ..Default::default()
                },
                cx,
            ),
        }
    }

    pub(super) fn settings_event(
        &mut self,
        id: Id,
        event: &str,
        detail: EventDetail,
        cx: &mut Context<Self>,
    ) {
        let Some(runtime) = self.builtins.runtime.clone() else {
            return;
        };
        let Some(p) = self
            .builtins
            .settings_form
            .as_ref()
            .and_then(|form| form.publication.as_ref())
        else {
            return;
        };
        let Some(node) = p.surface.node(id).filter(|node| !disabled(node)) else {
            return;
        };
        let (generation, revision, semantic) = (p.generation, p.surface.revision(), semantic(node));
        let listen = node.listeners.contains_key(event);
        let binding = node
            .props
            .get("binding")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let ticket = if listen {
            runtime.queue_activation(
                "settings", generation, revision, id, semantic, event, detail, false,
            )
        } else if event == "change"
            && let (Some(binding), Some(value)) = (binding, detail.value)
        {
            runtime.write("settings", &binding, value)
        } else {
            return;
        };
        cx.spawn(async move |this, cx| {
            if let Ok(ticket) = ticket {
                if let Err(error) = ticket.await {
                    eprintln!("Settings: {error}");
                }
                let _ = this.update(cx, |owner, cx| owner.drain_builtins(cx));
            }
        })
        .detach();
    }
}
