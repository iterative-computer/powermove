//! A question as it is drawn: what it says, and its buttons at the trailing
//! edge, the first rightmost. Where they don't fit side by side they stand
//! under each other.
use super::{Button, Key};
use crate::sheets::layer::Card;
use gpui::{prelude::*, *};
use pm_design::{Elevation, Text, Tokens};
use pm_shell::{
    kit::Recipes,
    native_control::{ControlSpec, Kind, NativeControl},
};
use serde_json::Value;

pub struct Question {
    message: String,
    informative: String,
    buttons: Vec<(Button<usize>, Entity<NativeControl>)>,
    tokens: Tokens,
    focus: FocusHandle,
    choose: Box<dyn Fn(usize)>,
}
impl Question {
    /// `buttons` with the keys they answer to; `choose` hears the action of
    /// the one pressed.
    pub fn new(
        message: String,
        informative: String,
        buttons: Vec<Button<usize>>,
        choose: impl Fn(usize) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let tokens = pm_shell::tokens();
        let buttons = buttons
            .into_iter()
            .map(|button| {
                let control = cx.new(|cx| {
                    let spec = ControlSpec {
                        kind: Kind::Push,
                        label: &button.label,
                        identifier: &button.label,
                        value: &Value::Null,
                        options: Vec::new(),
                        disabled: false,
                        default: button.default,
                        destructive: button.destructive,
                        inline: false,
                        quiet: false,
                        pull: false,
                        tint: None,
                        symbol: None,
                        glass: false,
                        well: false,
                    };
                    NativeControl::new(spec, &tokens, window, cx)
                });
                let action = button.action;
                cx.subscribe(&control, move |this: &mut Self, _, _: &Value, _| (this.choose)(action)).detach();
                (button, control)
            })
            .collect();
        Self { message, informative, buttons, tokens, focus: cx.focus_handle(), choose: Box::new(choose) }
    }
}
impl Focusable for Question {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
impl Card for Question {
    fn tokens(&self) -> &Tokens {
        &self.tokens
    }
    fn key(&mut self, key: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let m = key.modifiers;
        let plain = !m.modified();
        let focused = self.buttons.iter().position(|b| b.1.focus_handle(cx).is_focused(window));
        let pressed = match key.key.as_str() {
            // In reading order, which is the buttons' own backwards.
            "tab" if plain || m == Modifiers::shift() => {
                let count = self.buttons.len();
                let next = match (focused, m.shift) {
                    (None, false) => count - 1,
                    (None, true) => 0,
                    (Some(at), false) => (at + count - 1) % count,
                    (Some(at), true) => (at + 1) % count,
                };
                self.buttons[next].1.focus_handle(cx).focus(window, cx);
                return true;
            }
            "enter" if plain => match focused {
                Some(at) => Some(at),
                None => self.buttons.iter().position(|b| b.0.default),
            },
            "escape" if plain => self.buttons.iter().position(|b| b.0.key == Key::Escape),
            "d" if m == Modifiers::secondary_key() => {
                self.buttons.iter().position(|b| b.0.key == Key::CommandD)
            }
            _ => return false,
        };
        if let Some(at) = pressed {
            (self.choose)(self.buttons[at].0.action);
        }
        true
    }
}
impl Render for Question {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = &self.tokens;
        let (inset, gap) = (t.metrics.sheet_inset, t.space.md);
        let view = window.viewport_size();
        let width = (t.metrics.sheet_width - 2. * inset).min(f32::from(view.width) - 2. * t.space.lg);
        let least = 2. * t.metrics.form_row;
        let widths = self.buttons.iter().map(|(_, button)| {
            button.update(cx, |button, _| {
                button.answer(least);
                button.width()
            })
        });
        let across: f32 = widths.map(|width| width + gap).sum::<f32>() - gap;
        let stacked = across > width - 2. * inset;
        div()
            .id("question")
            .track_focus(&self.focus)
            .role(Role::AlertDialog)
            .aria_label(self.message.clone())
            .occlude()
            .w(px(width))
            .max_h(view.height - px(2. * t.space.lg))
            .flex()
            .flex_col()
            .corner(t, t.radius.xl)
            .bg(rgb(t.colors.panel_secondary))
            .elevated(t, Elevation::Sheet)
            .p(px(inset))
            .child(
                div()
                    .id("question-words")
                    .flex()
                    .flex_col()
                    .gap(px(t.space.sm))
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(
                        div()
                            .text_role(t, Text::Title)
                            .font_weight(FontWeight(t.typography.display_weight))
                            .text_color(rgb(t.colors.text))
                            .child(self.message.clone()),
                    )
                    .when(!self.informative.is_empty(), |d| {
                        d.child(
                            div()
                                .text_role(t, Text::Body)
                                .text_color(rgb(t.colors.secondary))
                                .child(self.informative.clone()),
                        )
                    }),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .mt(px(inset))
                    .gap(px(gap))
                    .map(|d| if stacked { d.flex_col() } else { d.flex_row_reverse() })
                    .children(self.buttons.iter().map(|(_, button)| {
                        if stacked {
                            button.update(cx, |button, _| button.wide(width - 2. * inset));
                        }
                        button.clone()
                    })),
            )
    }
}
