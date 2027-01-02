//! The playback rate in the status line is written by the app, outside the
//! window's frames: who draws the line (the shell's own row, or the status bar
//! extension in its place) says where, every time it is drawn.
use gpui::{
    AnyElement, App, Bounds, Context, IntoElement, ParentElement, Pixels, Styled, TestAppContext,
    Window, div, px,
};
use pm_shell::{
    Command,
    integration::{ChromeMounts, Integration, LiveSlot},
    layout::Rect,
    view::{Editor, live_room},
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

#[derive(Default)]
struct State {
    rate: Cell<Option<&'static str>>,
    facts: Cell<&'static str>,
    room: LiveSlot,
    /// The extension is up, with its own text for the rate or without one.
    extension: Cell<Option<bool>>,
    told: RefCell<serde_json::Value>,
}
struct Playing(Rc<State>);
impl Integration for Playing {
    fn observe(&self, _: &mut Context<Editor>) {}
    fn command(&self, _: &Command, _: &mut Window, _: &mut App) -> bool {
        false
    }
    fn panel(&self, _: &str, _: Rect, _: &mut Window, _: &mut App) -> Option<AnyElement> {
        None
    }
    fn project_id(&self, _: &App) -> Option<String> {
        None
    }
    fn status(&self, _: &App) -> String {
        String::new()
    }
    fn status_trailing(&self, _: &App) -> String {
        format!("{}{}", self.0.rate.get().unwrap_or_default(), self.0.facts.get())
    }
    fn status_live(&self, _: &App) -> Option<(String, LiveSlot)> {
        Some((self.0.rate.get()?.into(), self.0.room.clone()))
    }
    fn status_bar_surface(
        &self,
        state: serde_json::Value,
        _: Rect,
        _: &gpui::FocusHandle,
        _: ChromeMounts,
        _: &mut Window,
        _: &mut App,
    ) -> Option<AnyElement> {
        *self.0.told.borrow_mut() = state["rate"].clone();
        let own = self.0.extension.get()? && state["rate"].is_string();
        let room = own.then(|| live_room(self.0.room.clone()));
        Some(div().flex().children(room).child("its facts").into_any_element())
    }
    fn drop_paths(&self, _: Vec<std::path::PathBuf>, _: &mut App) {}
}

#[gpui::test]
fn the_rate_has_one_steady_room_whoever_draws_the_line(cx: &mut TestAppContext) {
    let app = Rc::new(State::default());
    app.rate.set(Some("Measuring FPS…"));
    app.facts.set(" · 1920×1080");
    let tokens = pm_design::Tokens::new(pm_design::Scheme::Dark, Default::default());
    let status = px(tokens.metrics.status);
    let (view, cx) = cx.add_window_view(|_, cx| {
        let mut editor = Editor::new(tokens, None, cx);
        editor.integration = Some(Rc::new(Playing(app.clone())));
        editor
    });
    let window = cx.update(|window, _| window.viewport_size());
    let room = app.room.clone();
    let mut drawn = || -> Option<Bounds<Pixels>> {
        view.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        room.borrow().as_ref().map(|live| live.bounds)
    };
    let row = drawn().expect("room for the rate in the shell's row");
    assert!(row.top() >= window.height - status && row.right() < window.width);
    assert!(row.size.width > px(0.) && row.size.height > px(0.));
    // Nothing beside it moves as the rate changes.
    for rate in ["Preview 9 fps", "Preview 10 fps", "Preview 120 fps"] {
        app.rate.set(Some(rate));
        assert_eq!(drawn(), Some(row), "{rate}");
        assert_eq!(*app.told.borrow(), rate);
    }
    // The extension comes up during playback, and has the line from then on.
    app.extension.set(Some(true));
    let own = drawn().expect("room for the rate in the extension's line");
    assert!(own.left() < row.left() && own.size.width == row.size.width);
    // One that draws the facts as one text leaves no room behind.
    app.extension.set(Some(false));
    assert_eq!(drawn(), None);
    // It reloads and comes back, then is turned off: the row has it again.
    app.extension.set(None);
    assert_eq!(drawn(), Some(row));
    app.extension.set(Some(true));
    assert_eq!(drawn(), Some(own));
    app.extension.set(None);
    assert_eq!(drawn(), Some(row));
    // An extension's own text in the place of the facts.
    app.rate.set(None);
    app.facts.set("HD");
    room.take();
    assert_eq!(drawn(), None);
}
