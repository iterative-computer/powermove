//! What people, agents and extensions mount in the title bar: `kit` draws it,
//! here its controls become the bar's own, for the keyboard, for their menus
//! and for the menu a narrow bar folds them into.
use super::super::shared::*;
use super::{
    title_bar::{Chrome, Use, mark, ring_of},
    toolbar::{Item, spelled, with_args},
};
use crate::{
    kit::{self, BarSeat, ComponentInteraction, Kit},
    text::{TextEvent, TextField, TextKind},
};
use gpui::{prelude::*, *};
use pm_design::{
    ControlStyleRegistry, UiComponentKind, UiComponentMount, UiComponentOption, UiComponentSpec,
    is_protected_command, is_protected_ui_target,
};
use serde_json::{Map, Value};
use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap},
    rc::Rc,
};

pub(super) type Values = Rc<RefCell<Map<String, Value>>>;
/// What of the mounts is the window's: what their switches and sliders were
/// set to since, and the text fields of their inputs.
#[derive(Default)]
pub(super) struct Mounts {
    /// Whose values these are: other components start anew.
    of: BTreeMap<String, UiComponentMount>,
    pub values: Values,
    fields: HashMap<SharedString, (Entity<TextField>, Subscription)>,
}

/// A control in a mounted component, by the id `kit` draws it with.
struct Control<'a> {
    id: SharedString,
    spec: &'a UiComponentSpec,
    /// One segment of it.
    option: Option<&'a UiComponentOption>,
}
/// The options that may be shown.
fn allowed(spec: &UiComponentSpec) -> impl Iterator<Item = &UiComponentOption> {
    spec.options.iter().filter(|option| is_protected_ui_target(&option.id).is_none())
}
/// The controls of `spec` that can be used, in the order they stand.
fn controls<'a>(spec: &'a UiComponentSpec, kit: &Kit, out: &mut Vec<Control<'a>>) {
    use UiComponentKind::*;
    if is_protected_ui_target(&spec.id).is_some() {
        return;
    }
    let style = kit.bar_style(spec);
    if style.hidden {
        return;
    }
    match spec.kind {
        Row | Column | Stack | Group | Glass | Card | Section => {
            spec.children.iter().for_each(|child| controls(child, kit, out));
        }
        Segmented | TabBar if spec.options.is_empty() => {
            spec.children.iter().for_each(|child| controls(child, kit, out));
        }
        _ if style.disabled => {}
        Segmented | TabBar => out.extend(allowed(spec).map(|option| Control {
            id: format!("comp-{}-{}", spec.id, option.id).into(),
            spec,
            option: Some(option),
        })),
        Button | IconButton | Toggle | Switch | Checkbox | Slider | Input | Select | MenuButton => {
            out.push(Control { id: format!("comp-{}", spec.id).into(), spec, option: None });
        }
        Label | Badge | Icon | Divider | Spacer | Progress => {}
    }
}

/// `spec` as the bar shows it: every control says what it is under the
/// pointer, shortcuts are this keyboard's, and a section has no title there.
fn in_bar(spec: &UiComponentSpec) -> UiComponentSpec {
    let mut spec = spec.clone();
    if spec.kind == UiComponentKind::Section {
        spec.kind = UiComponentKind::Column;
    }
    if spec.icon.as_deref().is_some_and(|icon| !crate::symbol::pictured(icon)) {
        spec.icon = None;
        if spec.label.as_ref().is_none_or(String::is_empty) {
            spec.label = spec.tooltip.clone().or_else(|| Some(spec.effective_accessibility_label()));
        }
        if spec.kind == UiComponentKind::IconButton {
            spec.kind = UiComponentKind::Button;
        }
    }
    let says = spec.kind.is_interactive() && !matches!(spec.kind, UiComponentKind::Segmented | UiComponentKind::TabBar)
        || spec.kind == UiComponentKind::Icon;
    if says && spec.tooltip.is_none() {
        let label = spec.label.clone().filter(|label| !label.is_empty());
        spec.tooltip = label.or_else(|| Some(spec.effective_accessibility_label()));
    }
    spec.tooltip = spec.tooltip.as_deref().map(spelled);
    for option in &mut spec.options {
        option.tooltip = Some(spelled(option.tooltip.as_deref().unwrap_or(&option.label)));
    }
    spec.children = spec.children.iter().map(in_bar).collect();
    spec
}

