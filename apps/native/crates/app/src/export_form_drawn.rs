//! The Export sheet's settings, drawn as Settings' page is
//! (`settings_window::form`): the same cards, rows, pop-ups and switches.
//! `export_form.rs` is the Mac's side.
use crate::{
    session::Controller,
    settings_window::{
        base_tokens,
        form::{Form, Page},
    },
};
use gpui::{prelude::*, *};
use pm_builtins::Publication;

/// The panel's node with the settings in it.
pub(crate) const PAGE: &str = "export.options";

pub(crate) struct ExportForm {
    pub form: Form,
    place: Entity<Place>,
}
/// Where the settings stand among the sheet's own parts.
pub(crate) struct Place {
    owner: WeakEntity<Controller>,
    /// How tall all of them are: the sheet shows as much as it has room for.
    pub tall: f32,
    /// Whether they have been laid out, so that `tall` is no guess.
    pub known: bool,
}
impl Render for Place {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let place = cx.weak_entity();
        let form = self.owner.update(cx, |v, cx| {
            let tokens = base_tokens(&v.host.borrow().tokens);
            let form = &mut v.builtins.export_form.as_mut()?.form;
            // As the last frame laid it out: a new height asks for a frame.
            let tall = form.height();
            cx.defer(move |cx| {
                let _ = place.update(cx, |place, cx| {
                    if tall > 0. && (place.tall != tall || !place.known) {
                        (place.tall, place.known) = (tall, true);
                        cx.notify();
                    }
                });
            });
            Some(form.render(&tokens, window, cx))
        });
        div().size_full().flex().flex_col().children(form.ok().flatten())
    }
}

impl Controller {
    /// The settings in `publication`, shown in the form.
    pub(crate) fn publish_export_form(&mut self, publication: &Publication, cx: &mut Context<Self>) {
        if !publication.surface.nodes().values().any(|node| crate::v4_compile::is_form(node)) {
            return;
        }
        if self.builtins.export_form.is_none() {
            let owner = cx.weak_entity();
            let place = cx.new(|_| Place { owner, tall: pm_shell::scale().metrics.sheet_body_max, known: false });
            self.builtins.natives.views.borrow_mut().insert(PAGE.into(), place.clone().into());
            self.builtins.export_form = Some(ExportForm { form: Form::new(Page::Export), place });
        }
        let tokens = base_tokens(&self.host.borrow().tokens);
        let Some(ExportForm { form, place }) = &mut self.builtins.export_form else {
            return;
        };
        form.publish(publication.clone(), &tokens, cx);
        place.update(cx, |_, cx| cx.notify());
    }
    /// Drawn with its sheet, it leaves with it.
    pub(crate) fn leave_export_form(&self, _: &App) {}
}
