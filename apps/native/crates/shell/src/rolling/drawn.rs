//! The words as we draw them.
use gpui::*;

/// One line of words that rolls over into the next one.
#[derive(Clone, Default)]
pub(crate) struct Rolling {
    text: SharedString,
}
impl Rolling {
    /// Says `text` from now on, at once or rolling over to it.
    pub(crate) fn say(&mut self, text: &str, _rolls: bool) {
        if self.text != text {
            self.text = text.to_owned().into();
        }
    }
    /// The words at `size` in `ink`; asks for frames while they change.
    pub(crate) fn element(&self, size: f32, ink: u32) -> AnyElement {
        div()
            .flex_none()
            .whitespace_nowrap()
            .text_size(px(size))
            .text_color(rgb(ink))
            .child(self.text.clone())
            .into_any_element()
    }
}
