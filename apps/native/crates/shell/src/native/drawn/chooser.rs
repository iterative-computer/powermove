//! The Agent composer's two menus, as `agent_chooser` has them on the Mac: the
//! model picker, a rail of the providers' marks beside the searchable card of
//! the chosen one's models, and the reasoning menu, a plain list.
use super::{
    Host, menu_bar,
    palette::typed,
    popup::{self, Action, Layer, Popup},
};
use crate::{
    Command, MenuEntry, OsWindow, kit,
    kit::Recipes,
    layout::Rect,
    menu,
    native::chooser_rows::{Menu, Part, Row, Spec},
    symbol::{Weight, symbol},
};
use gpui::{prelude::*, *};
use pm_design::{Elevation, Text, Tokens};
use std::{cell::RefCell, rc::Rc};

/// The model picker while it is open. The reasoning menu is a [`Popup`] only.
pub(super) struct Chooser {
    spec: Spec,
    query: String,
    /// The list's row the pointer or the arrows are on.
    lit: Option<usize>,
    scroll: ScrollHandle,
    sender: async_channel::Sender<Command>,
    dismiss: Rc<RefCell<Option<String>>>,
}

fn pick(index: usize) -> String {
    format!("agentPick:{index}")
}

impl Chooser {
    fn replace(&mut self, spec: Spec, dismiss: Option<String>) {
        // Another model of the same provider leaves the list where it was.
        if !self.spec.keeps_place(&spec) {
            self.scroll.set_offset(Default::default());
        }
        self.spec = spec;
        self.lit = None;
        if dismiss.is_some() {
            *self.dismiss.borrow_mut() = dismiss;
        }
    }

    /// Sends a choice that keeps the picker open. False for one that closes it.
    pub fn stays(&self, command: &str, window: &mut Window) -> bool {
        let stays = self.spec.rows.iter().enumerate().any(|(i, r)| r.stays && pick(i) == command);
        if stays {
            menu_bar::send(&self.sender, command, None, window);
        }
        stays
    }

    pub fn key(&mut self, key: &str, text: Option<&str>, command: bool) -> Action {
        if command {
            let n = key.parse::<usize>().ok().and_then(|n| n.checked_sub(1));
            let row = n.and_then(|n| self.spec.numbered(&self.query).get(n).copied());
            return row.map_or(Action::Stay, |i| Action::Choose(pick(i)));
        }
        match key {
            "escape" | "f10" => return Action::Close,
            "up" | "down" => {
                self.lit = self.spec.step(&self.query, self.lit, key == "up");
                let at = self.spec.listed(&self.query).iter().position(|&i| Some(i) == self.lit);
                if let Some(at) = at {
                    self.scroll.scroll_to_item(at);
                }
            }
            "enter" => {
                if let Some(i) = self.spec.chosen(&self.query, self.lit) {
                    return Action::Choose(pick(i));
                }
            }
            _ => {
                if typed(&mut self.query, key, text) {
                    self.lit = None;
                    self.scroll.set_offset(Default::default());
                }
            }
        }
        Action::Stay
    }

