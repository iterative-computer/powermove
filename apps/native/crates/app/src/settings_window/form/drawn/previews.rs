//! Settings › Panels & Effects: a running panel's own picture in its row.
//! Settings never starts a panel to have one.
use super::*;
use crate::{panel_library as library, panel_library_preview as covers};
use pm_shell::symbol::{Weight, picture, symbol};
use std::sync::Arc;

const WIDTH: f32 = 80.;
const HEIGHT: f32 = 50.;

/// By panel: asked for, or what came of it.
pub(super) type Panels = HashMap<String, Option<Arc<RenderImage>>>;

/// A cover at the row's size (at 2x), its proportions kept.
fn small(png: &[u8]) -> Option<Arc<RenderImage>> {
    let full = image::load_from_memory_with_format(png, image::ImageFormat::Png).ok()?;
    let small = full.resize(2 * WIDTH as u32, 2 * HEIGHT as u32, image::imageops::FilterType::Triangle).into_rgba8();
    picture(small.width(), small.height(), small.into_raw())
}

impl Form {
    /// The listed panels that run and have no picture yet. Those that no
    /// longer run give theirs up.
    fn running(&mut self, editor: &Controller) -> Vec<String> {
        let Some(publication) = &self.publication else { return vec![] };
        let mut new = vec![];
        for node in publication.surface.nodes().values() {
            let meta = metadata(node);
            let Some(id) = meta["panelPreview"].as_str() else { continue };
            let drawn = editor.extensions.surfaces.get(id).is_some_and(|(title, _)| title.is_some())
                && editor.builtins.views.contains_key(id);
            if meta["panelEnabled"] != true || !drawn {
                self.panels.remove(id);
            } else if !self.panels.contains_key(id) {
                self.panels.insert(id.to_owned(), None);
                new.push(id.to_owned());
            }
        }
        new
    }
}

impl Controller {
    pub(crate) fn refresh_panel_previews(&mut self, cx: &mut Context<Self>) {
        let Some(mut form) = self.builtins.settings_form.take() else { return };
        let new = form.running(self);
        self.builtins.settings_form = Some(form);
        if new.is_empty() {
            return;
        }
        let live = new
            .iter()
            .filter_map(|id| Some((id.clone(), self.builtins.views.get(id)?.read(cx).publication.clone())))
            .collect();
        let cards = new
            .into_iter()
            .map(|id| library::PanelCard { title: id.clone(), id, origin: library::Origin::Yours, open: true })
            .collect();
        let kernel = self.kernel.clone();
        let project = self.session.as_ref().map(|s| s.project.clone());
        let tokens = self.host.borrow().tokens.clone();
        let dir = crate::media::cache_root(&self.profile).join("panel-covers-v1");
        cx.spawn(async move |this, cx| {
            let drawn: Vec<_> = cx
                .background_executor()
                .spawn(async move {
                    covers::capture(kernel, project, cards, live, tokens, dir, Default::default())
                        .into_iter()
                        .filter(|(_, png)| !covers::blank(png))
                        .filter_map(|(id, png)| Some((id, small(&png)?)))
                        .collect()
                })
                .await;
            let _ = this.update(cx, |owner, cx| {
                let Some(form) = owner.builtins.settings_form.as_mut() else { return };
                for (id, image) in drawn {
                    // One turned off meanwhile has no place any more.
                    if let Some(place) = form.panels.get_mut(&id) {
                        *place = Some(image);
                    }
                }
                owner.refresh_settings_window(cx);
            });
        })
        .detach();
    }
}

impl Draw<'_, '_> {
    /// The panel's picture, or a window's mark until there is one.
    pub(super) fn panel_picture(&self, id: &str) -> Div {
        let t = self.t;
        let radius = t.radius.nested(t.settings.group_radius, t.settings.row_inset);
        let frame = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .w(px(WIDTH))
            .h(px(HEIGHT))
            .rounded(px(radius))
            .border_1()
            .border_color(rgb(t.colors.hairline))
            .bg(rgb(t.colors.panel_secondary));
        match self.form.panels.get(id).cloned().flatten() {
            Some(image) => frame.child(
                img(image).size_full().object_fit(ObjectFit::Contain).rounded(px((radius - 1.).max(0.))),
            ),
            None => frame.child(symbol("macwindow", t.settings.poster_symbol, Weight::Regular, t.colors.faint, self.window)),
        }
    }
}
