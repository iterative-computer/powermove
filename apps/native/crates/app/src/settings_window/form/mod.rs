//! Both windows read the same panel tree and dispatch through its listeners.
use crate::{session::Controller, v4_compile::number_facts};
use gpui::Context;
use pm_shell::native_control::Kind;
use pm_surface::{Id, Node, Surface, events::EventDetail, kit::Component};
use serde_json::{Value, json};

mod cards;
mod previews;

#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
pub(crate) use mac::*;

#[cfg(not(target_os = "macos"))]
mod drawn;
#[cfg(not(target_os = "macos"))]
pub(crate) use drawn::*;

fn reload_settings() -> pm_shell::native_control::ControlSpec<'static> {
    use pm_shell::native_control::ControlSpec;

    ControlSpec {
        kind: Kind::Push,
        label: "Reload",
        identifier: "reload-settings",
        value: &Value::Null,
        options: vec![],
        disabled: false,
        default: false,
        destructive: false,
        inline: false,
        quiet: false,
        pull: false,
        tint: None,
        symbol: None,
        glass: false,
        well: false,
    }
}

/// The lit tile standing for a kind of extension, by the symbol the page
/// names it with.
fn kind_tile(symbol: &str) -> &'static str {
    match symbol {
        "rectangle.split.2x1" => "window",
        "wand.and.stars" => "effects",
        "paintpalette" => "appearance",
        "square.3.layers.3d" => "layers",
        "film" => "media",
        "hammer" => "tools",
        "arrow.triangle.branch" => "forks",
        "slider.horizontal.3" => "mods",
        _ => "extensions",
    }
}

/// Whose page a form shows.
#[derive(Clone, Copy, Default, PartialEq)]
pub(crate) enum Page {
    #[default]
    Settings,
    /// The Export sheet's settings, between its title and its buttons.
    Export,
}
impl Page {
    fn panel(self) -> &'static str {
        match self {
            Self::Settings => "settings",
            Self::Export => "export",
        }
    }
    /// The node whose children the form shows: the sheet marks it.
    fn shows(self, node: &Node) -> bool {
        match self {
            Self::Settings => semantic(node) == Some("settings.detail"),
            Self::Export => crate::v4_compile::is_form(node),
        }
    }
}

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

fn field_value(node: &Node) -> String {
    match node.props.get("value") {
        Some(Value::String(value)) => value.clone(),
        Some(Value::Number(value)) => number_facts(node).text(value.as_f64().unwrap_or_default()),
        _ => String::new(),
    }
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
    fn form_node(&self, of: Page, generation: u64, id: Id) -> Option<&Node> {
        let publication = self.builtins.form(of)?.publication.as_ref()?;
        (publication.generation == generation).then_some(())?;
        publication.surface.node(id)
    }

    fn form_control(
        &mut self,
        of: Page,
        generation: u64,
        id: Id,
        kind: Kind,
        value: Value,
        cx: &mut Context<Self>,
    ) {
        let Some(node) = self.form_node(of, generation, id) else {
            return;
        };
        match kind {
            Kind::Push => self.form_event(of, id, "click", EventDetail::default(), cx),
            Kind::Segmented => {
                if let Some(&child) = value
                    .as_u64()
                    .and_then(|index| node.children.get(index as usize))
                {
                    self.form_event(of, child, "click", EventDetail::default(), cx);
                }
            }
            Kind::Search => self.form_event(
                of,
                id,
                "input",
                EventDetail {
                    value: Some(value),
                    ..Default::default()
                },
                cx,
            ),
            _ => self.form_event(
                of,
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

    pub(super) fn form_event(
        &mut self,
        of: Page,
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
            .form(of)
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
                of.panel(), generation, revision, id, semantic, event, detail, false,
            )
        } else if event == "change"
            && let (Some(binding), Some(value)) = (binding, detail.value)
        {
            runtime.write(of.panel(), &binding, value)
        } else {
            return;
        };
        cx.spawn(async move |this, cx| {
            if let Ok(ticket) = ticket {
                if let Err(error) = ticket.await {
                    eprintln!("{}: {error}", of.panel());
                }
                let _ = this.update(cx, |owner, cx| owner.drain_builtins(cx));
            }
        })
        .detach();
    }
}