    /// The two cards above `anchor`, the list's edge on the anchor's, or below
    /// it when there is no room above.
    pub fn draw(&self, anchor: Rect, t: &Tokens, window: &Window, cx: &mut Context<Layer>) -> Vec<AnyElement> {
        let (m, c, s) = (&t.metrics, &t.colors, &t.space);
        let room = window.viewport_size();
        let (wide, high) = (f32::from(room.width), f32::from(room.height));
        let list_w = m.chooser_list.min(wide - 2. * s.lg - m.chooser_rail - s.md);
        let h = m.chooser_height.min(high - 2. * s.lg);
        let lead = m.chooser_rail + s.md;
        let x = (anchor.x - lead).min(wide - s.lg - lead - list_w).max(s.lg);
        let (above, below) = (anchor.y - s.sm - h, anchor.y + anchor.h + s.sm);
        let y = if above >= s.lg || below + h > high - s.lg { above.max(s.lg) } else { below };
        let card = |x: f32, w: f32| {
            div()
                .absolute()
                .left(px(x))
                .top(px(y))
                .w(px(w))
                .h(px(h))
                .flex()
                .flex_col()
                .overflow_hidden()
                .bg(rgb(c.floating))
                .rounded(px(t.radius.nested(m.popover_radius, s.md)))
                .shadow(kit::shadows(t, Elevation::Menu))
                .on_any_mouse_down(|_, window, cx| {
                    cx.stop_propagation();
                    window.prevent_default();
                })
        };
        let tiles = self.spec.of(Part::Harness).map(|(i, row)| self.tile(i, row, t, window, cx));
        let rail = card(x, m.chooser_rail)
            .p(px((m.chooser_rail - m.control) / 2.))
            .gap(px(s.hair))
            .children(tiles)
            .child(div().flex_1())
            .children(self.spec.of(Part::Add).map(|(i, row)| {
                let row = Row { icon: Some("plus".into()), ..row.clone() };
                self.tile(i, &row, t, window, cx)
            }));
        let card = card(x + lead, list_w);
        let card = if self.spec.of(Part::Model).next().is_some() {
            self.models(card, t, window, cx)
        } else {
            self.notice(card, t, window, cx)
        };
        vec![rail.into_any_element(), card.into_any_element()]
    }

