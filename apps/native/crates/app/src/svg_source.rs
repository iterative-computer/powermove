//! The toast shown after an SVG import, offering to use it as an image.
use crate::session::Controller;
use gpui::{App, AppContext, Context};
use pm_builtins::svg_import::ImportedSvg;
use pm_kernel::LayerCommand;

impl Controller {
    pub(crate) fn show_svg_import_toast(
        &mut self,
        svg: &ImportedSvg,
        document: u64,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = &self.session else { return };
        let Some(published) = self.kernel.published(&session.project) else {
            return;
        };
        if published.snapshot.doc_id != document {
            return;
        }
        let composition = published.snapshot.open_comp();
        let layer = svg.layer.clone();
        let gradients = if svg.gradients { ", gradient kept" } else { "" };
        let shapes = if svg.shapes == 1 { "shape" } else { "shapes" };
        let message = format!(
            "{} → a group of {} editable {shapes}{gradients}",
            svg.file, svg.shapes
        );
        crate::v4_native::announce(&self.host.borrow().window, &message);
        let controller = cx.entity().downgrade();
        self.action_toast = Some(cx.new(|cx| {
            crate::action_toast::ToastView::with_action(
                message,
                "Use as image",
                move |cx: &mut App| {
                    let _ = controller.update(cx, |v, cx| {
                        if v.published.as_ref().is_none_or(|p| {
                            p.snapshot.doc_id != document || p.snapshot.open_comp() != composition
                        }) {
                            return;
                        }
                        let image = pm_kernel::new_id("L");
                        v.run_layer_plan(
                            crate::layer_commands::Plan {
                                label: "Use SVG as Image".into(),
                                commands: vec![
                                    LayerCommand::UseSvgImage {
                                        layer: layer.clone(),
                                        image: image.clone(),
                                        time: v.time(),
                                    }
                                    .into(),
                                ],
                                select: Some(vec![image]),
                                count_keys: None,
                            },
                            cx,
                        );
                    });
                },
                cx,
            )
        }));
        cx.notify();
    }
}
