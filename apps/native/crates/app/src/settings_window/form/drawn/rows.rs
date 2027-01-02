//! What only some pages have: typed fields, a row that opens the rows after
//! it, a value beside its button, a card's note, and ⓘ beside a name.
use super::*;
use pm_design::{Elevation, Text};
use pm_shell::{
    kit::{self, Recipes as _},
    symbol::{Weight, symbol, symbol_turned},
};

impl Draw<'_, '_> {
    /// The element of a node the page's plain parts don't draw.
    pub(super) fn row_kind(&mut self, node: &Node, style: &str) -> Option<AnyElement> {
        if node.r#type == "virtual-list" {
            return Some(self.list(node));
        }
        match style {
            "row" if metadata(node)["extensionBadge"].is_string() => return Some(self.extension(node)),
            "interfaces" => return Some(self.interfaces(node)),
            "tweakMenu" => return Some(self.tweak_menu(node)),
            "disclosureRow" => return Some(self.disclosure(node)),
            "value" => return Some(self.value(node)),
            "help" => return Some(self.help(node)),
            "note" => {
                let mut note = div().flex().flex_col().px(px(self.t.settings.row_inset));
                for &child in &node.children {
                    note = note.child(self.node(child));
                }
                return Some(note.into_any_element());
            }
            "copy" => return self.copy(node),
            _ => {}
        }
        let component = Component::of(node);
        let search = metadata(node)["search"] == Value::Bool(true);
        match component {
            Some(Component::NumberField) => Some(self.typed(node, true)),
            Some(Component::TextField) if !search => Some(self.typed(node, false)),
            Some(Component::ProgressRow) => Some(self.progress(node)),
            Some(Component::EmptyState) => Some(self.empty(node)),
            _ => None,
        }
    }

    /// A row's name with its ⓘ or ••• beside it, then what is said under it. `None`
    /// where the name has none.
    fn copy(&mut self, node: &Node) -> Option<AnyElement> {
        let help = *node
            .children
            .iter()
            .find(|id| self.surface.node(**id).is_some_and(|n| matches!(layout(n), "help" | "tweakMenu")))?;
        let (&name, said) = node.children.split_first()?;
        let gap = px(self.t.space.xs);
        let first = div()
            .flex()
            .items_center()
            .gap(gap)
            .child(self.node(name))
            .child(self.node(help));
        let mut copy = div().flex().flex_col().min_w_0().gap(gap).child(first);
        for &id in said.iter().filter(|id| **id != help) {
            copy = copy.child(self.node(id));
        }
        Some(copy.into_any_element())
    }

    /// ⓘ: resting on it says what the setting is.
    fn help(&mut self, node: &Node) -> AnyElement {
        let t = self.t;
        let words = SharedString::from(text(self.surface, node));
        let (said, tokens) = (words.clone(), t.clone());
        div()
            .id(("settings-help", node.id))
            .flex_none()
            .aria_label(words)
            .child(symbol("info.circle", t.text_size.sm, Weight::Regular, t.colors.faint, self.window))
            .tooltip(move |_, cx| {
                cx.new(|_| Help { words: said.clone(), tokens: tokens.clone() }).into()
            })
            .into_any_element()
    }

    /// A row's own value. Where the line is short a file's name fades, and
    /// keeps its extension.
    fn value(&mut self, node: &Node) -> AnyElement {
        let t = self.t;
        let words = text(self.surface, node);
        let (name, end) = match words.rsplit_once('.') {
            Some((_, end)) if !end.is_empty() && end.len() <= 5 && end.chars().all(char::is_alphanumeric)
                && !end.chars().all(|c| c.is_ascii_digit()) =>
            {
                words.split_at(words.len() - end.len() - 1)
            }
            _ => (words.as_str(), ""),
        };
        div()
            .id(("settings-value", node.id))
            .flex()
            .min_w_0()
            .max_w(px(t.settings.path_width))
            .whitespace_nowrap()
            .text_color(rgb(t.colors.secondary))
            .child(div().min_w_0().overflow_hidden().text_fade(px(t.space.lg)).child(name.to_owned()))
            .child(div().flex_none().child(end.to_owned()))
            .into_any_element()
    }

    fn progress(&mut self, node: &Node) -> AnyElement {
        let done = node.props.get("aria-valuenow").and_then(Value::as_f64).unwrap_or_default();
        div()
            .id(("settings-progress", node.id))
            .flex_none()
            .w(px(self.t.settings.progress_width))
            .role(Role::ProgressIndicator)
            .aria_label(label(node).to_owned())
            .child(kit::progress_bar(self.t, done as f32))
            .into_any_element()
    }

    /// A row that opens the rows after it, pressed anywhere.
    fn disclosure(&mut self, node: &Node) -> AnyElement {
        let (of, generation, id, t) = (self.form.of, self.generation, node.id, self.t);
        let (s, meta) = (t.settings, metadata(node));
        let open = meta["expanded"] == true;
        let part = |key: &str| meta[key].as_str().unwrap_or_default().to_owned();
        let keys = self
            .window
            .use_keyed_state(("settings-disclosure-keys", id), self.cx, |_, cx| cx.focus_handle().tab_stop(true))
            .read(self.cx)
            .clone();
        let ringed = keys.is_focused(self.window) && self.window.last_input_was_keyboard();
        let press = move |owner: &mut Controller, cx: &mut Context<Controller>| {
            owner.form_control(of, generation, id, Kind::Push, Value::Null, cx);
        };
        // One that opens a kind of extension has its tile and its count.
        let kind = meta["symbol"].as_str().filter(|_| meta["plain"] != true);
        let attention = meta["attention"].as_u64().unwrap_or(0);
        let small = |words: String, ink: u32| {
            div().flex_none().text_size(px(t.text_size.xs)).text_color(rgb(ink)).child(words)
        };
        let row = div()
            .relative()
            .flex()
            .items_center()
            .gap(px(t.space.sm))
            .min_h(px(s.row))
            .px(px(s.row_inset))
            .py(px(s.row_padding))
            .children(kind.and_then(|symbol| extensions::tile(kind_tile(symbol), t)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .when(kind.is_some(), |d| d.font_weight(FontWeight(s.heading_weight)))
                    .child(part("title")),
            )
            .when(attention > 0, |d| d.child(small(format!("{attention} needs attention"), t.colors.danger)))
            .children(meta["count"].as_u64().map(|count| small(count.to_string(), t.colors.secondary)))
            .when(kind.is_none(), |d| {
                d.child(div().flex_none().text_color(rgb(t.colors.secondary)).child(part("value")))
            })
            .child(symbol_turned(
                "chevron.right",
                t.text_size.xs,
                Weight::Semibold,
                t.colors.muted,
                if open { 90. } else { 0. },
                self.window,
            ))
            .when(ringed, |d| {
                d.child(
                    div()
                        .absolute()
                        .inset(px(t.space.xs))
                        .rounded(px(s.group_radius - t.space.xs))
                        .border(px(1.5))
                        .border_color(kit::ink(t.colors.focus, 0.7)),
                )
            });
        self.stop(id, row, keys.clone())
            .track_focus(&keys)
            .role(Role::Button)
            .aria_label(label(node).to_owned())
            .aria_expanded(open)
            .on_click(self.cx.listener(move |owner, event: &ClickEvent, _, cx| {
                // The keys are heard below, before the sheet's own.
                if !matches!(event, ClickEvent::Keyboard(_)) {
                    press(owner, cx);
                }
            }))
            .on_key_down(self.cx.listener(move |owner, event: &KeyDownEvent, window, cx| {
                let key = &event.keystroke;
                if !key.modifiers.modified() && matches!(key.key.as_str(), "space" | "enter") {
                    window.prevent_default();
                    cx.stop_propagation();
                    if !event.is_held {
                        press(owner, cx);
                    }
                }
            }))
            .into_any_element()
    }

    fn typed(&mut self, node: &Node, number: bool) -> AnyElement {
        let (of, id, generation, t) = (self.form.of, node.id, self.generation, self.t);
        let value = field_value(node);
        let window = &mut *self.window;
        let field = self.form.fields.entry(id).or_insert_with(|| {
            let kind = if number { TextKind::FormNumber } else { TextKind::Form };
            let field = self.cx.new(|cx| {
                let mut field = TextField::new(kind, label(node), &value, t.clone(), window, cx);
                if let Some(placeholder) = metadata(node)["placeholder"].as_str() {
                    field.set_placeholder(placeholder);
                }
                if number {
                    field.set_number_reader(std::rc::Rc::new(crate::v4_view::read_number));
                    field.set_unit(
                        node.props.get("unit").and_then(Value::as_str).map(|unit| unit.to_owned().into()),
                    );
                }
                // Its panel hears Return in it (a preset's name): the
                // sheet's own button must not.
                field.set_host_navigation(node.listeners.contains_key("keydown"));
                field
            });
            self.cx
                .subscribe_in(&field, window, move |owner, field, event, window, cx| {
                    owner.form_typed(of, generation, id, field, event, window, cx);
                })
                .detach();
            field
        });
        field.update(self.cx, |field, cx| {
            field.set_tokens(t.clone());
            field.set_disabled(disabled(node));
            field.set_value(&value, cx);
        });
        let focus = field.focus_handle(self.cx);
        let width = if number { t.settings.value_least } else { t.settings.filter_width };
        let field = div().w(px(width)).h(px(t.metrics.field)).child(field.clone());
        self.stop(id, field, focus).into_any_element()
    }
}

