//! The pill as we draw it.
use super::{Item, Lead, MARGIN};
use gpui::{prelude::*, *};

pub struct GlassBar {
    size: (f64, f64),
}
/// A button was pressed: its index.
impl EventEmitter<usize> for GlassBar {}

impl GlassBar {
    pub fn new(
        label: &str,
        _items: &[Item<'_>],
        _identifier: &str,
        _t: &pm_design::Tokens,
        _window: &Window,
        _cx: &mut Context<Self>,
    ) -> Self {
        let mut bar = Self { size: (0., 0.) };
        bar.set_label(label);
        bar
    }
    pub fn set_ground(&mut self, _ground: u32) {}
    pub fn set_there(&mut self, _there: f32) {}
    pub fn set_label(&mut self, label: &str) {
        self.set_lines(label, "", None);
    }
    pub fn set_lines(&mut self, _label: &str, _detail: &str, _color: Option<u32>) {}
    pub fn set_status(&mut self, _lead: Lead, _tone: Option<u32>, _stacked: bool) {}
    pub fn set_text_room(&mut self, _room: f64) {}
    pub fn set_tail(&mut self, _tail: &str, _ink: u32) {}
    pub fn hold(&mut self, _all: Vec<(usize, String, String)>, _within: f64, _most: f64) {}
    pub fn set_title(&mut self, _index: usize, _title: &str) {}
    pub fn expect(&mut self, _index: usize, _title: &str) {}
    pub fn spare(&self) -> f64 {
        0.
    }
    pub fn set_help(&self, _index: usize, _help: &str) {}
    /// The slot's size: the capsule and its margin all round.
    pub fn size(&self) -> (f32, f32) {
        ((self.size.0 + 2. * MARGIN) as f32, (self.size.1 + 2. * MARGIN) as f32)
    }
    pub fn keep(&self) {}
    /// The capsule's height.
    pub fn height(&self) -> f32 {
        self.size.1 as f32
    }
}
impl Render for GlassBar {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}