/// The command of a control and its arguments as they are written, an array
/// being several.
fn command(name: Option<&str>, args: Option<&Value>) -> Option<Command> {
    let name = name.map(str::trim).filter(|name| !name.is_empty() && is_protected_command(name).is_none())?;
    let args = match args {
        None => vec![],
        Some(Value::Array(args)) => args.clone(),
        Some(one) => vec![one.clone()],
    };
    Some(Command { name: name.into(), args, token: None })
}
fn row_command(name: Option<&str>, args: Option<&Value>) -> Option<String> {
    command(name, args).as_ref().map(with_args)
}
/// What a control stands at: what it was set to, else what its mount says.
fn value<'a>(spec: &'a UiComponentSpec, values: &'a Map<String, Value>) -> Option<&'a Value> {
    kit::effective_component_state_key(spec).and_then(|key| values.get(&key)).or(spec.value.as_ref())
}
fn chosen(spec: &UiComponentSpec, option: &UiComponentOption, values: &Map<String, Value>) -> bool {
    match value(spec, values).and_then(Value::as_str) {
        Some(id) => id == option.id,
        None => option.active == Some(true),
    }
}
/// The rows of a menu or a choice.
fn options(spec: &UiComponentSpec, values: &Map<String, Value>) -> Vec<MenuEntry> {
    let choice = spec.kind != UiComponentKind::MenuButton;
    allowed(spec)
        .map(|option| {
            let name = option.command.as_deref().or(spec.command.as_deref());
            // Which one was chosen goes along, where one command does all.
            let own = match spec.kind {
                UiComponentKind::Segmented | UiComponentKind::TabBar => {
                    Some(spec.command_args.clone().unwrap_or_else(|| option.id.clone().into()))
                }
                UiComponentKind::Select => {
                    Some(kit::merge_command_args_with_value(spec.command_args.as_ref(), option.id.clone().into()))
                }
                _ => None,
            };
            let command = row_command(name, own.as_ref());
            MenuEntry {
                enabled: command.is_some() || choice,
                ..MenuEntry::item(&option.label, command.unwrap_or_default()).checked(chosen(spec, option, values))
            }
        })
        .collect()
}
/// What a mounted component is in the menu of a narrow bar. What only shows
/// something, and what has to be dragged or written in, has no row there.
pub(super) fn rows(spec: &UiComponentSpec, kit: &Kit, values: &Map<String, Value>) -> Vec<MenuEntry> {
    use UiComponentKind::*;
    let mut all = vec![];
    controls(spec, kit, &mut all);
    let mut out: Vec<MenuEntry> = vec![];
    for control in all {
        let spec = control.spec;
        let name = spec.effective_accessibility_label();
        let on = value(spec, values).and_then(Value::as_bool).unwrap_or(false);
        match spec.kind {
            Button | IconButton | Toggle | Switch | Checkbox => {
                if let Some(command) = row_command(spec.command.as_deref(), spec.command_args.as_ref()) {
                    out.push(MenuEntry::item(name, command).checked(on));
                }
            }
            Segmented | TabBar | Select | MenuButton => {
                // Its segments are one submenu.
                let first = control.option.is_none_or(|option| spec.options.first() == Some(option));
                if first {
                    out.push(MenuEntry::submenu(name, options(spec, values)));
                }
            }
            _ => {}
        }
    }
    out
}

