//! Linked-source status belongs to the window. File reads run on a worker
//! and a change in status never makes a project dirty.
use crate::session::Controller;
use gpui::{App, AppContext, Context, Task};
use pm_builtins::svg_import::{ImportedSvg, changed_on_disk, update_from_file};
use pm_kernel::{Caller, LayerCommand, Published};
use std::{collections::HashMap, path::PathBuf, time::Duration};

#[derive(Clone, Debug, PartialEq)]
struct Link {
    layer: String,
    path: PathBuf,
    hash: String,
}

#[derive(Default)]
pub(crate) struct Watch {
    document: Option<u64>,
    links: Vec<Link>,
    changed: HashMap<String, bool>,
    task: Option<Task<()>>,
}

fn links(published: &Published) -> Vec<Link> {
    let Some(root) = published.snapshot.root() else {
        return vec![];
    };
    let Some(comp) = pm_kernel::model::comp_node(root, published.snapshot.open_comp().as_deref())
    else {
        return vec![];
    };
    let Some(layers) = comp.get("layers") else {
        return vec![];
    };
    let pm_model::NodeKind::Array(layers) = layers.kind() else {
        return vec![];
    };
    layers
        .iter()
        .filter_map(|node| {
            let source = node.get("d")?.get("svgSource")?;
            let text =
                |n: &pm_model::Node, key: &str| n.get(key)?.to_value().as_str().map(str::to_owned);
            Some(Link {
                layer: text(node, "id")?,
                path: text(source, "path")?.into(),
                hash: text(source, "contentHash")?,
            })
        })
        .collect()
}

impl Controller {
    pub(crate) fn watch_svg_sources(&mut self, cx: &mut Context<Self>) {
        let Some(published) = &self.published else {
            return;
        };
        let document = published.snapshot.doc_id;
        let links = links(published);
        if self.svg_sources.document == Some(document) && self.svg_sources.links == links {
            return;
        }
        self.svg_sources = Watch {
            document: Some(document),
            links: links.clone(),
            ..Default::default()
        };
        if links.is_empty() {
            return;
        }
        self.svg_sources.task = Some(cx.spawn(async move |this, cx| {
            loop {
                let to_check = links.clone();
                let next: HashMap<_, _> = cx
                    .background_executor()
                    .spawn(async move {
                        to_check
                            .into_iter()
                            .map(|link| {
                                let changed = changed_on_disk(&link.path, &link.hash);
                                (link.layer, changed)
                            })
                            .collect()
                    })
                    .await;
                let current = this.update(cx, |v, cx| {
                    if v.published
                        .as_ref()
                        .is_none_or(|p| p.snapshot.doc_id != document)
                        || v.svg_sources.links != links
                    {
                        return false;
                    }
                    if v.svg_sources.changed != next {
                        v.svg_sources.changed = next;
                        v.refresh(cx);
                    }
                    true
                });
                if !matches!(current, Ok(true)) {
                    break;
                }
                cx.background_executor().timer(Duration::from_secs(1)).await;
            }
        }));
    }

    pub(crate) fn svg_changed_on_disk(&self) -> &HashMap<String, bool> {
        &self.svg_sources.changed
    }

    pub(crate) fn update_linked_svg(&mut self, layer: String, cx: &mut Context<Self>) {
        let (Some(session), Some(published)) = (&self.session, self.published.clone()) else {
            return;
        };
        let project = session.project.clone();
        let profile = self.profile.clone();
        let kernel = self.kernel.clone();
        let document = published.snapshot.doc_id;
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    update_from_file(
                        &kernel,
                        &project,
                        &published,
                        &profile,
                        &layer,
                        Caller::native(),
                    )
                    .map(|update| update.revision != published.revision())
                })
                .await;
            let _ = this.update(cx, |v, cx| {
                if v.published
                    .as_ref()
                    .is_some_and(|p| p.snapshot.doc_id == document)
                {
                    v.message = match result {
                        Ok(true) => "Updated the linked SVG".into(),
                        Ok(false) => "The linked SVG is up to date".into(),
                        Err(err) => err,
                    };
                    v.refresh(cx);
                }
            });
        })
        .detach();
    }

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