    fn tile(&self, i: usize, row: &Row, t: &Tokens, window: &Window, cx: &mut Context<Layer>) -> Stateful<Div> {
        let (m, c) = (&t.metrics, &t.colors);
        let ink = if row.checked { c.text } else { c.secondary };
        let label: SharedString = row.label.clone().into();
        press(("tile", i), i, cx)
            .flex_none()
            .size(px(m.control))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(m.control_radius))
            .role(Role::Button)
            .aria_label(label.clone())
            .tooltip(kit::tooltip(t, label))
            .map(|d| match row.checked {
                true => d.bg(rgb(c.selected_fill)).shadow(kit::control_edge(t)),
                false => d.hover_style(|d| d.bg(rgb(c.hover))),
            })
            .children(row.icon.as_deref().map(|name| {
                symbol(name, m.chooser_mark + t.space.hair, Weight::Regular, ink, window)
            }))
    }

    /// Nothing to choose: the provider, what is the matter, and what to do.
    fn notice(&self, card: Div, t: &Tokens, window: &Window, cx: &mut Context<Layer>) -> Div {
        let (m, c, s) = (&t.metrics, &t.colors, &t.space);
        let title = self.spec.of(Part::Harness).find(|(_, r)| r.checked).map(|(_, row)| {
            div()
                .h(px(m.control + s.md))
                .flex()
                .items_center()
                .gap(px(s.sm))
                .children(row.icon.as_deref().map(|name| symbol(name, m.symbol_panel, Weight::Regular, c.text, window)))
                .child(
                    div()
                        .text_role(t, Text::Title)
                        .font_weight(FontWeight(t.typography.medium_weight))
                        .text_color(rgb(c.text))
                        .child(row.label.clone()),
                )
        });
        let status = self.spec.of(Part::Status).next().map(|(_, row)| {
            div().text_role(t, Text::Body).text_color(rgb(c.muted)).pb(px(s.md)).child(row.label.clone())
        });
        let actions = self.spec.of(Part::Action).map(|(i, row)| {
            press(("action", i), i, cx)
                .h(px(m.control))
                .mb(px(s.sm))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(m.control_radius))
                .bg(rgb(c.raised))
                .shadow(kit::control_edge(t))
                .hover_style(|d| d.bg(rgb(c.hover)))
                .role(Role::Button)
                .aria_label(row.label.clone())
                .text_role(t, Text::Label)
                .text_color(rgb(c.text))
                .child(row.label.clone())
        });
        card.px(px(s.lg)).children(title).children(status).children(actions)
    }

    fn models(&self, card: Div, t: &Tokens, window: &Window, cx: &mut Context<Layer>) -> Div {
        let (m, c, s) = (&t.metrics, &t.colors, &t.space);
        let words = |text: String, ink: u32| {
            div()
                .min_w_0()
                .whitespace_nowrap()
                .text_fade(px(14.))
                .text_size(px(t.typography.body))
                .text_color(rgb(ink))
                .child(text)
        };
        let column = |mark: Option<AnyElement>| {
            div().w(px(m.chooser_mark)).flex_none().flex().justify_center().children(mark)
        };
        let hint = self.query.is_empty();
        let search = div()
            .h(px(m.control + s.md))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(s.sm))
            .px(px(s.lg))
            .border_b_1()
            .border_color(rgb(c.hairline))
            .child(column(Some(symbol("magnifyingglass", m.symbol_panel, Weight::Regular, c.muted, window))))
            .child(words(
                if hint { self.spec.placeholder.clone() } else { self.query.clone() },
                if hint { c.muted } else { c.text },
            ));
        let (listed, numbered) = (self.spec.listed(&self.query), self.spec.numbered(&self.query));
        let mut list = div()
            .id("models")
            .flex_1()
            .min_h_0()
            .py(px(s.xs))
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .scroll_edge_fade_y(px(s.xxl));
        if listed.is_empty() {
            let none = if self.query.trim().is_empty() { "No models" } else { "No models match" };
            let none = words(none.into(), c.muted).ml(px(s.lg + m.chooser_mark + s.sm));
            list = list.child(div().h(px(m.row)).flex().items_center().child(none));
        }
        for (at, i) in listed.into_iter().enumerate() {
            let row = &self.spec.rows[i];
            let icon = |points, ink| row.icon.as_deref().map(|name| symbol(name, points, Weight::Regular, ink, window));
            if row.part == Some(Part::Heading) {
                let ink = if row.disabled { c.faint } else { c.muted };
                let text = [row.label.as_str(), &row.detail].into_iter().filter(|s| !s.is_empty());
                list = list.child(
                    div()
                        .h(px(m.hit))
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(s.sm))
                        .px(px(s.lg))
                        // Each account after the first starts under a line.
                        .when(at > 0, |d| d.mt(px(s.sm)).border_t_1().border_color(rgb(c.hairline)))
                        .child(column(icon(m.symbol_inline, ink)))
                        .child(words(text.collect::<Vec<_>>().join(" · "), ink).text_size(px(t.text(Text::Caption).size))),
                );
                continue;
            }
            let ink = if row.disabled { c.faint } else { c.text };
            let number = numbered.iter().position(|&n| n == i).map(|n| {
                div()
                    .flex_none()
                    .px(px(s.xs))
                    .rounded(px(t.radius.xs))
                    .bg(rgb(c.hover))
                    .text_size(px(t.text(Text::Caption).size))
                    .text_color(rgb(c.muted))
                    .child(menu::glyphs(&format!("cmd+{}", n + 1)))
            });
            let lit = self.lit == Some(i) && row.choosable();
            list = list.child(
                press(("model", i), i, cx)
                    .h(px(m.row))
                    .flex_none()
                    .mx(px(s.xs))
                    .py(px(m.list_gap / 2.))
                    .role(Role::ListBoxOption)
                    .aria_label(row.label.clone())
                    .aria_selected(row.checked)
                    .on_mouse_move(cx.listener(move |layer, event: &MouseMoveEvent, _, cx| {
                        // A redraw repeats the pointer's place: that isn't a move.
                        let moved = layer.pointer != event.position;
                        if let Some(chooser) = layer.chooser().filter(|c| moved && c.lit != Some(i)) {
                            chooser.lit = Some(i);
                            cx.notify();
                        }
                    }))
                    .on_hover(cx.listener(move |layer, on: &bool, _, cx| {
                        if let Some(chooser) = layer.chooser().filter(|c| !on && c.lit == Some(i)) {
                            chooser.lit = None;
                            cx.notify();
                        }
                    }))
                    .child(
                        div()
                            .size_full()
                            .flex()
                            .items_center()
                            .gap(px(s.sm))
                            .px(px(s.lg - s.xs))
                            .rounded(px(m.inner_radius))
                            .when(lit, |d| d.bg(rgb(c.hover)))
                            .child(column(icon(m.chooser_mark, ink)))
                            .child(words(row.label.clone(), ink))
                            .when(row.checked, |d| {
                                d.child(symbol("checkmark", m.symbol_inline, Weight::Regular, c.secondary, window))
                            })
                            .child(div().flex_1())
                            .children(number),
                    ),
            );
        }
        let usage = (!self.spec.usage.is_empty()).then(|| {
            div().flex_none().px(px(s.lg)).py(px(s.xs)).border_t_1().border_color(rgb(c.hairline)).children(
                self.spec.usage.iter().map(|(key, value)| {
                    div()
                        .h(px(m.field))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(s.md))
                        .child(words(key.clone(), c.muted))
                        .child(words(value.clone(), c.text))
                }),
            )
        });
        card.child(search).child(list).children(usage)
    }
}

