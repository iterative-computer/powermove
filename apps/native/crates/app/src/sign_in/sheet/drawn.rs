//! The sign-in sheet as it is drawn over its window: one column with the
//! step's words, its field or its wait, and its buttons.
use super::*;
use crate::sheets::layer::{self, Card};
use gpui::{prelude::*, *};
use pm_design::{Elevation, Scheme, TextSize, Tokens, Welcome};
use pm_shell::{
    brand,
    kit::{Recipes, ink},
    native_control::{ControlSpec, Kind, NativeControl},
    spinner::spinner,
};
use serde_json::Value;
use std::{collections::HashMap, time::Instant};

pub type View = SignInCard;
/// The card over the window.
pub type Shown = u64;

pub(super) fn show(sheet: &Rc<RefCell<Sheet>>, parent: &pm_shell::OsWindow, _: &mut App) -> bool {
    let (made, closed) = (sheet.clone(), sheet.clone());
    // Its window went, and the sheet with it.
    let end = move || {
        let closed = closed.clone();
        layer::later(move |cx| close(&closed, cx));
    };
    let card = layer::stand(parent, false, end, move |_, cx| {
        let frame = sheet_frame(&made.borrow().flow);
        let on_action = actions(&made);
        made.borrow_mut().view = Some(cx.entity());
        SignInCard {
            tokens: pm_shell::tokens(),
            frame,
            on_action,
            focus: cx.focus_handle(),
            controls: HashMap::new(),
            stage: None,
            opened: Instant::now(),
        }
    });
    sheet.borrow_mut().window = Some(card);
    true
}
pub(super) fn take_away(card: Shown, _: &mut App) {
    layer::leave(card);
}

pub struct SignInCard {
    tokens: Tokens,
    frame: Frame,
    on_action: OnAction,
    focus: FocusHandle,
    /// Its fields and buttons by id and title, each made once.
    controls: HashMap<(String, String), Entity<NativeControl>>,
    /// The step whose field was given the keyboard.
    stage: Option<SignInStage>,
    opened: Instant,
}
const CODE: usize = 6;

