//! The Export sheet's settings, in AppKit's own form as Settings' page is
//! (`settings_window::form`): the same cards, rows, pop-ups, switches and
//! scrolling. The panel marks where they go in its sheet (`settingsLayout:
//! "page"`) and still owns what is in them and what a change does.
use crate::{
    session::Controller,
    settings_window::{
        base_tokens,
        form::{Form, Page, soften},
    },
};
use gpui::{prelude::*, *};
use gpui_macos::{composition, hierarchy};
use objc2::rc::Retained;
use objc2_app_kit::{NSScrollView, NSScrollerStyle, NSView};
use objc2_foundation::{NSPoint, NSRect, NSSize};
use pm_builtins::Publication;
use pm_surface::Id;

/// The panel's node with the settings in it.
pub(crate) const PAGE: &str = "export.options";

/// The form and the place it has in the sheet.
pub(crate) struct ExportForm {
    pub form: Form,
    place: Entity<Place>,
}
impl ExportForm {
    /// Out of the sheet: the panel shows something else there.
    fn leave(&self, cx: &App) {
        let scroll = &self.place.read(cx).scroll;
        composition::conceal(scroll);
        hierarchy::remove(scroll);
    }
}

/// Where the settings stand among the sheet's own parts.
pub(crate) struct Place {
    scroll: Retained<NSScrollView>,
    /// How tall the node shown is, and the one before it, which the sheet
    /// still draws until its next page has compiled.
    tall: Vec<(Id, f32)>,
}
impl Place {
    /// How tall all of `node` is: the sheet shows as much as it has room for.
    pub fn tall(&self, node: Id) -> f32 {
        let known = self.tall.iter().find(|(id, _)| *id == node).or(self.tall.first());
        known.map_or(0., |(_, tall)| *tall)
    }
    fn measured(&mut self, node: Id, tall: f32) {
        self.tall.retain(|(id, _)| *id != node);
        self.tall.insert(0, (node, tall));
        self.tall.truncate(2);
    }
}
impl Render for Place {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let scroll = self.scroll.clone();
        canvas(|_, _, _| (), move |bounds, _, window, _| stand(&scroll, bounds, window)).size_full()
    }
}
/// The cards stand on the sheet's own edges; the scroll view runs to the
/// window's, where its scroller belongs.
fn stand(scroll: &NSScrollView, bounds: Bounds<Pixels>, window: &Window) {
    let Some(host) = pm_shell::appkit::gpui_view(window) else {
        return;
    };
    let inset = pm_shell::scale().settings.page_inset as f64;
    let (x, y) = (f32::from(bounds.origin.x) as f64, f32::from(bounds.origin.y) as f64);
    let (w, h) = (f32::from(bounds.size.width) as f64, f32::from(bounds.size.height) as f64);
    let y = if host.isFlipped() { y } else { host.bounds().size.height - y - h };
    let frame = NSRect::new(NSPoint::new(x - inset, y), NSSize::new(w + 2. * inset, h));
    if scroll.frame() != frame {
        scroll.setFrame(frame);
    }
    if unsafe { scroll.superview() }.is_none_or(|on| !std::ptr::eq::<NSView>(&*on, &*host)) {
        hierarchy::add(&host, scroll, None);
        composition::expose(&host, scroll);
    }
    scroll.setHidden(false);
    soften(scroll);
}

impl Controller {
    /// The settings in `publication`, shown in the form, or the form taken
    /// out of a sheet with none (its queue, an export under way).
    pub(crate) fn publish_export_form(&mut self, publication: &Publication, cx: &mut Context<Self>) {
        let page = publication.surface.nodes().values().find(|node| crate::v4_compile::is_form(node));
        let Some(page) = page.map(|node| node.id) else {
            return self.leave_export_form(cx);
        };
        if self.builtins.export_form.is_none() {
            let Some(mtm) = objc2::MainThreadMarker::new() else {
                return;
            };
            let scroll = NSScrollView::new(mtm);
            scroll.setDrawsBackground(false);
            scroll.setHasVerticalScroller(true);
            scroll.setAutohidesScrollers(true);
            scroll.setScrollerStyle(NSScrollerStyle::Overlay);
            let t = pm_shell::scale();
            let width = t.metrics.sheet_width_wide as f64 - 2. * (t.metrics.sheet_inset - t.settings.page_inset) as f64;
            scroll.setFrameSize(NSSize::new(width, t.metrics.sheet_body_max as f64));
            let form = Form::new(Page::Export, &scroll);
            let place = cx.new(|_| Place { scroll, tall: vec![] });
            self.builtins.natives.views.borrow_mut().insert(PAGE.into(), place.clone().into());
            self.builtins.export_form = Some(ExportForm { form, place });
        }
        let tokens = base_tokens(&self.host.borrow().tokens);
        let Some(ExportForm { form, place }) = &mut self.builtins.export_form else {
            return;
        };
        form.publish(publication.clone(), &tokens, cx);
        let tall = form.height() as f32;
        place.clone().update(cx, |place, cx| {
            place.measured(page, tall);
            cx.notify();
        });
    }
    pub(crate) fn leave_export_form(&self, cx: &App) {
        if let Some(form) = &self.builtins.export_form {
            form.leave(cx);
        }
    }
}
