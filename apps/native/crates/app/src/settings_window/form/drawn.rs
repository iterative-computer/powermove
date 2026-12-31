use crate::session::Controller;
use gpui::Context;
use pm_builtins::Publication;
use pm_design::Tokens;

pub(crate) struct Form {
    pub(super) publication: Option<Publication>,
}

impl Form {
    pub(crate) fn reset(&mut self) {}

    pub(crate) fn publish(&mut self, _: Publication, _: &Tokens, _: &mut Context<Controller>) {}

    pub(crate) fn take_publication(&mut self) -> Option<Publication> {
        None
    }

    pub(crate) fn reveal(&mut self, _: &str) {}

    pub(crate) fn show_memory_status(
        &mut self,
        _: &str,
        _: bool,
        _: &Tokens,
        _: &mut Context<Controller>,
    ) {
    }

    pub(crate) fn refresh_panel_previews(&self, _: &Controller, _: &mut Context<Controller>) {}
}