impl SignInCard {
    pub fn set_frame(&mut self, frame: Frame, cx: &mut Context<Self>) {
        self.frame = frame;
        cx.notify();
    }
    /// After this update: the action may close the card.
    fn act(&self, id: &str, cx: &mut App) {
        let (on_action, id) = (self.on_action.clone(), id.to_owned());
        cx.defer(move |cx| on_action(&id, cx));
    }
    /// What the step asks for, if it asks for something to be typed.
    fn field(&self) -> Option<&'static str> {
        let typing = self.frame.default.is_some();
        match self.frame.sign_in.as_ref().filter(|_| typing)?.stage {
            SignInStage::Email => Some("email"),
            SignInStage::Code => Some("code"),
            SignInStage::Handle => Some("handle"),
            SignInStage::Browser | SignInStage::Done => None,
        }
    }
    /// Top to bottom, as Tab goes.
    fn order(&self) -> Vec<Entity<NativeControl>> {
        let button = |id: &str| self.frame.buttons.iter().find(|b| b.id == id);
        let held = |id: &str, title: &str| self.controls.get(&(id.to_owned(), title.to_owned())).cloned();
        let google = button("google").and_then(|b| held(&b.id, &b.label));
        let field = self.field().and_then(|id| held(id, ""));
        let links = self.links().filter_map(|(id, title)| held(id, title));
        let rest = self.frame.buttons.iter().filter(|b| b.id != "google").filter_map(|b| held(&b.id, &b.label));
        google.into_iter().chain(field).chain(links).chain(rest).collect()
    }
    /// The small buttons under the field.
    fn links(&self) -> impl Iterator<Item = (&'static str, &'static str)> {
        let s = self.frame.sign_in.as_ref();
        let code = s.filter(|s| s.stage == SignInStage::Code && self.field().is_some());
        let retry = s.is_some_and(|s| s.retry && self.frame.error.is_some());
        [
            retry.then_some(("retry", "Try Again")),
            code.filter(|s| s.resend_in == Some(0)).map(|_| ("resend", "Resend Code")),
            code.map(|_| ("change", "Change Email")),
        ]
        .into_iter()
        .flatten()
    }
    fn control(
        &mut self,
        id: &str,
        title: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
        make: impl FnOnce(&Tokens, &mut Window, &mut Context<NativeControl>) -> NativeControl,
    ) -> Entity<NativeControl> {
        let key = (id.to_owned(), title.to_owned());
        if let Some(control) = self.controls.get(&key) {
            return control.clone();
        }
        let t = self.tokens.clone();
        let control = cx.new(|cx| make(&t, window, cx));
        let id = id.to_owned();
        cx.subscribe(&control, move |card: &mut Self, _, said: &Value, cx| match said {
            Value::Null => card.act(&id, cx),
            Value::String(text) => card.act(&format!("field:{id}:{text}"), cx),
            _ => {}
        })
        .detach();
        self.controls.insert(key, control.clone());
        control
    }
    /// One of the step's buttons: as wide as the column, or small under it.
    fn button(&mut self, button: &Button, wide: bool, window: &mut Window, cx: &mut Context<Self>) -> Entity<NativeControl> {
        let first = self.frame.default.as_deref() == Some(&button.id);
        let (busy, enabled) = (first && self.frame.busy, button.enabled);
        let control = self.control(&button.id, &button.label, window, cx, |t, window, cx| {
            let identifier = format!("sign-in-{}", button.id);
            let mut control = NativeControl::new(spec(Kind::Push, &button.label, &identifier, first, t), t, window, cx);
            if wide {
                control.wide(Welcome::new().sheet_inner());
            }
            if button.id == "google"
                && let Some((mark, ..)) = brand::render_image(brand::Asset::Google, t.typography.title, window.scale_factor())
            {
                control.set_leading_image(mark);
            }
            control
        });
        control.update(cx, |control, cx| {
            control.set_busy(busy);
            control.update(&Value::Null, &[], !enabled, cx);
        });
        control
    }
    fn typed(&mut self, id: &'static str, s: &SignInFrame, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let (t, w) = (self.tokens.clone(), Welcome::new());
        let c = &t.colors;
        let field = self.control(id, "", window, cx, |t, window, cx| {
            let (hint, name) = match id {
                "code" => ("", "6-digit code"),
                "handle" => ("your-name", "Handle"),
                _ => ("name@example.com", "Email"),
            };
            let identifier = format!("sign-in-{id}");
            let kind = ControlSpec { symbol: Some(id), ..spec(Kind::Text, hint, &identifier, false, t) };
            let mut field = NativeControl::new(kind, t, window, cx);
            if id == "code" {
                // It keeps the keyboard and takes what is pasted; its digits
                // are drawn in cells over it.
                field.alpha = 0.;
                field.set_height(w.cell_height);
            } else {
                field.borderless();
            }
            field.describe(name);
            field
        });
        let arrived = self.stage.replace(s.stage) != Some(s.stage);
        let text = match id {
            "code" => &s.code,
            "handle" => &s.handle,
            _ => &s.email,
        };
        let focused = field.update(cx, |field, _| {
            field.host_text(text, s.revision);
            if arrived {
                field.focus_on_paint();
            }
            field.focused()
        });
        let well = |on: bool| {
            div()
                .flex()
                .items_center()
                .rounded(px(w.field_radius))
                .bg(ink(c.text, pm_design::Ink::new().well))
                .border_1()
                .border_color(if on { rgb(c.focus).into() } else { ink(c.text, pm_design::Ink::new().edge) })
        };
        if id != "code" {
            return well(focused)
                .w_full()
                .h(px(w.field_height))
                .px(px(t.space.md))
                .gap(px(t.space.xs))
                .when(id == "handle", |d| d.child(div().text_color(rgb(c.secondary)).child("@")))
                .child(div().flex_1().child(field))
                .into_any_element();
        }
        let digits: Vec<char> = s.code.chars().collect();
        let cells = (0..CODE).map(|at| {
            let next = focused && at == digits.len().min(CODE - 1);
            well(next)
                .w(px(w.cell_width))
                .h(px(w.cell_height))
                .justify_center()
                // "123 456"
                .when(at == CODE / 2, |d| d.ml(px(t.space.sm)))
                .text_size(px(TextSize::new().x3l))
                .font_weight(FontWeight::MEDIUM)
                .children(digits.get(at).map(char::to_string))
                .when(next && digits.get(at).is_none(), |d| {
                    d.child(div().w(px(1.5)).h(px(TextSize::new().x3l)).bg(rgb(c.text)))
                })
        });
        div()
            .relative()
            .child(div().flex().gap(px(t.space.sm)).children(cells))
            .child(div().absolute().inset_0().child(field))
            .into_any_element()
    }
}
static NOTHING: Value = Value::Null;
fn spec<'a>(kind: Kind, label: &'a str, identifier: &'a str, default: bool, t: &Tokens) -> ControlSpec<'a> {
    ControlSpec {
        kind,
        label,
        identifier,
        value: &NOTHING,
        options: vec![],
        disabled: false,
        default,
        destructive: false,
        inline: false,
        quiet: false,
        pull: false,
        tint: default.then_some(t.colors.accent),
        symbol: None,
        glass: false,
        well: false,
    }
}
impl Focusable for SignInCard {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
impl Card for SignInCard {
    fn tokens(&self) -> &Tokens {
        &self.tokens
    }
    fn key(&mut self, key: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let m = key.modifiers;
        let order = self.order();
        let at = order.iter().position(|control| control.focus_handle(cx).contains_focused(window, cx));
        match key.key.as_str() {
            "tab" if !m.modified() || m == Modifiers::shift() => {
                let count = order.len().max(1);
                let next = match at {
                    Some(at) => (at + if m.shift { count - 1 } else { 1 }) % count,
                    None => 0,
                };
                if let Some(control) = order.get(next) {
                    control.focus_handle(cx).focus(window, cx);
                }
            }
            "escape" if !m.modified() => self.act("escape", cx),
            // A button that has the keyboard presses itself.
            "enter" if !m.modified() && at.is_none_or(|at| Some(at) == self.field_at(&order)) => {
                if let Some(id) = self.frame.default_action() {
                    self.act(id, cx);
                }
            }
            _ => return false,
        }
        true
    }
}
impl SignInCard {
    fn field_at(&self, order: &[Entity<NativeControl>]) -> Option<usize> {
        let field = self.controls.get(&(self.field()?.to_owned(), String::new()))?;
        order.iter().position(|control| control == field)
    }
}
impl Render for SignInCard {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (t, w, sizes) = (self.tokens.clone(), Welcome::new(), TextSize::new());
        let (c, frame) = (&t.colors, self.frame.clone());
        let s = frame.sign_in.clone().unwrap_or_default();
        let done = s.stage == SignInStage::Done;
        let (google, buttons): (Vec<_>, Vec<_>) = frame.buttons.iter().partition(|b| b.id == "google");
        let google = google.first().map(|b| self.button(b, true, window, cx));
        let line = || div().flex_1().h(px(1.)).bg(ink(c.text, pm_design::Ink::new().edge));
        let or = google.is_some().then(|| {
            div().w_full().flex().items_center().gap(px(t.space.md)).child(line()).child("or").child(line())
        });
        let field = self.field().map(|id| self.typed(id, &s, window, cx));
        // Nothing to type and nothing done: what is waited for is elsewhere.
        let waits = field.is_none() && !done;
        if waits && !t.accessibility.reduce_motion {
            window.request_animation_frame();
        }
        let links: Vec<_> = self.links().collect();
        let links: Vec<_> =
            links.into_iter().map(|(id, title)| self.button(&Button::new(id, title), false, window, cx)).collect();
        let wait = s.resend_in.filter(|wait| *wait > 0 && s.stage == SignInStage::Code);
        let buttons: Vec<_> = buttons
            .into_iter()
            .enumerate()
            .map(|(at, b)| self.button(b, at == 0 && !matches!(b.id.as_str(), "cancel" | "cancel_verify"), window, cx))
            .collect();
        let small = || div().text_size(px(sizes.sm)).text_color(rgb(c.secondary));
        div()
            .id("sign-in")
            .track_focus(&self.focus)
            .role(Role::Dialog)
            .aria_label(frame.title.clone())
            .occlude()
            .w(px(w.sheet_width))
            .p(px(w.sheet_padding))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(t.space.lg))
            .corner(&t, t.radius.xl)
            .bg(rgb(pm_shell::settings_window::page_colour(t.scheme)))
            .elevated(&t, Elevation::Sheet)
            .text_size(px(sizes.base))
            .text_color(rgb(c.text))
            .text_center()
            .child(brand::app_icon(w.sheet_tile, t.scheme == Scheme::Dark, window.scale_factor()))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(t.space.xs))
                    .child(div().text_size(px(sizes.x2l)).font_weight(FontWeight::SEMIBOLD).child(frame.title.clone()))
                    .child(div().text_color(rgb(c.secondary)).child(frame.line.clone()))
                    .when(s.stage == SignInStage::Code && field.is_some(), |d| d.child(s.email.clone())),
            )
            .children(google)
            .children(or.map(|or| or.text_size(px(sizes.sm)).text_color(rgb(c.secondary))))
            .children(field)
            .when(waits, |d| d.child(spinner(self.opened.elapsed().as_secs_f64(), &t)))
            .children(frame.error.clone().map(|error| {
                div()
                    .id("sign-in-error")
                    .role(Role::Alert)
                    .aria_label(error.clone())
                    .w_full()
                    .text_color(rgb(c.danger))
                    .child(error)
            }))
            .children(wait.map(|wait| small().child(format!("You can resend the code in {wait} s"))))
            .when(!links.is_empty(), |d| d.child(div().flex().gap(px(t.space.sm)).children(links)))
            .children(buttons)
            .children(frame.fine.clone().map(|fine| small().child(fine)))
    }
}