impl Mounts {
    /// The components are `controls`' now: what was set in others is gone.
    pub fn keep(&mut self, controls: &ControlStyleRegistry) {
        if self.of != controls.components {
            self.of.clone_from(&controls.components);
            self.values.borrow_mut().clear();
            self.fields.clear();
        }
    }
}
/// Sets what a control stands at. One bound to a panel stands at whether that
/// is open, whatever was pressed.
fn set(values: &Values, key: Option<String>, value: Value) {
    if let Some(key) = key.filter(|key| !key.starts_with("panels.")) {
        values.borrow_mut().insert(key, value);
    }
}

impl Chrome {
    /// The interface's text field for an input. What was written is sent once
    /// it is done: with Return, or by going elsewhere.
    fn mounted_field(&mut self, control: &Control, kit: &Kit, window: &mut Window, cx: &mut Context<Self>) -> Entity<TextField> {
        let (id, spec) = (&control.id, control.spec);
        if let Some((field, _)) = self.mounts.fields.get(id) {
            field.update(cx, |field, _| field.set_tokens(kit.t.clone()));
            return field.clone();
        }
        let text = spec.value.as_ref().and_then(Value::as_str).unwrap_or_default().to_owned();
        let label = spec.effective_accessibility_label();
        let (ink, hint) = (kit.bar_style(spec).text_color, spec.label.clone().unwrap_or_default());
        let field = cx.new(|cx| {
            let mut field = TextField::new(TextKind::Form, &label, &text, kit.t.clone(), window, cx);
            field.set_bare(true);
            field.set_placeholder(&hint);
            field.set_ink(ink);
            field
        });
        let (name, args, mut sent) = (spec.command.clone(), spec.command_args.clone(), text);
        let heard = cx.subscribe(&field, move |this, _, event, _| {
            if let TextEvent::Committed(text) = event
                && *text != sent
            {
                sent.clone_from(text);
                let args = kit::merge_command_args_with_value(args.as_ref(), text.clone().into());
                this.run(command(name.as_deref(), Some(&args)));
            }
        });
        self.mounts.fields.insert(id.clone(), (field.clone(), heard));
        field
    }
    fn run(&self, command: Option<Command>) {
        if let Some(command) = command {
            self.send(&command.name, command.args);
        }
    }

