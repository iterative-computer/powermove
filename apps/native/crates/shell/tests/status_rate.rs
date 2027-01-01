//! The playback rate in the status line is written by the app, outside the
//! window's frames: the line says where, every time it is drawn, and nowhere
//! once something else stands there.
use gpui::{AnyElement, App, Context, TestAppContext, Window, px};
use pm_shell::{
    Command,
    integration::{Integration, LiveSlot},
    layout::Rect,
    view::Editor,
};
use std::{cell::Cell, rc::Rc};

struct Playing {
    facts: Rc<Cell<&'static str>>,
    room: LiveSlot,
}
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
        self.facts.get().into()
    }
    fn status_live(&self, _: &App) -> Option<(String, LiveSlot)> {
        Some(("Preview 24 fps".into(), self.room.clone()))
    }
    fn drop_paths(&self, _: Vec<std::path::PathBuf>, _: &mut App) {}
}

#[gpui::test]
fn the_status_line_leaves_room_for_the_rate(cx: &mut TestAppContext) {
    let (facts, room) = (Rc::new(Cell::new("Preview 24 fps · 1920×1080")), LiveSlot::default());
    let app = Playing { facts: facts.clone(), room: room.clone() };
    let tokens = pm_design::Tokens::new(pm_design::Scheme::Dark, Default::default());
    let status = px(tokens.metrics.status);
    let (view, cx) = cx.add_window_view(|_, cx| {
        let mut editor = Editor::new(tokens, None, cx);
        editor.integration = Some(Rc::new(app));
        editor
    });
    cx.run_until_parked();
    let window = cx.update(|window, _| window.viewport_size());
    let live = room.take().expect("room for the rate");
    assert!(live.bounds.top() >= window.height - status && live.bounds.right() < window.width);
    assert!(live.bounds.size.width > px(0.) && live.size > px(0.));
    facts.set("HD");
    view.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    assert!(room.borrow().is_none(), "an extension's own text stands there");
}
