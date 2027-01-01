//! The Export sheet's settings are AppKit's own form on the Mac
//! (`export_form.rs`). Elsewhere no form takes them yet: the sheet draws them
//! with its other parts.
#![allow(dead_code)]
use crate::{session::Controller, settings_window::form::Form};
use gpui::{App, Context, Empty, IntoElement, Render, Window};
use pm_builtins::Publication;

/// The panel's node with the settings in it.
pub(crate) const PAGE: &str = "export.options";

pub(crate) struct ExportForm {
    pub form: Form,
}
/// Where the settings stand among the sheet's own parts.
pub(crate) struct Place {
    pub tall: f32,
}
impl Render for Place {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}
impl Controller {
    pub(crate) fn publish_export_form(&mut self, _: &Publication, _: &mut Context<Self>) {}
    pub(crate) fn leave_export_form(&self, _: &App) {}
}