impl Controller {
    fn form_typed(
        &mut self,
        of: Page,
        generation: u64,
        id: Id,
        field: &Entity<TextField>,
        event: &TextEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(node) = self.form_node(of, generation, id) else {
            return;
        };
        let number = Component::of(node) == Some(Component::NumberField);
        let (event, value) = match event {
            TextEvent::Changed(value) => ("input", json!(value)),
            TextEvent::Committed(value) if number => {
                let Ok(value) = value.trim().parse::<f64>() else {
                    return;
                };
                ("change", json!(value))
            }
            TextEvent::Committed(value) => ("change", json!(value)),
            TextEvent::Submitted(_) => {
                let key = EventDetail { key: Some("Enter".into()), ..Default::default() };
                return self.form_event(of, id, "keydown", key, cx);
            }
            TextEvent::Key("tab") => return window.focus_next(cx),
            TextEvent::Key("backtab") => return window.focus_prev(cx),
            TextEvent::Key("escape") => return window.blur(cx),
            TextEvent::Key(key @ ("up" | "down" | "shiftUp" | "shiftDown")) if number => {
                let facts = crate::v4_compile::number_facts(node);
                let value = crate::v4_view::arrow_step(&field.read(cx).editing_text(), facts, key);
                let shown = facts.text(value);
                field.update(cx, |field, cx| field.replace_text(&shown, cx));
                ("change", json!(value))
            }
            _ => return,
        };
        self.form_event(of, id, event, EventDetail { value: Some(value), ..Default::default() }, cx);
    }
}

/// What ⓘ says, in lines of a width that reads well.
struct Help {
    words: SharedString,
    tokens: Tokens,
}
impl Render for Help {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let t = &self.tokens;
        // GPUI anchors it at the pointer: just below it.
        div().pt(px(t.space.md)).pl(px(t.space.xs)).child(
            div()
                .max_w(px(t.settings.help_width))
                .px(px(t.space.md))
                .py(px(t.space.sm))
                .rounded(px(t.radius.sm))
                .bg(rgb(t.colors.floating))
                .elevated(t, Elevation::Menu)
                .text_role(t, Text::Caption)
                .text_color(rgb(t.colors.text))
                .font_family(pm_design::TEXT_FONT)
                .child(self.words.clone()),
        )
    }
}
