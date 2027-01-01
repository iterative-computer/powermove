//! Settings' ⓘ in a GPUI page, where the page draws its own.
use gpui::{prelude::*, *};

pub(crate) enum InfoButton {}
impl InfoButton {
    pub(crate) fn new(_: &str, _: f32, _: &Window) -> Option<Self> {
        None
    }
    pub(crate) fn set_text(&self, _: &str) {
        match *self {}
    }
}
impl Render for InfoButton {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}
