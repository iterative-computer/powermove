//! A sheet as it is drawn: its title, its rows on cards, and its buttons. The
//! title and the buttons stay; what doesn't fit between them is scrolled to.
//! Whatever the person does is in the model before the owner hears its id.
use super::layer::Card;
use crate::dialogs::sheet_layout::native::*;
use gpui::{prelude::*, *};
use pm_design::{Elevation, Text, Tokens, motion::Preset};
use pm_shell::{
    kit::Recipes,
    motion::{Motion, animate},
    native_control::{ControlSpec, Kind, NativeControl},
    text::{TextEvent, TextField, TextKind},
};
use serde_json::{Value, json};
use std::{collections::BTreeMap, rc::Rc};

/// The ring round a chosen picture; as much is between them.
const RING: f32 = 2.;

/// The control that shows a part, and which of its settings it shows.
struct Held {
    view: Shows,
    set: u64,
    enabled: bool,
    symbol: Option<(&'static str, bool)>,
}
enum Shows {
    Field(Entity<TextField>),
    Control(Entity<NativeControl>),
    /// Drawn from the model; it has the keyboard as one.
    Pictures(FocusHandle),
}
pub struct SheetView {
    model: Shared,
    tokens: Tokens,
    held: BTreeMap<String, Held>,
    focus: FocusHandle,
    scroll: ScrollHandle,
    motion: Motion<u64>,
    send: Rc<dyn Fn(String)>,
}
impl SheetView {
    /// `first` starts with the keyboard, its text selected.
    pub fn new(
        model: Shared,
        first: Option<String>,
        send: Rc<dyn Fn(String)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (handle, view) = (window.window_handle(), cx.weak_entity());
        model.on_change(move || {
            let view = view.clone();
            super::layer::later(move |cx| {
                let _ = handle.update(cx, |_, window, cx| {
                    view.update(cx, |view, cx| view.sync(window, cx))
                });
            });
        });
        let tokens = model.read(|m| m.tokens.clone());
        let mut view = Self {
            model,
            tokens,
            held: BTreeMap::new(),
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            motion: Motion::default(),
            send,
        };
        // Who asked for the keyboard before the sheet stood: the sheet itself
        // takes it once it does.
        let first = first.or_else(|| view.model.write(|m| m.enter.take()));
        view.sync(window, cx);
        if let Some(first) = first {
            cx.defer_in(window, move |view, window, cx| view.enter(&first, window, cx));
        }
        view
    }
    /// Makes the controls there are none of yet, and shows what the owner set.
    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let parts = self.model.read(|m| m.parts.clone());
        for (id, part) in &parts {
            let symbol = match &part.control {
                Control::Button { symbol, .. } => *symbol,
                _ => None,
            };
            let Some(held) = self.held.get_mut(id).filter(|held| held.symbol == symbol) else {
                // A button shows another symbol by being another button.
                let had = self.held.get(id).is_some_and(|h| h.focus(cx).is_focused(window));
                let view = self.show(id, part, window, cx);
                let held = Held { view, set: part.set, enabled: part.enabled, symbol };
                if had {
                    held.focus(cx).focus(window, cx);
                }
                self.held.insert(id.clone(), held);
                continue;
            };
            if (held.set, held.enabled) == (part.set, part.enabled) {
                continue;
            }
            let set = held.set != part.set;
            (held.set, held.enabled) = (part.set, part.enabled);
            match &held.view {
                Shows::Field(field) => field.update(cx, |field, cx| {
                    field.set_disabled(!part.enabled);
                    if set && let Some(text) = part.control.text() {
                        field.replace_text(text, cx);
                    }
                    cx.notify();
                }),
                Shows::Control(control) => {
                    let (value, options) = said(&part.control);
                    control.update(cx, |control, cx| control.update(&value, &options, !part.enabled, cx));
                }
                Shows::Pictures(_) => {}
            }
        }
        if let Some(id) = self.model.write(|m| m.enter.take()) {
            self.enter(&id, window, cx);
        }
        cx.notify();
    }
    fn show(&self, id: &str, part: &Part, window: &mut Window, cx: &mut Context<Self>) -> Shows {
        let t = &self.tokens;
        let (kind, text) = match &part.control {
            Control::Text { value, .. } => (TextKind::Form, value),
            Control::Number(value) => (TextKind::FormNumber, value),
            Control::Editor { value, .. } => (TextKind::Multiline, value),
            Control::Pictures { .. } => return Shows::Pictures(cx.focus_handle()),
            _ => return Shows::Control(self.control(id, part, window, cx)),
        };
        let field = cx.new(|cx| {
            let mut field = TextField::new(kind, &part.label, text, t.clone(), window, cx);
            field.set_disabled(!part.enabled);
            if let Some(placeholder) = &part.placeholder {
                field.set_placeholder(placeholder);
            }
            match &part.control {
                Control::Text { secure: true, .. } => field.set_password(true),
                // What is no number stands as typed: the sheet says what is
                // wrong with it, and a duration may be a timecode.
                Control::Number(_) => {
                    field.set_number_reader(Rc::new(|typed, _| Some(typed.trim().to_owned())))
                }
                Control::Editor { code, .. } => {
                    field.set_fill(true);
                    if *code {
                        field.set_code(pm_design::CODE_FONT);
                    }
                    field.set_bare(true);
                }
                _ => {}
            }
            field
        });
        let name = id.to_owned();
        cx.subscribe(&field, move |this, _, event, _| {
            let (text, action) = match event {
                TextEvent::Changed(text) => (text, format!("changed:{name}")),
                TextEvent::Committed(text) => (text, name.clone()),
                _ => return,
            };
            this.model.write(|m| {
                if let Some(shown) = m.parts.get_mut(&name).and_then(|part| part.control.text_mut()) {
                    shown.clone_from(text);
                }
            });
            (this.send)(action);
        })
        .detach();
        Shows::Field(field)
    }
    fn control(&self, id: &str, part: &Part, window: &mut Window, cx: &mut Context<Self>) -> Entity<NativeControl> {
        let t = &self.tokens;
        let (value, options) = said(&part.control);
        let (mut default, mut symbol, mut tint) = (false, None, None);
        let mut label = part.label.as_str();
        let kind = match &part.control {
            Control::Popup { .. } => Kind::Popup,
            Control::Switch(_) => Kind::Switch,
            Control::Radio { title, .. } => {
                label = title;
                Kind::Radio
            }
            Control::Segments { .. } => Kind::Segmented,
            Control::Colour(_) => Kind::Well,
            Control::Button { title, symbol: shown, default: first, .. } => {
                default = *first;
                if let Some((name, on)) = *shown {
                    symbol = Some(name);
                    tint = Some(if on { t.colors.accent } else { t.colors.secondary });
                }
                label = title;
                Kind::Push
            }
            Control::Text { .. } | Control::Number(_) | Control::Editor { .. } | Control::Pictures { .. } => unreachable!(),
        };
        let control = cx.new(|cx| {
            let spec = ControlSpec {
                kind,
                label,
                identifier: id,
                value: &value,
                options,
                disabled: !part.enabled,
                default,
                destructive: false,
                inline: false,
                quiet: false,
                pull: false,
                tint,
                symbol,
                glass: false,
                well: false,
            };
            let mut control = NativeControl::new(spec, t, window, cx);
            if symbol.is_some() {
                control.borderless();
                control.describe(&part.label);
            }
            control
        });
        let name = id.to_owned();
        cx.subscribe(&control, move |this, _, value: &Value, cx| this.chosen(&name, value, cx)).detach();
        control
    }
    /// A choice made or a button pressed.
    fn chosen(&mut self, id: &str, value: &Value, cx: &mut Context<Self>) {
        self.model.write(|m| {
            let Some(part) = m.parts.get_mut(id) else { return };
            match &mut part.control {
                Control::Popup { selected, .. } => {
                    *selected = value.as_u64().map_or(*selected, |at| at as usize);
                }
                Control::Switch(on) => *on = value == true,
                Control::Segments { chosen, .. } => *chosen = value.as_u64().map(|at| at as usize),
                Control::Colour(rgb) => *rgb = value.as_str().and_then(super::hex_colour).or(*rgb),
                Control::Radio { .. } => {
                    // A sheet's radios are one choice.
                    for (other, part) in &mut m.parts {
                        if let Control::Radio { on, .. } = &mut part.control {
                            *on = other == id;
                            part.set += 1;
                        }
                    }
                }
                _ => {}
            }
        });
        (self.send)(id.to_owned());
        // The radios beside it, and the rows its owner now shows.
        let sync = self.model.clone();
        cx.defer(move |_| sync.change(|_| {}));
    }
    /// The parts that take the keyboard, in reading order.
    fn order(&self) -> Vec<String> {
        self.model.read(|m| {
            let mut order = Vec::from_iter(m.title_control.clone());
            for item in &m.items {
                match item {
                    Item::Row(row) if !row.hidden => {
                        order.extend(row.controls.iter().cloned());
                        if let Some(Unit::Button(id)) = &row.unit {
                            order.push(id.clone());
                        }
                    }
                    Item::Editor(id) => order.push(id.clone()),
                    Item::Pictures { under, beside, .. } => order.extend([beside.clone(), under.clone()]),
                    _ => {}
                }
            }
            order.extend(m.footer.1.iter().chain(&m.footer.0).cloned());
            order.retain(|id| m.parts.get(id).is_some_and(|part| part.enabled));
            order
        })
    }
    fn focused(&self, window: &Window, cx: &App) -> Option<String> {
        let (id, _) = self.held.iter().find(|(_, held)| held.focus(cx).contains_focused(window, cx))?;
        Some(id.clone())
    }
    /// Gives `id` the keyboard; a field's text is selected.
    fn enter(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(held) = self.held.get(id) else { return };
        match &held.view {
            Shows::Field(field) => field.update(cx, |field, cx| field.begin_editing_selecting_all(cx)),
            Shows::Control(_) | Shows::Pictures(_) => held.focus(cx).focus(window, cx),
        }
    }
    /// Scrolls to the row of `id`, with the one past it clear of the fade.
    fn reveal(&self, id: &str, back: bool) {
        let place = self.model.read(|m| {
            let shown = m.items.iter().filter(|item| !matches!(item, Item::Row(row) if row.hidden));
            let place = shown.clone().position(|item| match item {
                Item::Row(row) => {
                    row.controls.iter().any(|control| control == id)
                        || matches!(&row.unit, Some(Unit::Button(button)) if button == id)
                }
                Item::Editor(editor) => editor == id,
                Item::Pictures { under, beside, .. } => under == id || beside == id,
                Item::Line { .. } | Item::Reader { .. } => false,
            })?;
            Some(if back { place.saturating_sub(1) } else { (place + 1).min(shown.count() - 1) })
        });
        if let Some(place) = place {
            self.scroll.scroll_to_item(place);
        }
    }
    fn wrapped(&self, words: &Words) -> Div {
        if let Some((before, swatch)) = &words.swatch {
            let t = &self.tokens;
            return div()
                .flex()
                .items_center()
                .gap(px(t.space.xs))
                .text_size(px(words.size))
                .text_color(rgb(words.rgb))
                .child(before.trim_end().to_owned())
                .child(
                    div()
                        .flex_none()
                        .size(px(words.size.round()))
                        .rounded(px(t.radius.xs))
                        .border_1()
                        .border_color(rgb(t.colors.hairline))
                        .bg(rgb(*swatch)),
                )
                .child(words.text.clone());
        }
        // Both lie in one place, so it is as high as the higher of them.
        let place = || div().col_start(1).row_start(1).min_w_0();
        let hidden = (words.reserve != words.text && !words.reserve.is_empty())
            .then(|| place().invisible().child(words.reserve.clone()));
        div()
            .text_size(px(words.size))
            .line_height(px((words.size * 1.4).round()))
            .text_color(rgb(words.rgb))
            .map(|d| match hidden {
                Some(hidden) => d.grid().grid_cols(1).child(hidden).child(place().child(words.text.clone())),
                None => d.child(words.text.clone()),
            })
    }
    fn row(&self, row: &Row, m: &Model, unit: f32, sides: f32, first: bool, last: bool, cx: &mut Context<Self>) -> Div {
        let (t, l) = (&self.tokens, &m.layout);
        let (gap, pad) = (px(l.gap as f32), px(l.pad as f32));
        let radius = px(t.metrics.group_radius);
        let quiet = row.controls.is_empty() && row.notes.is_empty();
        let mut controls = div().flex_none().flex().items_center().gap(gap);
        for (at, id) in row.controls.iter().enumerate() {
            if at > 0 {
                controls = controls.child(
                    div()
                        .w(px(l.cross_width() as f32))
                        .text_center()
                        .text_color(rgb(t.colors.muted))
                        .child("×"),
                );
            }
            let (Some(part), Some(held)) = (m.parts.get(id), self.held.get(id)) else { continue };
            controls = controls.child(match &held.view {
                Shows::Field(field) => {
                    let width = if matches!(part.control, Control::Number(_)) {
                        l.number_width()
                    } else {
                        l.text_width().min(f64::from(sides) / 2.)
                    };
                    div().w(px(width as f32)).child(field.clone()).into_any_element()
                }
                Shows::Control(control) => {
                    if matches!(part.control, Control::Popup { .. }) {
                        // Words under the title need their half of the row.
                        let most = if row.notes.is_empty() { sides } else { sides / 2. };
                        let width = (l.value_column as f32).min(most);
                        control.update(cx, |control, _| {
                            if control.width() > width {
                                control.popup_width(Some(width), None);
                            }
                        });
                    }
                    control.clone().into_any_element()
                }
                // It has a place of its own, no row.
                Shows::Pictures(_) => div().into_any_element(),
            });
        }
        if let Some(fact) = &row.fact {
            let fact = div().max_w(px(l.value_column as f32)).whitespace_nowrap().text_fade(px(t.space.lg)).child(fact.clone());
            controls = controls.child(fact.text_color(rgb(t.colors.secondary)));
        }
        if row.numeric && unit > 0. {
            controls = controls.child(div().w(px(unit)).flex().map(|d| match &row.unit {
                Some(Unit::Text(text)) => d.text_color(rgb(t.colors.muted)).child(text.clone()),
                Some(Unit::Button(id)) => match self.held.get(id).map(|held| &held.view) {
                    Some(Shows::Control(button)) => d.child(button.clone()),
                    _ => d,
                },
                None => d,
            }));
        }
        let own = row.title.is_empty();
        // A radio's title stands beside its mark, and a click on it is one on
        // the mark. What is said about it starts where the title does.
        let mut under = 0.;
        if let [id] = &row.controls[..]
            && let (Some(part), Some(Shows::Control(mark))) = (m.parts.get(id), self.held.get(id).map(|held| &held.view))
            && let Control::Radio { title, .. } = &part.control
        {
            let (wide, over) = (mark.read(cx).width(), mark.read(cx).overhang());
            under = wide - 2. * over + t.space.sm;
            let (name, colour) = (id.clone(), if part.enabled { t.colors.text } else { t.colors.muted });
            controls = div()
                .flex()
                .items_center()
                .gap(px(t.space.sm))
                .child(div().flex_none().mx(px(-over)).child(mark.clone()))
                .child(
                    div()
                        .id(SharedString::from(format!("title:{id}")))
                        .flex_1()
                        .min_w_0()
                        .text_role(t, Text::Body)
                        .text_color(rgb(colour))
                        .child(title.clone())
                        .when(part.enabled, |d| {
                            d.on_click(cx.listener(move |this, _, _, cx| this.chosen(&name, &json!(true), cx)))
                        }),
                );
        }
        let words = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(t.metrics.border))
            .when(!own, |d| {
                d.child(
                    div()
                        .text_role(t, Text::Body)
                        .text_color(rgb(t.colors.text))
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_fade(px(t.space.lg))
                        .child(row.title.clone()),
                )
            })
            .when(own, |d| d.child(std::mem::replace(&mut controls, div())))
            .children(row.notes.iter().map(|&at| div().pl(px(under)).child(self.wrapped(&m.words[at]))));
        div()
            .flex_none()
            .relative()
            .flex()
            .items_center()
            .gap(pad)
            .min_h(px(if quiet { t.metrics.row } else { l.row as f32 }))
            .px(pad)
            .py(gap)
            .bg(rgb(t.colors.panel))
            .border_x_1()
            .border_color(rgb(t.colors.hairline))
            .when(first, |d| d.border_t_1().rounded_t(radius))
            .when(last, |d| d.border_b_1().rounded_b(radius))
            .when(!first, |d| {
                let rule = div().absolute().top_0().left(pad).right(pad).h(px(t.metrics.border));
                d.child(rule.bg(rgb(t.colors.hairline)))
            })
            .children(row.picture.as_ref().map(|of| pm_shell::avatar::element(of, l.field as f32)))
            .child(words)
            .when(!own, |d| d.child(controls))
    }
    /// The card before the rows, as tall as they are.
    fn beside(&self, beside: &Beside) -> Div {
        let t = &self.tokens;
        let [w, h] = [0, 1].map(|side: usize| {
            animate(&self.motion.values, side as u64, beside.canvas[side], t.spring(Preset::Layout))
        });
        div()
            .flex_none()
            .w(px(beside.width as f32))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(t.space.sm))
            .rounded(px(t.metrics.group_radius))
            .bg(rgb(t.colors.panel))
            .border_1()
            .border_color(rgb(t.colors.hairline))
            .child(
                div()
                    .w(px(w))
                    .h(px(h))
                    .rounded(px(t.radius.xs))
                    .border_1()
                    .border_color(rgb(t.colors.hairline))
                    .when_some(beside.rgb, |d, fill| d.bg(rgb(fill))),
            )
            .child(
                div()
                    .text_size(px(t.typography.label))
                    .text_color(rgb(t.colors.secondary))
                    .child(beside.words.clone()),
            )
    }
    /// The pictures of the choice `id`, a ring round the chosen one.
    fn pictures(&self, id: &str, side: f32, m: &Model, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let t = &self.tokens;
        let (part, held) = (m.parts.get(id)?, self.held.get(id)?);
        let Control::Pictures { all, across, chosen } = &part.control else { return None };
        let (gap, room) = (t.space.sm, 2. * RING);
        let at = |n: usize| [n % across, n / across].map(|n| n as f32 * (side + gap));
        let rows = all.len().div_ceil(*across);
        let key = |way: &str| pm_shell::kit::key(&format!("{id}.{way}"));
        let ring = chosen.map(|n| {
            let [x, y] = at(n);
            let goes = |way, to| animate(&self.motion.values, key(way), to, t.spring(Preset::Layout));
            div()
                .absolute()
                .left(px(goes("x", x) - room))
                .top(px(goes("y", y) - room))
                .size(px(side + 2. * room))
                .rounded(px(pm_shell::avatar::corner(side.into()) as f32 + room))
                .border(px(RING))
                .border_color(rgb(t.colors.text))
        });
        let each = all.iter().enumerate().map(|(n, (name, of))| {
            let ([x, y], answer) = (at(n), format!("{id}:{name}"));
            div()
                .id(SharedString::from(answer.clone()))
                .absolute()
                .left(px(x))
                .top(px(y))
                .role(Role::RadioButton)
                .aria_label(name.clone())
                .aria_toggled(if *chosen == Some(n) { Toggled::True } else { Toggled::False })
                .child(pm_shell::avatar::element(of, side))
                .on_click(cx.listener(move |this, _, _, _| (this.send)(answer.clone())))
        });
        let grid = div().id(SharedString::from(id.to_owned())).role(Role::RadioGroup).aria_label(part.label.clone()).track_focus(&held.focus(cx));
        Some(
            grid.relative()
                .flex_none()
                .w(px(at(across - 1)[0] + side))
                .h(px(rows.max(1) as f32 * (side + gap) - gap))
                .children(ring)
                .children(each.collect::<Vec<_>>()),
        )
    }
    fn body(&self, m: &Model, width: f32, window: &Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let (t, l) = (&self.tokens, &m.layout);
        let (gap, pad) = (l.gap as f32, l.pad as f32);
        let measure = |text: &str| wide(text, t.typography.body, window);
        let shown: Vec<&Item> =
            m.items.iter().filter(|item| !matches!(item, Item::Row(row) if row.hidden)).collect();
        // One unit column for the sheet, as wide as its widest unit.
        let units = shown.iter().filter_map(|item| match item {
            Item::Row(Row { unit: Some(Unit::Text(text)), .. }) => Some(measure(text)),
            Item::Row(Row { unit: Some(Unit::Button(_)), .. }) => Some(t.metrics.control),
            _ => None,
        });
        let unit = units.fold(0., f32::max);
        let row = |at: usize| matches!(shown.get(at), Some(Item::Row(_)));
        let mut out = Vec::new();
        for (at, item) in shown.iter().enumerate() {
            let before = at.checked_sub(1).map(|at| shown[at]);
            out.push(match item {
                Item::Line { words, heading } => {
                    let above = match before {
                        None => 0.,
                        Some(Item::Line { .. }) if !*heading => t.space.xs,
                        _ => pad,
                    };
                    self.wrapped(&m.words[*words]).flex_none().px(px(pad)).pt(px(above)).into_any_element()
                }
                Item::Row(shown) => {
                    let first = !matches!(before, Some(Item::Row(_)));
                    let drawn = self.row(shown, m, unit, width, first, !row(at + 1), cx);
                    drawn.when(first && at > 0, |d| d.mt(px(gap))).into_any_element()
                }
                Item::Reader { label, text, lines } => {
                    let line = (t.typography.label * 1.4).round();
                    div()
                        .id(("reader", at))
                        .role(Role::Group)
                        .aria_label(label.clone())
                        .flex_none()
                        .when(at > 0, |d| d.mt(px(gap)))
                        .h(px(*lines as f32 * line + 2. * t.space.md))
                        .overflow_scroll()
                        .rounded(px(t.metrics.group_radius))
                        .bg(rgb(t.colors.panel))
                        .border_1()
                        .border_color(rgb(t.colors.hairline))
                        .p(px(t.space.md))
                        .font_family(pm_design::CODE_FONT)
                        .text_size(px(t.typography.label))
                        .line_height(px(line))
                        .children(text.iter().map(|(text, colour)| {
                            div().whitespace_nowrap().h(px(line)).text_color(rgb(*colour)).child(text.clone())
                        }))
                        .into_any_element()
                }
                Item::Pictures { large, under, beside, side, apart } => {
                    // As wide as the choice under it.
                    let across = match m.parts.get(under).map(|part| &part.control) {
                        Some(Control::Pictures { across, .. }) => *across as f32,
                        _ => continue,
                    };
                    let wide = across * (side + t.space.sm) - t.space.sm;
                    let under = self.pictures(under, *side, m, cx);
                    div()
                        .flex_none()
                        .when(at > 0, |d| d.mt(px(pad)))
                        .pb(px(2. * RING))
                        .flex()
                        .justify_center()
                        .gap(px(*apart))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(t.space.sm))
                                .children(large.as_ref().map(|of| pm_shell::avatar::element(of, wide)))
                                .children(under),
                        )
                        .children(self.pictures(beside, *side, m, cx))
                        .into_any_element()
                }
                Item::Editor(id) => {
                    let (Some(part), Some(held)) = (m.parts.get(id), self.held.get(id)) else { continue };
                    let Control::Editor { lines, .. } = part.control else { continue };
                    let Shows::Field(field) = &held.view else { continue };
                    let line = (t.typography.body * 1.35).ceil();
                    div()
                        .flex_none()
                        .when(at > 0, |d| d.mt(px(gap)))
                        .h(px(lines as f32 * line + 2. * t.space.md))
                        .rounded(px(t.metrics.group_radius))
                        .bg(rgb(t.colors.panel))
                        .border_1()
                        .border_color(rgb(t.colors.hairline))
                        .p(px(t.space.md))
                        .child(field.clone())
                        .into_any_element()
                }
            });
        }
        out
    }
    /// The buttons of a sheet `width` wide, and what it says before them:
    /// in their line, or over it where that has no room for the words.
    fn footer(&self, m: &Model, width: f32, window: &Window, cx: &mut Context<Self>) -> Div {
        let (t, l) = (&self.tokens, &m.layout);
        let (inset, pad) = (l.inset as f32, l.pad as f32);
        let least = 2. * l.row as f32;
        let mut room = width - 2. * inset - 2. * pad;
        let mut buttons = |ids: &[String], least: f32, cx: &mut Context<Self>| {
            let mut row = div().flex_none().flex().gap(px(t.space.md));
            for id in ids {
                if let Some(Shows::Control(button)) = self.held.get(id).map(|held| &held.view) {
                    room -= button.update(cx, |button, _| button.large(least)) + t.space.md;
                    row = row.child(button.clone());
                }
            }
            row
        };
        let (leading, trailing) = (buttons(&m.footer.1, 0., cx), buttons(&m.footer.0, least, cx));
        let message = m.message.as_ref().map(|(text, colour)| {
            let words = div()
                .text_size(px(t.typography.label))
                .text_color(rgb(*colour))
                .child(text.clone());
            (words, wide(text, t.typography.label, window) <= room)
        });
        let (beside, over) = match message {
            Some((words, true)) => (Some(words), None),
            Some((words, false)) => (None, Some(words)),
            None => (None, None),
        };
        div()
            .flex_none()
            .px(px(inset))
            .children(over.map(|words| words.px(px(pad)).pt(px(pad))))
            .child(
                div()
                    .pt(px(t.space.xl))
                    .flex()
                    .items_center()
                    .child(leading)
                    .child(div().flex_1().children(beside.map(|words| words.pl(px(pad)))))
                    .child(trailing),
            )
    }
}
/// How wide `text` is on one line at `size`.
fn wide(text: &str, size: f32, window: &Window) -> f32 {
    let run = window.text_style().to_run(text.len());
    let line = window.text_system().shape_line(text.to_owned().into(), px(size), &[run]);
    f32::from(line.width).ceil()
}
impl Held {
    fn focus(&self, cx: &App) -> FocusHandle {
        match &self.view {
            Shows::Field(field) => field.focus_handle(cx),
            Shows::Control(control) => control.focus_handle(cx),
            Shows::Pictures(focus) => focus.clone(),
        }
    }
}
/// What a control is told: its value, and what there is to choose from.
fn said(control: &Control) -> (Value, Vec<Value>) {
    match control {
        Control::Popup { items, selected } => {
            let items = items.iter().enumerate().map(|(at, item)| {
                if item.is_empty() { json!({"separator": true}) } else { json!({"v": at, "label": item}) }
            });
            (json!(selected), items.collect())
        }
        Control::Switch(on) | Control::Radio { on, .. } => (json!(on), Vec::new()),
        Control::Segments { options, chosen } => {
            (json!(chosen), options.iter().map(|option| json!({"label": option})).collect())
        }
        Control::Colour(rgb) => (rgb.map_or(Value::Null, |rgb| json!(format!("#{rgb:06x}"))), Vec::new()),
        _ => (Value::Null, Vec::new()),
    }
}
impl Focusable for SheetView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
impl Card for SheetView {
    fn tokens(&self) -> &Tokens {
        &self.tokens
    }
    fn key(&mut self, key: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let m = key.modifiers;
        let focused = self.focused(window, cx);
        let part = |id: &String| self.model.read(|m| m.parts.get(id).cloned());
        let control = focused.as_ref().and_then(part).map(|part| part.control);
        if let Some(Shows::Field(field)) = focused.as_ref().and_then(|id| self.held.get(id)).map(|held| &held.view)
            && field.read(cx).composing()
        {
            return false;
        }
        match key.key.as_str() {
            "tab" if !m.modified() || m == Modifiers::shift() => {
                let order = self.order();
                let at = focused.and_then(|id| order.iter().position(|other| *other == id));
                let next = match (at, m.shift) {
                    (None, false) => 0,
                    (None, true) => order.len().saturating_sub(1),
                    (Some(at), false) => (at + 1) % order.len(),
                    (Some(at), true) => (at + order.len() - 1) % order.len(),
                };
                if let Some(id) = order.get(next).cloned() {
                    self.enter(&id, window, cx);
                    self.reveal(&id, m.shift);
                }
                true
            }
            "up" | "down" | "left" | "right" if !m.modified() && matches!(control, Some(Control::Pictures { .. })) => {
                let (Some(Control::Pictures { all, across, chosen }), Some(id)) = (control, focused) else { return false };
                let way = match key.key.as_str() {
                    "up" => '\u{f700}',
                    "down" => '\u{f701}',
                    "left" => '\u{f702}',
                    _ => '\u{f703}',
                };
                if let Some((name, _)) = crate::collab::arrows::step(chosen, way, across, all.len()).and_then(|to| all.get(to)) {
                    (self.send)(format!("{id}:{name}"));
                }
                true
            }
            "escape" if !m.modified() => {
                if let Some(id) = self.model.read(|m| m.answer(true).map(str::to_owned)) {
                    (self.send)(id);
                }
                true
            }
            "enter" if !m.modified() || m == Modifiers::secondary_key() => {
                let editor = matches!(control, Some(Control::Editor { .. }));
                if editor && !m.modified() {
                    return false;
                }
                if let (Some(Control::Button { .. }), Some(id)) = (&control, &focused) {
                    (self.send)(id.clone());
                    return true;
                }
                // What is being typed counts before the sheet is answered.
                if control.as_ref().is_some_and(|control| control.text().is_some())
                    && let Some(id) = &focused
                {
                    (self.send)(id.clone());
                }
                if let Some(id) = self.model.read(|m| m.answer(false).map(str::to_owned)) {
                    (self.send)(id);
                }
                true
            }
            _ => false,
        }
    }
}
impl Render for SheetView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.motion.frame(window);
        let model = self.model.clone();
        let t = self.tokens.clone();
        model.read(|m| {
            let l = &m.layout;
            let (inset, pad) = (l.inset as f32, l.pad as f32);
            let view = window.viewport_size();
            let width = (l.width as f32).min(f32::from(view.width) - 2. * t.space.lg);
            let body = self.body(m, width - l.beside as f32 - 2. * (inset + pad), window, cx);
            let choice = m.title_control.as_ref().and_then(|id| self.held.get(id));
            let choice = choice.and_then(|held| match &held.view {
                Shows::Control(control) => Some(control.clone()),
                Shows::Field(_) | Shows::Pictures(_) => None,
            });
            div()
                .id("sheet")
                .track_focus(&self.focus)
                .role(Role::Dialog)
                .aria_label(m.title.clone())
                .occlude()
                .w(px(width))
                .max_h(view.height - px(2. * t.space.lg))
                .flex()
                .flex_col()
                .corner(&t, t.radius.xl)
                .bg(rgb(pm_shell::settings_window::page_colour(t.scheme)))
                .elevated(&t, Elevation::Sheet)
                .text_role(&t, Text::Body)
                .text_color(rgb(t.colors.text))
                .py(px(inset))
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_between()
                        .pl(px(inset + pad))
                        .pr(px(inset))
                        .pb(px(pad))
                        .text_role(&t, Text::Heading)
                        .child(m.title.clone())
                        .children(choice),
                )
                .child(
                    div()
                        .min_h_0()
                        .flex()
                        .gap(px(pad))
                        .px(px(inset))
                        .children(m.beside.as_ref().map(|beside| self.beside(beside)))
                        .child(
                            div()
                                .id("sheet-body")
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                // What stands round a control at its edge isn't cut off.
                                .mx(px(-2. * RING))
                                .px(px(2. * RING))
                                .overflow_y_scroll()
                                .track_scroll(&self.scroll)
                                .scroll_edge_fade_y(px(pm_design::DOCK_SCROLL_FADE))
                                .children(body),
                        ),
                )
                .child(self.footer(m, width, window, cx))
        })
    }
}
