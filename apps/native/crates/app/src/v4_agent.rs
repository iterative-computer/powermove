//! What an agent reads and drives in a v4 panel (get_panel_state,
//! interact_panel): the compiled tree's visible text and its controls, in tree
//! order, as main's panel tools read a panel's DOM.
use super::SurfaceView;
use crate::v4_compile::NodeView;
use gpui::{Context, Pixels, Point, Styled, canvas, prelude::*};
use pm_surface::{Id, events::EventDetail, kit::Component};
use serde_json::{Value, json};

/// One observed control. `id` stays in the app; agents see only refs.
pub struct Control {
    pub id: Id,
    pub fact: Value,
}
pub struct Target {
    pub protected: bool,
    pub editable: bool,
}
pub struct Reading {
    pub text: String,
    pub controls: Vec<Control>,
    #[cfg(test)]
    pub revision: u64,
    #[cfg(test)]
    pub generation: u64,
}
const TEXT_LIMIT: usize = 12_000;
const CONTROL_LIMIT: usize = 250;

fn clip(text: &str, limit: usize) -> String {
    text.trim().chars().take(limit).collect()
}
fn is_draggable_node(view: &NodeView) -> bool {
    view.events.drag_start
        || view.timeline_layer_drag.is_some()
        || view.timeline_scrub.is_some()
        || view.drag_item.is_some()
        || view.number.is_some()
        || matches!(
            view.component,
            Some(
                Component::Slider
                    | Component::ColorWheel
                    | Component::CurveEditor
                    | Component::EaseCurve
                    | Component::PointPad
                    | Component::GradientBar
                    | Component::RampEditor
            )
        )
}
/// A slider the extension draws itself, on a canvas or from plain boxes: a
/// slider by its role, moved with the arrow keys.
fn drawn_slider(view: &NodeView) -> bool {
    view.component.is_none()
        && view.events.key_down
        && view.ax.as_ref().is_some_and(|ax| ax.role == Some(gpui::Role::Slider))
}
fn control_kind(view: &NodeView, node_type: Option<&str>) -> &'static str {
    if drawn_slider(view) {
        return "Slider";
    }
    match view.component {
        Some(Component::Slider) => "Slider",
        Some(Component::NumberField) => "NumberInput",
        Some(Component::TextField) => "TextInput",
        Some(Component::ColourWell) => "ColourWell",
        Some(Component::PopUpButton) => "Select",
        Some(Component::Checkbox | Component::Toggle | Component::Switch) => "Toggle",
        Some(Component::SegmentedControl | Component::Segment) => "SegmentedControl",
        Some(
            Component::PushButton
            | Component::ToolbarItem
            | Component::DisclosureButton
            | Component::DisclosureGroup,
        ) => "Button",
        Some(Component::ListItem | Component::TreeItem) => "ListItem",
        Some(
            Component::ColorWheel
            | Component::CurveEditor
            | Component::EaseCurve
            | Component::PointPad
            | Component::GradientBar
            | Component::RampEditor,
        ) => "Slider",
        None if node_type == Some("textarea") => "TextArea",
        None if node_type == Some("input") => "TextInput",
        _ if view.number.is_some() => "NumberInput",
        _ if is_draggable_node(view) => "Draggable",
        _ => "Button",
    }
}
fn role_name(view: &NodeView, node_type: Option<&str>) -> String {
    match view.component {
        Some(Component::TextField | Component::NumberField) => "textbox".into(),
        Some(Component::Slider) => "slider".into(),
        Some(Component::ColourWell) => "color".into(),
        Some(Component::PopUpButton) => "select".into(),
        Some(Component::Checkbox) => "checkbox".into(),
        Some(Component::Toggle | Component::Switch) => "switch".into(),
        Some(Component::SegmentedControl) => "tablist".into(),
        Some(Component::Segment) => "tab".into(),
        Some(Component::ListItem | Component::TreeItem) => "option".into(),
        Some(Component::DisclosureButton | Component::DisclosureGroup) => "summary".into(),
        Some(Component::SecureField) => "password".into(),
        Some(
            Component::ColorWheel
            | Component::CurveEditor
            | Component::EaseCurve
            | Component::PointPad
            | Component::GradientBar
            | Component::RampEditor,
        ) => "slider".into(),
        None if matches!(node_type, Some("input" | "textarea")) => "textbox".into(),
        _ => view.ax.as_ref().and_then(|ax| ax.role).map_or_else(
            || "button".into(),
            |role| format!("{role:?}").to_lowercase(),
        ),
    }
}

