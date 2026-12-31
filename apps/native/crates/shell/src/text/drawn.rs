use super::*;
use std::rc::Rc;

pub fn available(_: &Window) -> bool {
    true
}

pub struct TextField {
    value: String,
}
impl EventEmitter<TextEvent> for TextField {}
impl TextField {
    pub fn set_disabled(&mut self, _: bool) {}
    pub fn set_error(&mut self, _: bool) {}
    pub fn set_password(&mut self, _: bool) {}
    pub fn new(
        _: TextKind,
        _: &str,
        value: &str,
        _: pm_design::Tokens,
        _: &Window,
        _: &mut Context<Self>,
    ) -> Self {
        Self {
            value: value.into(),
        }
    }
    pub fn code_editor(&mut self, _: &str) {}
    pub fn set_code(&mut self, _: &str) {}
    pub fn set_ink(&mut self, _: Option<u32>) {}
    pub fn set_fill(&mut self, _: bool) {}
    pub fn set_escape_cancels(&mut self, _: bool) {}
    pub fn set_bare(&mut self, _: bool) {}
    pub fn set_segment(&mut self, _: bool) {}
    pub fn set_level(&mut self, _: Option<(f64, f64)>) {}
    pub fn set_prefix(&mut self, _: Option<FieldPrefix>) {}
    pub fn set_slim(&mut self, _: bool) {}
    pub fn set_inline_name(&mut self, _: bool) {}
    pub fn set_unit(&mut self, _: Option<SharedString>) {}
    pub fn set_stepper(&mut self, _: bool) {}
    pub fn snapshot_pending(&self) -> bool {
        false
    }
    pub fn set_build_snapshot(&mut self, _: Option<crate::native_control::BuildSnapshot>) -> bool {
        false
    }
    pub fn set_paste_handler(&mut self, _: Rc<dyn Fn() -> bool>) {
    }
    pub fn set_placeholder(&mut self, _: &str) {}
    pub fn keep(&self) {}
    pub fn set_label(&self, _: &str) {}
    pub fn set_number_reader(&self, _: NumberReader) {}
    pub fn set_host_navigation(&self, _: bool) {}
    pub fn value(&self) -> &str {
        &self.value
    }
    pub fn is_editing(&self) -> bool {
        false
    }
    pub fn editing_text(&self) -> String {
        self.value.clone()
    }
    pub fn replace_text(&mut self, _: &str, _: &mut Context<Self>) {}
    pub fn has_keyboard(&self) -> bool {
        false
    }
    pub fn begin_editing(&mut self, _: &mut Context<Self>) {}
    pub fn blur(&mut self, _: &mut Context<Self>) {}
    pub fn begin_editing_selecting_all(&mut self, _: &mut Context<Self>) {}
    pub fn begin_editing_selecting_to(&mut self, _: usize, _: &mut Context<Self>) {}
    pub fn set_tokens(&mut self, _: pm_design::Tokens) {}
    pub fn set_value_from_host(&mut self, _: &str, _: u64, _: &mut Context<Self>) {}
    pub fn host_set(&self, _: u64) -> bool {
        false
    }
    pub fn put_in_composer(
        &mut self,
        _: &str,
        _: u64,
        _: u64,
        _: Option<usize>,
        _: &mut Context<Self>,
    ) {
    }
    pub fn composer_height_capped(&self, _: &mut Window, _: f32) -> f32 {
        0.
    }
    pub fn composer_height(&self, _: &mut Window) -> f32 {
        0.
    }
    pub fn composer_submission(&mut self) -> Option<String> {
        None
    }
    pub fn composer_epoch(&self) -> Option<u64> {
        None
    }
    pub fn set_composer_value(&mut self, _: &str, _: u64, _: Option<&str>, _: &mut Context<Self>) {}
    pub fn set_value(&mut self, _: &str, _: &mut Context<Self>) {}
}
impl Render for TextField {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}