    /// Draws a mounted component; its controls become stops of the bar.
    /// `measured` is a copy only to see how wide it is, which takes none.
    pub(super) fn mounted(
        &mut self,
        spec: &UiComponentSpec,
        measured: bool,
        kit: &Kit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let spec = in_bar(spec);
        let mut all = vec![];
        controls(&spec, kit, &mut all);
        let keyboard = window.last_input_was_keyboard();
        // By a control's id: its focus, and whether the keyboard is on it.
        let mut seats: HashMap<SharedString, (FocusHandle, bool)> = HashMap::new();
        let mut fields: HashMap<SharedString, Entity<TextField>> = HashMap::new();
        for control in all.iter().filter(|_| !measured) {
            let is = match control.spec.kind {
                UiComponentKind::Input => {
                    let field = self.mounted_field(control, kit, window, cx);
                    self.stop_at(&control.id, field.focus_handle(cx), Use::Writes);
                    fields.insert(control.id.clone(), field);
                    continue;
                }
                UiComponentKind::Slider => Use::Slides(Box::new(control.spec.clone())),
                UiComponentKind::Select => Use::Chooses(Box::new(control.spec.clone())),
                UiComponentKind::MenuButton => Use::Opens,
                _ => Use::Pressed,
            };
            let menu = match control.spec.kind {
                UiComponentKind::Select | UiComponentKind::MenuButton => {
                    options(control.spec, &self.mounts.values.borrow())
                }
                _ => vec![],
            };
            let focus = self.stop(&control.id, cx);
            let name = control.option.map(|option| option.label.clone());
            self.says(&name.unwrap_or_else(|| control.spec.effective_accessibility_label()), menu, is);
            let on = keyboard && focus.is_focused(window);
            seats.insert(control.id.clone(), (focus, on));
        }
        let (weak, places, tokens) = (cx.weak_entity(), self.places(), kit.t.clone());
        let bar = BarSeat {
            take: Rc::new(move |d, id, radius| match seats.get(id) {
                Some((focus, on)) => d
                    .relative()
                    .track_focus(focus)
                    .child(mark(places.clone(), id.to_owned().into()))
                    .children(on.then(|| ring_of(radius, &tokens))),
                None => d,
            }),
            open: Rc::new(move |id, window, cx| {
                let _ = weak.update(cx, |this, cx| this.open_stop(id, window, cx));
            }),
            round: None,
            field: Rc::new(move |id| match measured {
                true => Some(Empty.into_any_element()),
                false => fields.get(id).map(|field| field.clone().into_any_element()),
            }),
        };
        let (host, told) = (self.host.clone(), self.host.clone());
        let values = self.mounts.values.clone();
        let interaction = ComponentInteraction {
            on_command: Rc::new(move |name, args| {
                if let (Some(host), Some(command)) = (host.upgrade(), command(Some(&name), args.as_ref())) {
                    crate::telemetry::command(&name, pm_telemetry::Via::Toolbar);
                    host.borrow().send_command(&command.name, command.args);
                }
            }),
            on_value_change: Some(Rc::new(move |key, value| {
                set(&values, Some(key), value);
                if let Some(host) = told.upgrade() {
                    host.borrow().changed();
                }
            })),
            focused_input: None,
            on_focus_input: None,
            bar: Some(bar),
        };
        let state = Value::Object(self.mounts.values.borrow().clone());
        kit.render_component_interactive(&spec, &state, &interaction)
    }
    /// The menu of a choice: what is chosen there stays shown.
    pub(super) fn choose_from(
        &mut self,
        id: &str,
        menu: Vec<MenuEntry>,
        spec: &UiComponentSpec,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let values = self.mounts.values.clone();
        let key = kit::effective_component_state_key(spec);
        let ids: Vec<String> = allowed(spec).map(|option| option.id.clone()).collect();
        let (commands, rows): (Vec<String>, Vec<MenuEntry>) = menu
            .into_iter()
            .enumerate()
            .map(|(i, row)| (row.command.clone(), MenuEntry { command: i.to_string(), ..row }))
            .unzip();
        self.menu(id, rows, window, cx, move |at, this, _| {
            if let Ok(at) = at.parse::<usize>() {
                set(&values, key, ids[at].clone().into());
                this.chosen(&commands[at]);
            }
        });
    }
    /// A slider one step up or down, its value sent as when it is dragged.
    pub(super) fn slide(&mut self, spec: &UiComponentSpec, by: f64, cx: &mut Context<Self>) {
        let now = value(spec, &self.mounts.values.borrow()).cloned();
        let range = kit::parse_slider_spec_range(spec.value.as_ref(), now.as_ref());
        let step = range.step.unwrap_or((range.max - range.min) / 20.);
        let next: Value = (range.value + by * step).clamp(range.min, range.max).into();
        set(&self.mounts.values, kit::effective_component_state_key(spec), next.clone());
        let args = kit::merge_command_args_with_value(spec.command_args.as_ref(), next);
        self.run(command(spec.command.as_deref(), Some(&args)));
        cx.notify();
    }
    /// How wide each mount of `items` stands, by where it is mounted.
    pub(super) fn measure<'a>(
        &mut self,
        items: impl Iterator<Item = &'a Item>,
        kit: &Kit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> HashMap<String, f32> {
        let mut out = HashMap::new();
        for item in items {
            if let Item::Mount { target, spec, .. } = item {
                let mut copy = self.mounted(spec, true, kit, window, cx);
                let free = size(AvailableSpace::MaxContent, AvailableSpace::MaxContent);
                out.insert(target.clone(), f32::from(copy.layout_as_root(free, window, cx).width).ceil());
            }
        }
        out
    }
}