impl SurfaceView {
    fn visible(&self, view: &NodeView) -> bool {
        let mut next = Some(view);
        while let Some(node) = next {
            if node.hidden {
                return false;
            }
            next = node.parent.and_then(|id| self.prepared.node(id));
        }
        true
    }
    fn descendant_text(&self, id: Id, out: &mut String) {
        let Some(view) = self.prepared.node(id) else {
            return;
        };
        if view.hidden {
            return;
        }
        if let Some(text) = &view.text {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(text);
        }
        for child in &view.children {
            self.descendant_text(*child, out);
        }
    }
    /// A bounds probe for an agent-relevant node so `agent_read` and
    /// `agent_target` always observe laid-out panel-relative rects.
    pub(super) fn probe(&self, id: Id) -> Option<gpui::AnyElement> {
        let view = self.prepared.node(id)?;
        let relevant = self.is_control(view)
            || view.component == Some(Component::SecureField)
            || !self.prop(id, "href").is_null();
        if !relevant {
            return None;
        }
        let targets = self.targets.clone();
        Some(
            canvas(
                move |bounds, _, _| {
                    targets.borrow_mut().insert(id, bounds);
                },
                |_, _, _, _| {},
            )
            .absolute()
            .inset_0()
            .into_any_element(),
        )
    }
    /// Turns bounds recording on for the next draw (and off after it).
    pub fn set_probing(&mut self, on: bool) {
        if on {
            self.targets.borrow_mut().clear();
        }
        self.probing = on;
    }
    /// Current surface revision and realm generation for stale-reference checks.
    pub fn agent_revision(&self) -> (u64, u64) {
        (
            self.publication.surface.revision(),
            self.publication.generation,
        )
    }
    fn stale_error_message(&self, expected_revision: Option<u64>) -> String {
        let (current_revision, generation) = self.agent_revision();
        let panel_id = &self.publication.panel;
        match expected_revision {
            Some(expected) => format!(
                "STALE: control reference revision mismatch for panel {panel_id:?} (expectedRevision={expected}, currentRevision={current_revision}, generation={generation}). Hint: call pm.panels.state({{ panelId: {panel_id:?} }}) to refresh control refs and rect bounds."
            ),
            None => format!(
                "STALE: control reference is stale for panel {panel_id:?} (currentRevision={current_revision}, generation={generation}). Hint: call pm.panels.state({{ panelId: {panel_id:?} }}) to refresh control refs and rect bounds."
            ),
        }
    }
    /// The innermost recorded control under a window point.
    fn under(&self, at: Point<Pixels>) -> Option<(Id, gpui::Bounds<Pixels>)> {
        self.targets
            .borrow()
            .iter()
            .filter(|(id, b)| {
                b.contains(&at) && self.prepared.node(**id).is_some_and(|view| self.visible(view))
            })
            .min_by(|(_, a), (_, b)| {
                (f32::from(a.size.width) * f32::from(a.size.height))
                    .total_cmp(&(f32::from(b.size.width) * f32::from(b.size.height)))
            })
            .map(|(id, bounds)| (*id, *bounds))
    }
    /// The control a comment at a window point is about: its id in the
    /// panel, what it is called and where it is.
    pub fn comment_target(&self, at: Point<Pixels>) -> Option<(Option<String>, String, gpui::Bounds<Pixels>)> {
        let (id, bounds) = self.under(at)?;
        let view = self.prepared.node(id)?;
        let semantic = view.semantic.as_ref().map(|id| id.to_string());
        Some((semantic, clip(self.label_of(view).trim(), 120), bounds))
    }
    /// Where the control with that id was last drawn.
    pub fn control_bounds(&self, semantic: &str) -> Option<gpui::Bounds<Pixels>> {
        let id = *self.prepared.semantics.get(semantic)?;
        self.prepared.node(id).filter(|view| self.visible(view))?;
        self.targets.borrow().get(&id).copied()
    }
    /// What lies under a window point: the innermost recorded control, and
    /// whether it (or a link around it) is protected, and whether it edits text.
    pub fn agent_target(&self, at: Point<Pixels>) -> Option<Target> {
        let (id, _) = self.under(at)?;
        let view = self.prepared.node(id)?;
        let node_type = self.node_type(view.id);
        let mut linked = false;
        let mut next = Some(view);
        while let Some(node) = next {
            linked |= !self.prop(node.id, "href").is_null();
            next = node.parent.and_then(|p| self.prepared.node(p));
        }
        Some(Target {
            protected: view.disabled || view.component == Some(Component::SecureField) || linked,
            editable: matches!(
                view.component,
                Some(Component::TextField | Component::NumberField)
            ) || view.number.is_some()
                || matches!(node_type, Some("input" | "textarea")),
        })
    }
    fn node_type(&self, id: Id) -> Option<&str> {
        self.publication
            .surface
            .node(id)
            .map(|node| node.r#type.as_str())
    }
    fn is_control(&self, view: &NodeView) -> bool {
        !view.is_plain_text
            && view.native.is_none()
            && (view.events.click
                || view.events.double_click
                || view.binding.is_some()
                || view.number.is_some()
                || is_draggable_node(view)
                || drawn_slider(view)
                || matches!(self.node_type(view.id), Some("input" | "textarea"))
                || matches!(
                    view.component,
                    Some(
                        Component::TextField
                            | Component::NumberField
                            | Component::Slider
                            | Component::ColourWell
                            | Component::PopUpButton
                            | Component::Checkbox
                            | Component::Toggle
                            | Component::Switch
                            | Component::SegmentedControl
                            | Component::Segment
                            | Component::PushButton
                            | Component::ToolbarItem
                            | Component::DisclosureButton
                            | Component::ListItem
                            | Component::TreeItem
                            | Component::ColorWheel
                            | Component::CurveEditor
                            | Component::EaseCurve
                            | Component::PointPad
                            | Component::GradientBar
                            | Component::RampEditor
                    )
                ))
    }
    fn prop(&self, id: Id, key: &str) -> Value {
        self.publication
            .surface
            .node(id)
            .and_then(|node| node.props.get(key).cloned())
            .unwrap_or(Value::Null)
    }
    fn options(&self, id: Id) -> Vec<Value> {
        self.offered_rows(id)
            .as_ref()
            .and_then(Value::as_array)
            .map(|options| {
                options
                    .iter()
                    .map(|option| {
                        let value = option_value(option);
                        json!({"value":option_text(value),
                            "label":option.get("label").and_then(Value::as_str).map_or_else(|| option_text(value), str::to_owned),
                            "disabled":option["disabled"] == true})
                    })
                    .collect()
            })
            .unwrap_or_default()
    }
    /// The visible text and controls, as main's `readPanel` reports them.
    pub fn agent_read(&self) -> Reading {
        let mut text = String::new();
        let mut controls = Vec::new();
        let mut stack = vec![0];
        while let Some(id) = stack.pop() {
            let Some(view) = self.prepared.node(id) else {
                continue;
            };
            if view.hidden {
                continue;
            }
            if let Some(t) = &view.text
                && text.len() < TEXT_LIMIT
            {
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(t);
            }
            if controls.len() < CONTROL_LIMIT
                && self.is_control(view)
                && view.component != Some(Component::SecureField)
            {
                controls.push(self.control(view));
            }
            stack.extend(view.children.iter().rev());
        }
        #[cfg(test)]
        let (revision, generation) = self.agent_revision();
        Reading {
            text: clip(&text, TEXT_LIMIT),
            controls,
            #[cfg(test)]
            revision,
            #[cfg(test)]
            generation,
        }
    }
    fn control_rect(&self, id: Id) -> Option<Value> {
        let bounds = self.targets.borrow().get(&id).copied()?;
        let origin = self.origin.get();
        let header_offset = if self.has_header() {
            self.table.tokens.metrics.header
        } else {
            0.0
        };
        let x = f32::from(bounds.origin.x - origin.x).max(0.0);
        let y = (f32::from(bounds.origin.y - origin.y) + header_offset).max(0.0);
        let width = f32::from(bounds.size.width).max(0.0);
        let height = f32::from(bounds.size.height).max(0.0);
        Some(json!({
            "x": x,
            "y": y,
            "width": width,
            "height": height,
        }))
    }
    fn control_actions(&self, view: &NodeView, node_type: Option<&str>) -> Vec<&'static str> {
        let mut actions = Vec::new();
        if drawn_slider(view) {
            return vec!["press"];
        }
        match view.component {
            Some(Component::PopUpButton) => {
                actions.push("select");
                actions.push("press");
            }
            Some(Component::TextField) => {
                actions.push("fill");
                actions.push("press");
            }
            Some(Component::NumberField) => {
                actions.push("fill");
                actions.push("press");
                actions.push("drag");
            }
            Some(Component::Slider) => {
                actions.push("fill");
                actions.push("drag");
            }
            Some(Component::ColourWell) => {
                actions.push("pointer");
            }
            Some(
                Component::ColorWheel
                | Component::CurveEditor
                | Component::EaseCurve
                | Component::PointPad
                | Component::GradientBar
                | Component::RampEditor,
            ) => {
                actions.push("drag");
            }
            _ => {
                if matches!(node_type, Some("input" | "textarea")) {
                    actions.push("fill");
                    actions.push("press");
                } else {
                    if view.events.click
                        || view.events.double_click
                        || matches!(
                            view.component,
                            Some(
                                Component::PushButton
                                    | Component::ToolbarItem
                                    | Component::Checkbox
                                    | Component::Toggle
                                    | Component::Switch
                                    | Component::Segment
                                    | Component::SegmentedControl
                                    | Component::DisclosureButton
                                    | Component::ListItem
                                    | Component::TreeItem
                            )
                        )
                    {
                        actions.push("click");
                    }
                    if view.number.is_some() {
                        actions.push("fill");
                    }
                    if is_draggable_node(view) {
                        actions.push("drag");
                    }
                }
            }
        }
        if actions.is_empty() {
            actions.push("click");
        }
        actions
    }
    /// What a control is called.
    fn label_of(&self, view: &NodeView) -> String {
        view.ax
            .as_ref()
            .and_then(|ax| ax.label.clone())
            .or_else(|| view.title.clone())
            .map(|s| s.to_string())
            .or_else(|| {
                self.prop(view.id, "placeholder")
                    .as_str()
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| {
                let mut out = String::new();
                self.descendant_text(view.id, &mut out);
                out
            })
    }
    fn control(&self, view: &NodeView) -> Control {
        let ax = view.ax.as_ref();
        let node_type = self.node_type(view.id);
        let disabled = view.disabled || ax.is_some_and(|ax| ax.disabled);
        let label = self.label_of(view);
        let kind = control_kind(view, node_type);
        let draggable = is_draggable_node(view);
        let mut fact = json!({
            "role": role_name(view, node_type),
            "kind": kind,
            "label": clip(&label, 300),
            "disabled": disabled,
            "interactive": !disabled,
            "draggable": draggable,
            "actions": self.control_actions(view, node_type),
        });
        if let Some(rect) = self.control_rect(view.id) {
            fact["rect"] = rect;
        }
        if let Some(semantic) = &view.semantic {
            fact["semantic"] = json!(semantic.as_str());
        }
        if let Some(drag_item) = view
            .drag_item
            .as_ref()
            .or(view.timeline_layer_drag.as_ref())
        {
            fact["dragItem"] = json!(drag_item.as_str());
        }
        if node_type == Some("textarea") {
            fact["multiline"] = json!(true);
        }
        let field = matches!(
            view.component,
            Some(
                Component::TextField
                    | Component::NumberField
                    | Component::Slider
                    | Component::ColourWell
                    | Component::PopUpButton
                    | Component::SegmentedControl
            )
        ) || view.number.is_some()
            || matches!(node_type, Some("input" | "textarea"));
        if field {
            let value = match (view.number, ax.and_then(|ax| ax.value.clone())) {
                (Some(number), _) => number.text(number.value),
                (None, Some(value)) => value.to_string(),
                (None, None) => option_text(&self.prop(view.id, "value")),
            };
            fact["value"] = json!(clip(&value, 2000));
        }
        if let Some(number) = view.number {
            if number.min.is_finite() {
                fact["min"] = json!(number.min);
            }
            if number.max.is_finite() {
                fact["max"] = json!(number.max);
            }
            if number.step.is_finite() && number.step > 0.0 {
                fact["step"] = json!(number.step);
            }
        }
        if drawn_slider(view) {
            for (key, prop) in [("value", "aria-valuenow"), ("min", "aria-valuemin"), ("max", "aria-valuemax")] {
                if let Some(number) = self.prop(view.id, prop).as_f64() {
                    fact[key] = json!(number);
                }
            }
        }
        if view.component == Some(Component::PopUpButton) {
            fact["options"] = json!(self.options(view.id));
        }
        if let Some(checked) = self
            .prop(view.id, "checked")
            .as_bool()
            .or_else(|| ax.and_then(|ax| ax.selected))
            .filter(|_| {
                matches!(
                    view.component,
                    Some(Component::Checkbox | Component::Toggle | Component::Switch)
                )
            })
        {
            fact["checked"] = json!(checked);
        }
        Control { id: view.id, fact }
    }
    /// A person typing: the field shows the text, `input` listeners see it,
    /// then the edit commits (main sets the value, then input and change).
    fn fill(&mut self, id: Id, text: &str, value: Value, cx: &mut Context<Self>) {
        if let Some(field) = self.fields.get(&id).cloned() {
            field.update(cx, |f, cx| f.set_value(text, cx));
        }
        let listeners = self
            .publication
            .surface
            .node(id)
            .map(|n| {
                (
                    n.listeners.contains_key("input"),
                    n.listeners.contains_key("change"),
                )
            })
            .unwrap_or_default();
        if listeners.0 {
            let detail = EventDetail {
                value: Some(json!(text)),
                ..Default::default()
            };
            self.send(id, "input", detail, cx);
        }
        // A bound field also keeps the typed text in its model, as it does
        // while a person edits, so the field shows what was filled.
        if listeners.1
            && let Some(binding) = self.prop(id, "binding").as_str().map(str::to_owned)
        {
            let ticket = self
                .runtime
                .write(&self.publication.panel, &binding, value.clone());
            self.run(ticket, cx);
        }
        self.change(id, value, cx);
    }
    pub fn agent_has(&self, id: Id) -> bool {
        self.prepared
            .node(id)
            .is_some_and(|view| self.visible(view) && self.is_control(view))
    }
    /// interact_panel's click, fill, select and press, with main's refusals.
    pub fn agent_act(
        &mut self,
        id: Id,
        args: &Value,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if let Some(expected) = args
            .get("expectedRevision")
            .or_else(|| args.get("revision"))
            .and_then(Value::as_u64)
            && expected != self.publication.surface.revision()
        {
            return Err(self.stale_error_message(Some(expected)));
        }
        let view = self
            .prepared
            .node(id)
            .ok_or_else(|| self.stale_error_message(None))?;
        if view.disabled || view.component == Some(Component::SecureField) {
            return Err("This control is protected or disabled.".into());
        }
        // A control that acts on the person's own screen (Capture Window)
        // answers their own click or key only.
        if self.prop(id, "metadata")["userGestureOnly"].as_bool() == Some(true) {
            return Err("This control works only when the person clicks it.".into());
        }
        let component = view.component;
        let number = view.number;
        let node_type = self.node_type(id).map(str::to_owned);
        let text = |key: &str| args[key].as_str().map(str::to_owned);
        match args["action"].as_str() {
            // A click lands where a person's would; pop-ups and colour wells
            // open native pickers, which the select action replaces.
            Some("click") => match component {
                Some(Component::PopUpButton | Component::ColourWell) => {
                    return Err(
                        "Use select for pop-up menus; colour wells need computer_use_panel.".into(),
                    );
                }
                _ => self.activate(id, EventDetail::default(), window, cx),
            },
            Some("fill") => {
                let value = text("value")
                    .filter(|v| v.chars().count() <= 10_000)
                    .ok_or("Supply text up to 10000 characters.")?;
                match (component, number, node_type.as_deref()) {
                    (_, Some(_), _) | (Some(Component::NumberField), _, _) => {
                        let n = value
                            .trim()
                            .parse::<f64>()
                            .map_err(|_| "Choose an editable text or numeric field.")?;
                        self.fill(id, &value, json!(n), cx);
                    }
                    (Some(Component::TextField), _, _)
                    | (None, _, Some("input" | "textarea")) => {
                        self.fill(id, &value, json!(value), cx);
                    }
                    _ => return Err("Choose an editable text or numeric field.".into()),
                }
            }
            Some("select") => {
                let wanted = text("value").unwrap_or_default();
                let offered = self.offered_rows(id);
                let options = offered.as_ref().and_then(Value::as_array);
                let chosen = options
                    .into_iter()
                    .flatten()
                    .filter(|o| o["disabled"] != true)
                    .map(option_value)
                    .find(|v| option_text(v) == wanted)
                    .cloned()
                    .filter(|_| component == Some(Component::PopUpButton))
                    .ok_or("Choose an enabled option value from get_panel_state.")?;
                self.change(id, chosen, cx);
            }
            Some("press") => {
                if !matches!(
                    component,
                    Some(Component::TextField | Component::NumberField | Component::PopUpButton)
                ) && !matches!(node_type.as_deref(), Some("input" | "textarea"))
                    && !drawn_slider(view)
                {
                    return Err(
                        "Use click for buttons; key presses require a panel text or select field."
                            .into(),
                    );
                }
                let key = text("key").filter(|k| {
                    [
                        "Enter",
                        "Escape",
                        "ArrowUp",
                        "ArrowDown",
                        "ArrowLeft",
                        "ArrowRight",
                        " ",
                    ]
                    .contains(&k.as_str())
                });
                let key = key.ok_or("Unsupported panel key.")?;
                for event in ["keydown", "keyup"] {
                    let detail = EventDetail {
                        key: Some(key.clone()),
                        ..Default::default()
                    };
                    self.send(id, event, detail, cx);
                }
            }
            _ => return Err("Unknown panel action.".into()),
        }
        Ok(())
    }
}
/// Kit options are `{value|v, label}` objects or bare values.
fn option_value(option: &Value) -> &Value {
    option
        .get("value")
        .or_else(|| option.get("v"))
        .unwrap_or(option)
}
fn option_text(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod v4_agent_tests {
    use super::*;
    use crate::v4_view::Natives;
    use gpui::{Bounds, point, px, size};
    use pm_builtins::Builtins;
    use pm_kernel::{KernelActor, KernelConfig, OpenSource};
    use pm_surface::{Commit, Listener, Listeners, Op, Surface};
    use std::sync::Arc;

    #[gpui::test]
    fn agent_read_reports_rects_control_kinds_draggable_and_actionable_stale_errors(
        cx: &mut gpui::TestAppContext,
    ) {
        let actor = KernelActor::spawn(KernelConfig::default());
        let kernel = actor.handle();
        let project = pm_model::json::parse(
            r##"{"id":"P","compId":"C","name":"S","w":1920,"h":1080,"fps":30,"dur":10,"bg":"#000000","assets":{},"comps":{},"layers":[]}"##,
        )
        .unwrap();
        kernel
            .open("P", OpenSource::Untitled(project))
            .wait()
            .unwrap()
            .unwrap();
        let runtime = Arc::new(Builtins::new(kernel, "P", || {}).unwrap());

        let mut surface = Surface::default();
        let props = |v: Value| serde_json::from_value(v).unwrap();
        let listen = |event: &str| -> Listeners {
            Listeners::from([(event.to_owned(), Listener::default())])
        };
        surface
            .apply(Commit {
                base_revision: 0,
                ops: vec![
                    Op::Create {
                        id: 1,
                        r#type: "button".into(),
                    },
                    Op::SetProps {
                        id: 1,
                        patch: props(json!({
                            "id": "btn-1",
                            "label": "Apply",
                            "data-pm-component": "push-button"
                        })),
                    },
                    Op::SetListeners {
                        id: 1,
                        flags: listen("click"),
                    },
                    Op::InsertBefore {
                        parent: 0,
                        id: 1,
                        before: None,
                    },
                    Op::Create {
                        id: 2,
                        r#type: "input".into(),
                    },
                    Op::SetProps {
                        id: 2,
                        patch: props(json!({
                            "id": "slider-1",
                            "control": "slider",
                            "label": "Amount",
                            "value": 50,
                            "min": 0,
                            "max": 100,
                            "step": 1,
                            "data-pm-component": "slider"
                        })),
                    },
                    Op::InsertBefore {
                        parent: 0,
                        id: 2,
                        before: None,
                    },
                    Op::Create {
                        id: 3,
                        r#type: "textarea".into(),
                    },
                    Op::SetProps {
                        id: 3,
                        patch: props(json!({
                            "id": "notes-1",
                            "label": "Notes",
                            "value": "Hello"
                        })),
                    },
                    Op::InsertBefore {
                        parent: 0,
                        id: 3,
                        before: None,
                    },
                    Op::Create {
                        id: 4,
                        r#type: "div".into(),
                    },
                    Op::SetProps {
                        id: 4,
                        patch: props(json!({
                            "id": "swatch-1",
                            "label": "Tint",
                            "value": "#FF0000",
                            "data-pm-component": "colour-well"
                        })),
                    },
                    Op::InsertBefore {
                        parent: 0,
                        id: 4,
                        before: None,
                    },
                    Op::Create {
                        id: 5,
                        r#type: "div".into(),
                    },
                    Op::SetProps {
                        id: 5,
                        patch: props(json!({
                            "id": "drag-row",
                            "label": "Clip 1",
                            "metadata": { "item": "clip-1" }
                        })),
                    },
                    Op::SetListeners {
                        id: 5,
                        flags: listen("dragstart"),
                    },
                    Op::InsertBefore {
                        parent: 0,
                        id: 5,
                        before: None,
                    },
                    Op::Create {
                        id: 6,
                        r#type: "button".into(),
                    },
                    Op::SetProps {
                        id: 6,
                        patch: props(json!({
                            "id": "agent-capture",
                            "label": "Capture Window",
                            "data-pm-component": "push-button",
                            "metadata": { "symbol": "composer.capture", "userGestureOnly": true }
                        })),
                    },
                    Op::SetListeners {
                        id: 6,
                        flags: listen("click"),
                    },
                    Op::InsertBefore {
                        parent: 0,
                        id: 6,
                        before: None,
                    },
                    Op::Create { id: 7, r#type: "canvas".into() },
                    Op::SetProps {
                        id: 7,
                        patch: props(json!({
                            "id": "lid", "label": "Lid", "role": "slider",
                            "aria-valuenow": 98.5, "aria-valuemin": 0, "aria-valuemax": 130
                        })),
                    },
                    Op::SetListeners { id: 7, flags: listen("keydown") },
                    Op::InsertBefore { parent: 0, id: 7, before: None },
                ],
            })
            .unwrap();

        let pub_ = pm_builtins::Publication {
            panel: "inspector".into(),
            generation: 3,
            surface: Arc::new(surface),
        };
        let tokens = pm_design::Tokens::new(
            pm_design::Scheme::Dark,
            pm_design::Accessibility {
                reduce_transparency: false,
                increase_contrast: false,
                reduce_motion: false,
            },
        );
        let (view, vcx) = cx.add_window_view(|window, cx| {
            SurfaceView::new(runtime.clone(), pub_, tokens, Natives::default(), window, cx)
        });
        let (reading, act_err) = vcx.update(|window, cx| {
            view.update(cx, |v, cx| {
                v.targets.borrow_mut().insert(
                    1,
                    Bounds::new(point(px(12.), px(40.)), size(px(80.), px(24.))),
                );
                v.targets.borrow_mut().insert(
                    2,
                    Bounds::new(point(px(12.), px(72.)), size(px(120.), px(20.))),
                );
                let reading = v.agent_read();
                let act_err = v
                    .agent_act(999, &json!({ "action": "click" }), window, cx)
                    .unwrap_err();
                // The agent can't open a capture of the person's screen.
                for action in ["click", "press"] {
                    let refused = v
                        .agent_act(6, &json!({ "action": action, "key": "Enter" }), window, cx)
                        .unwrap_err();
                    assert!(refused.contains("only when the person clicks"), "{refused}");
                }
                // A slider the extension drew itself moves with the arrows.
                v.agent_act(7, &json!({ "action": "press", "key": "ArrowRight" }), window, cx).unwrap();
                (reading, act_err)
            })
        });

        assert_eq!(reading.revision, 1);
        assert_eq!(reading.generation, 3);
        assert_eq!(reading.controls.len(), 7);
        assert_eq!(reading.controls[0].fact["kind"], "Button");
        assert_eq!(reading.controls[0].fact["rect"]["width"], 80.0);
        assert_eq!(reading.controls[1].fact["kind"], "Slider");
        assert_eq!(reading.controls[1].fact["draggable"], true);
        assert_eq!(reading.controls[2].fact["kind"], "TextArea");
        assert_eq!(reading.controls[2].fact["multiline"], true);
        assert_eq!(reading.controls[3].fact["kind"], "ColourWell");
        assert_eq!(reading.controls[4].fact["kind"], "Draggable");
        assert_eq!(reading.controls[4].fact["dragItem"], "clip-1");

        let lid = &reading.controls[6].fact;
        assert_eq!((&lid["kind"], &lid["label"]), (&json!("Slider"), &json!("Lid")));
        assert_eq!((&lid["value"], &lid["min"], &lid["max"]), (&json!(98.5), &json!(0.), &json!(130.)));
        assert_eq!(lid["actions"], json!(["press"]));

        assert!(act_err.contains("STALE"));
        assert!(act_err.contains("currentRevision=1"));
        assert!(act_err.contains("pm.panels.state"));

        runtime.close();
        actor.shutdown();
    }
}
