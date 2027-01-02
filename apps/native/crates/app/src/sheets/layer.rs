//! What stands over a window: questions and sheets, the newest on top. GPUI
//! draws a window's prompt over everything of its own and gives it the
//! keyboard, so one prompt per window holds them all, whatever its root is.
use gpui::{prelude::*, *};
use pm_design::Tokens;
use pm_shell::OsWindowRef;
use std::{cell::RefCell, rc::Rc};

/// A question or a sheet.
pub trait Card: Render + Focusable {
    fn tokens(&self) -> &Tokens;
    /// Its own answer to a key pressed while it is on top: Return, Escape and
    /// Tab before the control in use hears them. Whether it was one of its own.
    fn key(&mut self, key: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool;
}
/// One of a window's cards, from the moment it is asked for.
struct Standing {
    id: u64,
    window: AnyWindowHandle,
    /// Asks nothing (`Alert::notice`).
    notice: bool,
    /// Answers whoever waits on it that nothing was chosen.
    end: Rc<dyn Fn()>,
}
thread_local! {
    static APP: RefCell<Option<AsyncApp>> = const { RefCell::new(None) };
    static STANDING: RefCell<Vec<Standing>> = const { RefCell::new(Vec::new()) };
    static LAYERS: RefCell<Vec<(WindowId, WeakEntity<Layer>)>> = const { RefCell::new(Vec::new()) };
    /// The layer GPUI's next prompt shows.
    static NEXT: RefCell<Option<Entity<Layer>>> = const { RefCell::new(None) };
}
/// Lets sheets and questions be shown. Once, as the app starts.
pub fn install(cx: &mut App) {
    APP.set(Some(cx.to_async()));
    cx.set_prompt_builder(|level, message, detail, actions, handle, window, cx| match NEXT.take() {
        Some(layer) => handle.with_view(layer, window, cx),
        None => fallback_prompt_renderer(level, message, detail, actions, handle, window, cx),
    });
    cx.intercept_keystrokes(|event, window, cx| {
        let id = window.window_handle().window_id();
        if let Some(layer) = layer(id)
            && layer.update(cx, |layer, cx| layer.key(&event.keystroke, window, cx))
        {
            cx.stop_propagation();
        }
    })
    .detach();
}
/// Runs `work` on the app's own thread in a turn of its own: sheets are asked
/// for where only their window is at hand. Without an app, never.
pub fn spawn(work: impl Future<Output = ()> + 'static) {
    APP.with_borrow(|app| {
        if let Some(app) = app {
            app.spawn(async move |_| work.await).detach();
        }
    });
}
/// As `spawn`, with the app.
pub fn later(work: impl FnOnce(&mut App) + 'static) {
    let Some(app) = APP.with_borrow(Clone::clone) else { return };
    app.spawn(async move |cx| cx.update(work)).detach();
}
fn layer(window: WindowId) -> Option<Entity<Layer>> {
    LAYERS.with_borrow(|all| all.iter().find(|l| l.0 == window).and_then(|l| l.1.upgrade()))
}
/// Whether something stands over any window.
pub fn any() -> bool {
    STANDING.with_borrow(|all| !all.is_empty())
}
/// Whether something stands over `window`.
pub fn shown(window: &OsWindowRef) -> bool {
    STANDING.with_borrow(|all| all.iter().any(|card| card.window == window.handle()))
}
/// Stands the card `build` makes over `window`. `end` is called at most once,
/// if the card goes without an answer.
pub fn stand<C: Card>(
    window: &OsWindowRef,
    notice: bool,
    end: impl Fn() + 'static,
    build: impl FnOnce(&mut Window, &mut Context<C>) -> C + 'static,
) -> u64 {
    thread_local!(static LAST: std::cell::Cell<u64> = const { std::cell::Cell::new(0) });
    let id = LAST.get() + 1;
    LAST.set(id);
    let handle = window.handle();
    let end = Rc::new(end);
    if APP.with_borrow(Option::is_none) {
        end();
        return id;
    }
    STANDING.with_borrow_mut(|all| all.push(Standing { id, window: handle, notice, end }));
    later(move |cx| {
        let stood = handle.update(cx, |_, window, cx| {
            // Taken away before it was seen.
            if !STANDING.with_borrow(|all| all.iter().any(|card| card.id == id)) {
                return;
            }
            let card = cx.new(|cx| build(window, cx));
            let layer = layer(handle.window_id()).unwrap_or_else(|| {
                let layer = cx.new(|cx| Layer::new(handle, cx));
                NEXT.set(Some(layer.clone()));
                let _ = window.prompt::<&str>(PromptLevel::Info, "", None, &[], cx);
                layer
            });
            layer.update(cx, |layer, cx| layer.push(id, card, window, cx));
        });
        if stood.is_err() {
            dismissed(id);
        }
    });
    id
}
/// Takes the card away; whoever waits on it has their answer.
pub fn leave(id: u64) {
    let Some(card) = STANDING.with_borrow_mut(|all| {
        all.iter().position(|card| card.id == id).map(|at| all.remove(at))
    }) else {
        return;
    };
    later(move |cx| {
        let _ = card.window.update(cx, |_, window, cx| {
            if let Some(layer) = layer(card.window.window_id()) {
                layer.update(cx, |layer, cx| layer.drop_card(id, window, cx));
            }
        });
    });
}
/// Takes the card away, as if dismissed.
pub fn dismissed(id: u64) {
    let end = STANDING.with_borrow(|all| all.iter().find(|card| card.id == id).map(|c| c.end.clone()));
    leave(id);
    if let Some(end) = end {
        end();
    }
}
/// Takes away the topmost card of `window`, as if dismissed; with `notices`
/// only one that asks nothing. Whether the window is now free.
pub fn dismiss(window: &OsWindowRef, notices: bool) -> bool {
    let top = STANDING.with_borrow(|all| {
        all.iter().rfind(|card| card.window == window.handle()).map(|card| (card.id, card.notice))
    });
    if let Some((id, notice)) = top
        && (notice || !notices)
    {
        dismissed(id);
    }
    !shown(window)
}

type Key = Box<dyn Fn(&Keystroke, &mut Window, &mut App) -> bool>;
struct Shown {
    id: u64,
    view: AnyView,
    focus: FocusHandle,
    tokens: Tokens,
    key: Key,
    /// What had the keyboard on the card below, for when this one goes.
    before: Option<FocusHandle>,
}
struct Layer {
    cards: Vec<Shown>,
    focus: FocusHandle,
}
impl EventEmitter<PromptResponse> for Layer {}
impl Focusable for Layer {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
impl Layer {
    fn new(window: AnyWindowHandle, cx: &mut Context<Self>) -> Self {
        let id = window.window_id();
        LAYERS.with_borrow_mut(|all| {
            all.retain(|layer| layer.1.upgrade().is_some());
            all.push((id, cx.weak_entity()));
        });
        // The window closed with cards on it: none of them will be answered.
        // Only its own: a question may already stand in the next layer.
        cx.on_release(move |layer, _| {
            let (gone, kept): (Vec<_>, Vec<_>) = STANDING
                .take()
                .into_iter()
                .partition(|card| layer.cards.iter().any(|own| own.id == card.id));
            STANDING.set(kept);
            gone.iter().for_each(|card| (card.end)());
        })
        .detach();
        Self { cards: Vec::new(), focus: cx.focus_handle() }
    }
    fn push<C: Card>(&mut self, id: u64, card: Entity<C>, window: &mut Window, cx: &mut Context<Self>) {
        let (focus, tokens) = (card.focus_handle(cx), card.read(cx).tokens().clone());
        let before = window.focused(cx).filter(|_| !self.cards.is_empty());
        focus.focus(window, cx);
        // Neither a prompt nor the focus asks for a frame.
        window.refresh();
        let keys = card.clone();
        self.cards.push(Shown {
            id,
            view: card.into(),
            focus,
            tokens,
            before,
            key: Box::new(move |key, window, cx| keys.update(cx, |card, cx| card.key(key, window, cx))),
        });
        cx.notify();
    }
    fn drop_card(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(at) = self.cards.iter().position(|card| card.id == id) else { return };
        let top = at + 1 == self.cards.len();
        let gone = self.cards.remove(at);
        if self.cards.is_empty() {
            LAYERS.with_borrow_mut(|all| all.retain(|layer| layer.1 != cx.weak_entity()));
            // GPUI drops the prompt and hands the keyboard back.
            cx.emit(PromptResponse(0));
        } else if top {
            gone.before.as_ref().unwrap_or(&self.focus).focus(window, cx);
        }
        window.refresh();
    }
    fn key(&mut self, key: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(card) = self.cards.last() else { return false };
        // Quit is the app's, not the window's: the coordinator says what
        // holds it.
        if key.key == "q" && key.modifiers == Modifiers::secondary_key() {
            pm_shell::quit(&cx.to_async());
            return true;
        }
        // The topmost has the keyboard, except from a menu open over it. It may
        // be elsewhere: with a card below, whose first field asks for it as it
        // is drawn, or with a control that is no longer drawn.
        let stray = !card.focus.contains_focused(window, cx);
        if stray {
            if pm_shell::menu_open(window) {
                return false;
            }
            card.focus.focus(window, cx);
        }
        // The window below keeps its shortcuts to itself: only those that
        // edit a field are let through.
        (card.key)(key, window, cx)
            || stray
            || (key.modifiers.secondary() || key.modifiers.alt)
                && key.key_char.is_none()
                && !matches!(
                    key.key.as_str(),
                    "a" | "c" | "v" | "x" | "y" | "z" | "left" | "right" | "up" | "down" | "home" | "end" | "backspace" | "delete"
                )
    }
}
impl Render for Layer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let overlay = pm_shell::menu_overlay(window, cx);
        div()
            .size_full()
            .occlude()
            .track_focus(&self.focus)
            .font_family(pm_design::TEXT_FONT)
            .children(self.cards.iter().map(|card| {
                let t = &card.tokens;
                let veil = pm_shell::kit::ink(t.colors.black, t.translucency.faint / 2.);
                pm_shell::over_window(div(), t, window)
                    .absolute()
                    .inset_0()
                    .occlude()
                    .bg(veil)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(card.view.clone())
                    .with_animation(
                        ("card", card.id),
                        Animation::new(std::time::Duration::from_secs_f64(t.motion.exit)),
                        |d, shown| d.opacity(shown),
                    )
            }))
            .child(overlay)
    }
}

