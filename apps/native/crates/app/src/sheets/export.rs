//! The Export sheet over the editor's window. Its panel draws it; here are its
//! ground, its height and its keys. The Mac gives it a window of its own.
use super::layer::{self, Card};
use crate::session::Controller;
use gpui::{prelude::*, *};
use pm_design::{Elevation, Tokens};
use pm_shell::{OsWindowRef, kit::Recipes};
use std::cell::RefCell;

const PANEL: &str = "export";

thread_local! {
    /// The editors with the sheet over them.
    static SHOWN: RefCell<Vec<(EntityId, u64)>> = const { RefCell::new(Vec::new()) };
}
fn forget(owner: EntityId) -> Option<u64> {
    SHOWN.with_borrow_mut(|all| {
        let at = all.iter().position(|shown| shown.0 == owner)?;
        Some(all.remove(at).1)
    })
}
pub fn open(owner: Entity<Controller>, window: &OsWindowRef) {
    let id = owner.entity_id();
    close(id);
    let gone = move || {
        forget(id);
    };
    let card = layer::stand(window, false, gone, move |_, cx| {
        cx.observe(&owner, |_, _, cx| cx.notify()).detach();
        ExportCard { tokens: owner.read(cx).surface_tokens(PANEL), owner, focus: cx.focus_handle() }
    });
    SHOWN.with_borrow_mut(|all| all.push((id, card)));
}
pub fn close(owner: EntityId) {
    if let Some(card) = forget(owner) {
        layer::leave(card);
    }
}

struct ExportCard {
    owner: Entity<Controller>,
    tokens: Tokens,
    focus: FocusHandle,
}
impl ExportCard {
    /// What the panel does with Return and Escape wherever they were pressed.
    fn answer(&mut self, key: &Keystroke, window: &mut Window, cx: &mut Context<Self>) {
        let view = self.owner.read(cx).builtins.views.get(PANEL).cloned();
        let event = KeyDownEvent { keystroke: key.clone(), is_held: false, prefer_character_input: false };
        let heard = view.is_some_and(|view| view.update(cx, |v, cx| v.root_key_down(&event, window, cx)));
        // A panel with nothing in it yet has no keys.
        if !heard && key.key == "escape" {
            self.owner.update(cx, |v, cx| v.close_export_sheet(cx));
        }
    }
}
impl Focusable for ExportCard {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
impl Card for ExportCard {
    fn tokens(&self) -> &Tokens {
        &self.tokens
    }
    fn key(&mut self, key: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let m = key.modifiers;
        match key.key.as_str() {
            // A field takes Tab as the end of typing; the rest step from here.
            "tab" if !m.modified() || m == Modifiers::shift() => {
                let from = window.focused(cx);
                // The editor below has its own stops in the same round.
                for _ in 0..STOPS {
                    if m.shift { window.focus_prev(cx) } else { window.focus_next(cx) }
                    if self.focus.contains_focused(window, cx) && !self.focus.is_focused(window) {
                        return true;
                    }
                }
                if let Some(from) = from {
                    from.focus(window, cx);
                }
                true
            }
            "escape" if !m.modified() => {
                self.answer(key, window, cx);
                true
            }
            // A focused button or field has it first (`render`).
            "enter" if !m.modified() && self.focus.is_focused(window) => {
                self.answer(key, window, cx);
                true
            }
            _ => false,
        }
    }
}
/// As tall as what is in it, in the very frame that lays it out; where that is
/// more than `most` its settings scroll.
pub(crate) fn ground(most: Size<Pixels>, body: AnyElement) -> Div {
    div().w(most.width).max_h(most.height).flex().flex_col().child(body)
}
/// More than any window has.
const STOPS: usize = 500;

impl Render for ExportCard {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // A focused control that went away leaves nothing focused.
        if window.focused(cx).is_none() {
            self.focus.focus(window, cx);
        }
        let wide = f32::from(window.viewport_size().width);
        let owner = self.owner.entity_id();
        let open = SHOWN.with_borrow(|all| all.iter().any(|shown| shown.0 == owner));
        let (tokens, fits, body) = self.owner.update(cx, |v, cx| {
            let t = v.surface_tokens(PANEL);
            let m = t.metrics;
            let room = super::room(window, &t);
            let bounds = pm_shell::layout::Rect {
                x: 0.,
                y: 0.,
                w: m.sheet_width_wide.min(wide - 2. * t.space.lg),
                h: room + m.header,
            };
            // Closed, the panel has nothing more to draw: nor has its card.
            let body = open.then(|| v.builtin_panel(PANEL, bounds, window, cx)).flatten();
            (t, size(px(bounds.w), px(room)), body)
        });
        self.tokens = tokens;
        let t = &self.tokens;
        // Nor has it a card before its panel has something to show.
        let Some(body) = body else {
            return div().into_any_element();
        };
        ground(fits, body)
            .id("export-sheet")
            .track_focus(&self.focus)
            .role(Role::Dialog)
            .aria_label("Export")
            .occlude()
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                if e.keystroke.key == "enter" && !e.keystroke.modifiers.modified() {
                    cx.stop_propagation();
                    this.answer(&e.keystroke, window, cx);
                }
            }))
            .corner(t, t.radius.xl)
            .bg(rgb(t.colors.panel))
            .elevated(t, Elevation::Sheet)
            .into_any_element()
    }
}