/// What chooses row `i`.
fn press(id: (&'static str, usize), i: usize, cx: &mut Context<Layer>) -> Stateful<Div> {
    div().id(id).on_click(cx.listener(move |layer, _, window, cx| {
        let on = layer.chooser().is_some_and(|c| c.spec.rows.get(i).is_some_and(|r| !r.disabled));
        if on {
            layer.act(Action::Choose(pick(i)), window, cx);
        }
    }))
}

impl Host {
    pub fn open_chooser(&mut self, owner: Option<OsWindow>, anchor: Rect, spec: Spec, dismiss: Option<String>) {
        let dismiss = Rc::new(RefCell::new(dismiss));
        let (sender, last) = (self.sender.clone(), dismiss.clone());
        let levels = spec.of(Part::Effort);
        let levels = levels.map(|(i, r)| MenuEntry::item(&r.label, pick(i)).checked(r.checked)).collect();
        let mut popup = Popup::new(levels, anchor, move |key, window, _| {
            if let Some(key) = key.or_else(|| last.borrow_mut().take()) {
                menu_bar::send(&sender, &key, None, window);
            }
        });
        popup.above = true;
        popup.preselect(None);
        if spec.menu == Menu::Models {
            popup.chooser = Some(Chooser {
                spec,
                dismiss,
                sender: self.sender.clone(),
                query: String::new(),
                lit: None,
                scroll: ScrollHandle::new(),
            });
        }
        popup::post(owner.unwrap_or(self.window).handle().window_id(), move |layer, window, cx| {
            layer.show(popup, window, cx)
        });
    }

    /// The open picker's rows after one that stays was chosen, in place. False
    /// when it isn't open any more.
    pub fn update_chooser(&mut self, spec: Spec, dismiss: Option<String>) -> bool {
        // The panel can stand in a window of its own, and the picker with it.
        popup::chooser_window().is_some_and(|id| {
            popup::post(id, move |layer, _, cx| {
                if let Some(chooser) = layer.chooser() {
                    chooser.replace(spec, dismiss);
                    cx.notify();
                }
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{Action, Chooser, ScrollHandle, Spec, pick};
    use serde_json::json;

    fn chooser() -> Chooser {
        Chooser {
            spec: Spec::from_request(&json!({"options": [
                {"kind": "harness", "label": "Codex", "checked": true, "stays": true},
                {"kind": "heading", "label": "ChatGPT"},
                {"kind": "model", "label": "Sol"},
                {"kind": "model", "label": "Gone", "disabled": true},
                {"kind": "model", "label": "Luna"},
            ]})),
            query: String::new(),
            lit: None,
            scroll: ScrollHandle::new(),
            sender: async_channel::unbounded().0,
            dismiss: Default::default(),
        }
    }

    #[test]
    fn keys_walk_search_and_choose_the_models() {
        let mut c = chooser();
        assert_eq!(c.key("enter", None, false), Action::Choose(pick(2)));
        for (key, lit) in [("down", 2), ("down", 4), ("down", 2), ("up", 4)] {
            assert_eq!(c.key(key, None, false), Action::Stay);
            assert_eq!(c.lit, Some(lit));
        }
        assert_eq!(c.key("2", None, true), Action::Choose(pick(4)));
        assert_eq!(c.key("9", None, true), Action::Stay);
        c.key("s", Some("s"), false);
        assert_eq!((c.lit, c.key("enter", None, false)), (None, Action::Choose(pick(2))));
        c.key("backspace", None, false);
        c.key("l", Some("l"), false);
        c.key("u", Some("u"), false);
        assert_eq!(c.key("1", None, true), Action::Choose(pick(4)));
        assert_eq!(c.key("escape", None, false), Action::Close);
    }
}