#[cfg(test)]
mod tests {
    use super::{Card, Layer};
    // By name: among all of GPUI's, its `test` would stand for Rust's.
    use gpui::{
        App, AppContext, Context, FocusHandle, Focusable, InteractiveElement, IntoElement, Keystroke, Render,
        Styled, TestAppContext, Window, div,
    };
    use pm_design::Tokens;
    struct Asks {
        tokens: Tokens,
        focus: FocusHandle,
        heard: Vec<String>,
    }
    impl Focusable for Asks {
        fn focus_handle(&self, _: &App) -> FocusHandle {
            self.focus.clone()
        }
    }
    impl Render for Asks {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_10().track_focus(&self.focus)
        }
    }
    impl Card for Asks {
        fn tokens(&self) -> &Tokens {
            &self.tokens
        }
        fn key(&mut self, key: &Keystroke, _: &mut Window, _: &mut Context<Self>) -> bool {
            self.heard.push(key.key.clone());
            key.key == "escape"
        }
    }
    /// A tab chosen in the Export sheet took the control in use away, and
    /// Escape no longer closed the sheet.
    #[gpui::test]
    fn keys_reach_the_topmost_card_from_a_control_that_is_gone(cx: &mut TestAppContext) {
        let (layer, cx) = cx.add_window_view(|window, cx| Layer::new(window.window_handle(), cx));
        let card = layer.update_in(cx, |layer, window, cx| {
            let card = cx.new(|cx| Asks {
                tokens: pm_shell::scale().clone(),
                focus: cx.focus_handle(),
                heard: vec![],
            });
            layer.push(1, card.clone(), window, cx);
            card
        });
        cx.run_until_parked();
        let gone = cx.update(|window, cx| {
            let gone = cx.focus_handle();
            gone.focus(window, cx);
            gone
        });
        cx.run_until_parked();
        for (key, taken) in [("escape", true), ("escape", true), ("x", false)] {
            let key = Keystroke::parse(key).unwrap();
            assert_eq!(layer.update_in(cx, |layer, window, cx| layer.key(&key, window, cx)), taken);
            cx.run_until_parked();
        }
        card.read_with(cx, |card, _| assert_eq!(card.heard, ["escape", "escape", "x"]));
        cx.update(|window, _| assert!(!gone.is_focused(window)));
    }
    /// Ctrl+Q over a sheet did nothing and said nothing.
    #[gpui::test]
    fn quit_is_heard_over_a_sheet(cx: &mut TestAppContext) {
        let (layer, cx) = cx.add_window_view(|window, cx| Layer::new(window.window_handle(), cx));
        let card = layer.update_in(cx, |layer, window, cx| {
            let card = cx.new(|cx| Asks { tokens: pm_shell::scale().clone(), focus: cx.focus_handle(), heard: vec![] });
            layer.push(1, card.clone(), window, cx);
            card
        });
        let quits = std::rc::Rc::new(std::cell::Cell::new(0));
        let seen = quits.clone();
        pm_shell::set_quit_hook(move || seen.set(seen.get() + 1));
        let key = Keystroke { key: "q".into(), modifiers: gpui::Modifiers::secondary_key(), key_char: None };
        assert!(layer.update_in(cx, |layer, window, cx| layer.key(&key, window, cx)));
        assert_eq!(quits.get(), 1);
        card.read_with(cx, |card, _| assert!(card.heard.is_empty()));
    }
    /// The pictures had no keyboard when they were given it before the sheet
    /// stood: the arrows did nothing until somebody pressed Tab.
    #[gpui::test]
    fn arrows_choose_a_picture_as_soon_as_the_sheet_stands(cx: &mut TestAppContext) {
        use crate::dialogs::sheet_layout::native::{Control, Sheet};
        use pm_shell::avatar::{Avatar, faces};
        let mut sheet = Sheet::new("Your Picture", pm_shell::scale(), false);
        sheet.pictures([("face", "Face", 5), ("colour", "Color", 3)], [48., 20.]);
        sheet.model.change(|m| {
            let Some(Control::Pictures { all, chosen, .. }) = m.parts.get_mut("face").map(|part| &mut part.control) else { panic!() };
            *all = faces().map(|face| (face.to_owned(), Avatar::Face { face: face.into(), colour: String::new() })).collect();
            *chosen = Some(0);
        });
        sheet.model.change(|m| m.enter = Some("face".into()));
        let (layer, cx) = cx.add_window_view(|window, cx| Layer::new(window.window_handle(), cx));
        let said = std::rc::Rc::new(std::cell::RefCell::new(vec![]));
        let (model, heard) = (sheet.model.clone(), said.clone());
        layer.update_in(cx, |layer, window, cx| {
            let send = std::rc::Rc::new(move |id| heard.borrow_mut().push(id));
            let card = cx.new(|cx| crate::sheets::view::SheetView::new(model, None, send, window, cx));
            layer.push(1, card, window, cx);
        });
        cx.run_until_parked();
        for key in ["right", "down"] {
            let key = Keystroke::parse(key).unwrap();
            assert!(layer.update_in(cx, |layer, window, cx| layer.key(&key, window, cx)));
        }
        let name = |at| format!("face:{}", faces().nth(at).unwrap());
        assert_eq!(*said.borrow(), [name(1), name(5)]);
    }
}
