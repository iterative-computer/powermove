//! Import Media from the UI. Pickers and drops land here on the main thread;
//! probing, byte retention and the kernel's reply all wait on a worker.
use crate::{platform, session::Controller};
use gpui::{App, Context};
use pm_builtins::media_import::{ImportProgress, ImportRequest, Outcome, SvgPlacement, extensions};
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    path::PathBuf,
    rc::Rc,
    sync::{Arc, atomic::AtomicBool},
};

#[derive(Debug)]
struct ReceivedMedia(crate::gpui_system::ReceivedDrop);

impl pm_builtins::media_import::ReceivedMedia for ReceivedMedia {
    fn owns(&self, path: &std::path::Path) -> bool {
        self.0.owns(path)
    }

    fn keep(&self, paths: &[PathBuf]) {
        self.0.keep(paths);
    }
}

pub(crate) fn lookup_received_drop(
    paths: &[PathBuf],
) -> Option<Arc<dyn pm_builtins::media_import::ReceivedMedia>> {
    Some(Arc::new(ReceivedMedia(
        crate::gpui_system::ReceivedDrop::for_paths(paths)?,
    )))
}

/// An extension's `assets.import`: the realm promise to answer and the held file.
pub(crate) struct ExtensionImport {
    pub answer: u64,
    pub file: u64,
}

/// Who hears how a queued batch ended.
pub(crate) enum ImportCaller {
    Extension(ExtensionImport),
    /// A panel's `media.importFiles`: one answer for all its batches.
    Files(Rc<RefCell<FilesImport>>),
}

/// `media.importFiles` while its batches run.
pub(crate) struct FilesImport {
    /// Batches that have not ended.
    left: usize,
    assets: Vec<String>,
    /// Files that could not be imported, and why.
    failed: Vec<(String, String)>,
    /// What stopped a whole batch.
    error: Option<String>,
    #[allow(clippy::type_complexity)]
    reply: Option<Box<dyn FnOnce(Result<Value, String>)>>,
}

impl FilesImport {
    /// One batch ended. The last one answers: what is in the project now and
    /// what could not be read, or, when nothing came in, why.
    fn ended(&mut self, result: Result<&Outcome, &str>, assets: impl FnOnce(&[String]) -> Value) {
        match result {
            Ok(outcome) => {
                self.assets.extend(outcome.assets.iter().cloned());
                self.failed.extend(outcome.failed.iter().cloned());
                if outcome.cancelled {
                    self.error.get_or_insert_with(|| "Import cancelled".into());
                }
            }
            Err(error) => {
                self.error.get_or_insert_with(|| error.to_owned());
            }
        }
        self.left = self.left.saturating_sub(1);
        if self.left > 0 {
            return;
        }
        let Some(reply) = self.reply.take() else { return };
        if self.assets.is_empty() {
            let failed = self.failed.iter().map(|(file, why)| format!("{file}: {why}"));
            let why: Vec<String> = self.error.take().into_iter().chain(failed).collect();
            if !why.is_empty() {
                return reply(Err(why.join(" · ")));
            }
        }
        // A batch that stopped after another came in.
        let stopped = self.error.take().map(|why| json!({"name": null, "error": why}));
        let failed: Vec<Value> = self
            .failed
            .iter()
            .map(|(name, error)| json!({"name": name, "error": error}))
            .chain(stopped)
            .collect();
        reply(Ok(json!({"assets": assets(&self.assets), "failed": failed})));
    }
}

/// What `media.importFiles` says of each asset, from the project's own record.
fn imported_assets(published: Option<&pm_kernel::Published>, ids: &[String]) -> Value {
    let assets = published.and_then(|p| p.snapshot.root()).and_then(|root| root.get("assets"));
    ids.iter()
        .map(|id| {
            let record = assets.and_then(|assets| assets.get(id));
            let field = |name: &str| {
                let value = record.and_then(|record| record.get(name)).map(|node| node.to_value());
                let text = value.as_ref().and_then(|v| v.as_str()).map(Value::from);
                text.or_else(|| value.as_ref().and_then(|v| v.as_f64()).map(Value::from))
                    .unwrap_or(Value::Null)
            };
            json!({"id": id, "name": field("name"), "kind": field("kind"),
                "duration": field("dur"), "width": field("w"), "height": field("h")})
        })
        .collect()
}

impl Controller {
    /// File ▸ Import…, Project panel Import and Replace. `place` adds a layer
    /// per file at the playhead, as `PM.pickFiles` does. Import takes files
    /// and folders: a folder of numbered frames, or one numbered frame with
    /// its run beside it, is offered as an image sequence (`plan_import`).
    pub(crate) fn pick_media(
        &mut self,
        replace: Option<String>,
        place: bool,
        cx: &mut Context<Self>,
    ) {
        if self.session.is_none() {
            self.message = "Open a project before importing media".into();
            cx.notify();
            return;
        }
        let window = self.host.borrow().window.clone();
        let rx = if replace.is_some() {
            platform::import_paths(&window, false, false, &extensions())
        } else {
            platform::import_media_paths(&window, &extensions())
        };
        cx.spawn(async move |this, cx| {
            if let Ok(paths) = rx.recv().await
                && !paths.is_empty()
            {
                if replace.is_none() {
                    // `plan_import` scans sibling directories for image
                    // sequences; run it off the main thread so large folders
                    // (Downloads, Desktop, iCloud) never block the UI.
                    let plan = cx
                        .background_executor()
                        .spawn(async move { plan_import(paths, false) })
                        .await;
                    let _ = this.update(cx, |v, cx| {
                        if v.session.is_none() {
                            return;
                        }
                        let place_at = (place && v.places_imports()).then(|| v.time());
                        let mut plan = plan;
                        if place && place_at.is_none() {
                            v.place_svg_files(&mut plan.files, cx);
                        }
                        v.bring(
                            plan,
                            place_at.map(|at| (at, None)),
                            None,
                            None,
                            SvgPlacement::default(),
                            cx,
                        );
                    });
                } else {
                    let _ = this.update(cx, |v, cx| {
                        v.import(
                            ImportRequest {
                                paths,
                                replace,
                                place_at: None,
                                ..Default::default()
                            },
                            cx,
                        );
                    });
                }
            }
        })
        .detach();
    }
    /// Layer ▸ Add 3D Layer ▸ Import 3D Model…: the open panel for models,
    /// then a 3D layer for each one once its asset lands (`add_3d`).
    pub(crate) fn pick_models(&mut self, cx: &mut Context<Self>) {
        if self.session.is_none() {
            self.message = "Open a project before importing a 3D model".into();
            cx.notify();
            return;
        }
        let model_extensions = [
            pm_scene3d::import::path::EXTENSIONS,
            pm_scene3d::import::path::UNSUPPORTED,
        ]
        .concat();
        let rx = platform::import_paths(&self.host.borrow().window, false, true, &model_extensions);
        cx.spawn(async move |this, cx| {
            if let Ok(paths) = rx.recv().await
                && !paths.is_empty()
            {
                let _ = this.update(cx, |v, cx| {
                    v.import(
                        ImportRequest {
                            paths,
                            models: true,
                            add_3d: true,
                            ..Default::default()
                        },
                        cx,
                    );
                });
            }
        })
        .detach();
    }
    /// One Undo step adds a model layer per imported model, selected.
    fn add_imported_models(&mut self, assets: Vec<String>, cx: &mut Context<Self>) {
        let Some(session) = &self.session else { return };
        let Some(published) = self.kernel.published(&session.project) else {
            return;
        };
        let pairs: Vec<(String, String)> = assets
            .into_iter()
            .map(|a| (a, pm_kernel::new_id("L")))
            .collect();
        match pm_panel_studio3d::properties::add_models(&published, self.time(), &pairs) {
            Ok((label, commands, select)) => self.run_layer_plan_at(
                crate::layer_commands::Plan {
                    label,
                    commands,
                    select: Some(select),
                    count_keys: None,
                },
                Some(published.revision()),
                cx,
            ),
            Err(error) => {
                self.message = error.to_string();
                cx.notify();
            }
        }
    }
    /// File ▸ Import Folder…, Project panel Import Folder.
    pub(crate) fn pick_media_folder(&mut self, folder: Option<String>, cx: &mut Context<Self>) {
        if self.session.is_none() {
            self.message = "Open a project before importing media".into();
            cx.notify();
            return;
        }
        let rx = platform::import_paths(&self.host.borrow().window, true, false, &[]);
        cx.spawn(async move |this, cx| {
            if let Ok(paths) = rx.recv().await
                && !paths.is_empty()
            {
                let _ = this.update(cx, |v, cx| {
                    // The folder is linked: it stays in sync with Finder.
                    v.import(
                        ImportRequest {
                            paths,
                            folder,
                            keep_folders: true,
                            ..Default::default()
                        },
                        cx,
                    );
                });
            }
        })
        .detach();
    }
    /// Paste with media on the pasteboard (`pasteMedia`): files copied in
    /// Finder, or a copied picture such as a screenshot, become layers at the
    /// playhead, stored with the project as an import stores them.
    pub(crate) fn paste_media(&mut self, cx: &mut Context<Self>) -> bool {
        if let Some(svg) = platform::pasteboard_svg() {
            return self.paste_svg(svg, cx);
        }
        platform::pasteboard_media().is_some_and(|media| self.paste_pasted(media, cx))
    }
    fn paste_svg(&mut self, text: String, cx: &mut Context<Self>) -> bool {
        let Some(published) = self.published.as_ref() else {
            return false;
        };
        let document = published.snapshot.doc_id;
        let comp = published.snapshot.open_comp();
        let place_at = Some(self.time());
        cx.spawn(async move |this, cx| {
            let staged = cx
                .background_executor()
                .spawn(async move { stage_pasted_svg(&text) })
                .await;
            let _ = this.update(cx, |v, cx| {
                if v.published
                    .as_ref()
                    .is_none_or(|p| p.snapshot.doc_id != document || p.snapshot.open_comp() != comp)
                {
                    return;
                }
                match staged {
                    Ok((dir, path)) => v.import(
                        ImportRequest {
                            paths: vec![path],
                            place_at,
                            staged: Some(dir),
                            ..Default::default()
                        },
                        cx,
                    ),
                    Err(reason) => {
                        v.message = reason;
                        cx.notify();
                    }
                }
            });
        })
        .detach();
        true
    }

    pub(crate) fn paste_pasted(
        &mut self,
        media: platform::PastedMedia,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.session.is_none() {
            return false;
        }
        let place_at = self.places_imports().then(|| self.time());
        match media {
            platform::PastedMedia::Files(mut paths) => {
                // Files that are no media (a copied document) are not a
                // paste for the importer: the app's own clipboard has it.
                if !pasted_files_hold_media(&paths) {
                    return false;
                }
                if place_at.is_none() {
                    self.place_svg_files(&mut paths, cx);
                    if paths.is_empty() {
                        return true;
                    }
                }
                self.import(
                    ImportRequest {
                        paths,
                        place_at,
                        ..Default::default()
                    },
                    cx,
                );
            }
            platform::PastedMedia::Image { data, png } => {
                // Converting and writing a large screenshot is worker work.
                let staged = cx
                    .background_executor()
                    .spawn(async move { stage_pasted_image(data, png) });
                cx.spawn(async move |this, cx| {
                    let staged = staged.await;
                    let _ = this.update(cx, |v, cx| match staged {
                        Some((dir, path)) => v.import(
                            ImportRequest {
                                paths: vec![path],
                                place_at,
                                staged: Some(dir),
                                ..Default::default()
                            },
                            cx,
                        ),
                        None => {
                            v.message = "The copied image could not be read".into();
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
        }
        true
    }
    /// Explicit SVG imports land in the composition even when ordinary
    /// media imports are sent to the Project panel by default.
    fn place_svg_files(&mut self, paths: &mut Vec<PathBuf>, cx: &mut Context<Self>) {
        let svg: Vec<_> = paths
            .extract_if(.., |path| pm_builtins::media_import::is_svg_path(path))
            .collect();
        if !svg.is_empty() {
            self.import(
                ImportRequest {
                    paths: svg,
                    place_at: Some(self.time()),
                    ..Default::default()
                },
                cx,
            );
        }
    }

    /// Files dropped on the window: projects open, media lands at the
    /// playhead. On Home there is no playhead: media starts a new project.
    pub(crate) fn import_dropped(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        if self.home_shown() {
            return self.drop_on_home(paths, cx);
        }
        let place = self.places_imports().then(|| (self.time(), None));
        self.import_drop(paths, false, place, None, SvgPlacement::default(), cx);
    }
    /// Settings › Media › Add Imported Media to the Timeline.
    pub(crate) fn places_imports(&self) -> bool {
        self.pro_media.preferences().import_to_timeline
    }
    /// The Tracks timeline as it is: several files imported to the
    /// playhead lie end to end there instead of on top of each other, and a
    /// drop onto a specific track targets that lane first.
    fn track_run(
        &self,
        preferred_lane: Option<(bool, u32)>,
        cx: &App,
    ) -> Option<pm_builtins::media_import::TrackRun> {
        use pm_panel_timeline::{TimelineMode, tracks::Area};
        let model = self.builtins.timeline.as_ref()?.read(cx).model();
        if model.mode != TimelineMode::Tracks {
            return None;
        }
        let layout = pm_panel_timeline::tracks::layout(&model.index, &model.reveal);
        let occupied = layout
            .items
            .iter()
            .filter(|i| i.area != Area::Captions)
            .map(|i| (i.area == Area::Audio, i.lane as u32, i.from, i.from + i.duration))
            .collect();
        Some(pm_builtins::media_import::TrackRun {
            occupied,
            preferred_lane,
        })
    }
    /// Whether several files imported at once lie one after another.
    pub(crate) fn lays_imports_end_to_end(&self, cx: &App) -> bool {
        self.places_imports() && self.track_run(None, cx).is_some()
    }
    /// Files dropped on the viewer: placed at the playhead, on top.
    pub(crate) fn drop_on_viewer(
        &mut self,
        paths: Vec<PathBuf>,
        alt: bool,
        cx: &mut Context<Self>,
    ) {
        self.drop_on_viewer_at(paths, alt, None, cx);
    }

    pub(crate) fn drop_on_viewer_at(
        &mut self,
        paths: Vec<PathBuf>,
        alt: bool,
        center: Option<(f64, f64)>,
        cx: &mut Context<Self>,
    ) {
        let at = self.time();
        let svg = svg_drop_placement(alt, center, None);
        self.import_drop(paths, alt, Some((at, Some(0))), None, svg, cx);
    }
    /// Files dropped on the Project panel: assets in `folder`, no layers.
    pub(crate) fn import_to_panel(
        &mut self,
        paths: Vec<PathBuf>,
        folder: Option<String>,
        as_folder: bool,
        cx: &mut Context<Self>,
    ) {
        self.import_drop(paths, as_folder, None, folder, SvgPlacement::default(), cx);
    }
    /// Media dropped on the timeline: Finder files at the time and place in
    /// the stack under the pointer, or the Project panel's dragged items.
    pub(crate) fn drop_media(
        &mut self,
        drop: crate::timeline_surface::MediaDrop,
        cx: &mut Context<Self>,
    ) {
        use crate::timeline_surface::Dropped;
        match drop.what {
            Dropped::Files { paths, alt } => {
                let svg = svg_drop_placement(alt, None, Some(self.time()));
                self.import_drop_on_track(
                    paths,
                    alt,
                    Some((drop.at, drop.index)),
                    None,
                    drop.target_track,
                    svg,
                    cx,
                )
            }
            Dropped::ProjectItems | Dropped::ProjectItemsAsImage => {
                self.place_project_items_on_track(
                    drop.at,
                    drop.index,
                    drop.target_track,
                    svg_drop_placement(
                        matches!(drop.what, Dropped::ProjectItemsAsImage),
                        None,
                        Some(self.time()),
                    ),
                    cx,
                )
            }
        }
    }
    /// The Project panel's dragged items placed at `at` from stack `index`
    /// (the timeline, the viewer): one Undo step, the new layers selected.
    /// An effect dragged from the Effects panel and dropped on a layer (or,
    /// with none under the pointer, the selected layer, as v1.2.0): added at
    /// the playhead in one Undo step, as the panel's Add adds it. Audio
    /// layers take no effects; nothing to take it says so.
    pub(crate) fn drop_effect(
        &mut self,
        drop: crate::timeline_surface::EffectDrop,
        cx: &mut Context<Self>,
    ) {
        if let Some(view) = self.builtins.views.get(&drop.panel).cloned() {
            view.update(cx, |v, cx| v.end_drag(cx));
        }
        if let Some(id) = drop.definition.strip_prefix("transition:") {
            return self.drop_transition(id, &drop, cx);
        }
        let layer = drop.layer.clone().or_else(|| {
            self.published
                .as_ref()
                .and_then(|p| p.selection.primary().map(str::to_owned))
        });
        let Some(layer) = layer else {
            self.message = format!("Drop {} on a layer, or select one first", drop.label);
            return cx.notify();
        };
        if let Some(published) = &self.published {
            let index = pm_panel_timeline::TimelineIndex::from_snapshot(&published.snapshot);
            if index.layer(&layer).is_some_and(|l| l.effectively_locked) {
                self.show_locked_layer_toast_for(&layer, "add effect", cx);
                return;
            }
        }
        let kind = self.published.as_ref().and_then(|p| {
            let root = p.snapshot.root()?;
            let at = pm_kernel::model::find_layer(root, &layer)?;
            let node = pm_kernel::model::layer_at(root, &at)?;
            Some((
                node.get("type")?.to_value().as_str()?.to_owned(),
                node.get("name")
                    .and_then(|n| n.to_value().as_str().map(str::to_owned)),
            ))
        });
        if let Some((kind, name)) = &kind
            && kind == "audio"
        {
            let name = name.as_deref().unwrap_or("This layer");
            self.message = format!("{name} is audio: audio layers don't take effects");
            return cx.notify();
        }
        let Some(runtime) = self.builtins.runtime.clone() else {
            self.message = "The Effects panel closed.".into();
            return cx.notify();
        };
        let time = drop.at.unwrap_or_else(|| self.time());
        let revision = self.published.as_ref().map(|p| p.revision());
        let panel = drop.panel;
        let definition = drop.definition;
        let label = drop.label;
        cx.spawn(async move |this, cx| {
            let layer_for_worker = layer.clone();
            let commands = cx
                .background_executor()
                .spawn(async move {
                    runtime.effect_commands(&panel, &layer_for_worker, &definition, time)
                })
                .await;
            let _ = this.update(cx, |v, cx| match commands {
                Ok(commands) => v.run_layer_plan_at(
                    crate::layer_commands::Plan {
                        label: format!("Add {label}"),
                        commands,
                        select: Some(vec![layer]),
                        count_keys: None,
                    },
                    revision,
                    cx,
                ),
                Err(why) => {
                    v.message = why;
                    cx.notify();
                }
            });
        })
        .detach();
    }
    /// A transition from the Effects panel on a clip's edge (v1's timeline
    /// drop: the nearer half); without a clip under it, the selected layer's
    /// In. An audio clip fades over the transition's length instead (its
    /// crossfade). One undo step, "Set <transition>".
    fn drop_transition(
        &mut self,
        id: &str,
        drop: &crate::timeline_surface::EffectDrop,
        cx: &mut Context<Self>,
    ) {
        use pm_kernel::commands::effects::Edge;
        let Some(published) = self.published.clone() else {
            return;
        };
        let Some(layer) = drop
            .layer
            .clone()
            .or_else(|| published.selection.primary().map(str::to_owned))
        else {
            self.message = format!("Drop {} on a clip's edge, or select one first", drop.label);
            return cx.notify();
        };
        let edge = drop.edge.unwrap_or(Edge::In);
        let index = pm_panel_timeline::TimelineIndex::from_snapshot(&published.snapshot);
        if let Some(locked_id) = std::iter::once(layer.as_str())
            .chain(drop.across.as_deref())
            .find(|id| index.layer(id).is_some_and(|l| l.effectively_locked))
            .map(str::to_owned)
        {
            self.show_locked_layer_toast_for(&locked_id, "add transition", cx);
            return;
        }
        let placed = self.place_transition(&layer, edge, drop.across.as_deref(), id);
        // Named by the registry (a search row's label also names its group).
        let label = self
            .kernel
            .state()
            .provider("transitions", id)
            .and_then(|r| r.definition.get("label")?.as_str().map(str::to_owned))
            .unwrap_or_else(|| drop.label.clone());
        self.run_placed(placed, &label, vec![layer], cx);
    }
    /// Shift-D (Premiere's Apply Default Transitions to Selection): a
    /// Crossfade on each selected clip's In; in Tracks, across the cut when
    /// a clip on its track ends where it starts. An audio clip fades in, or
    /// crossfades across its cut.
    pub(crate) fn add_default_transition(&mut self, cx: &mut Context<Self>) {
        use pm_kernel::commands::effects::Edge;
        const DEFAULT: &str = "crossfade";
        let Some(published) = self.published.clone() else {
            return;
        };
        let mut view = pm_panel_timeline::TimelineModel::default();
        view.restore_ui(&published.ui_state);
        let tracks = view.mode == pm_panel_timeline::TimelineMode::Tracks;
        let index = pm_panel_timeline::TimelineIndex::from_snapshot(&published.snapshot);
        let clips: Vec<String> = published
            .selection
            .layers()
            .iter()
            .filter(|id| {
                index
                    .layer(id)
                    .is_some_and(|l| l.kind != "group" && !l.effectively_locked)
            })
            .cloned()
            .collect();
        if clips.is_empty() {
            if let Some(locked_id) = published
                .selection
                .layers()
                .iter()
                .find(|id| index.layer(id).is_some_and(|l| l.effectively_locked))
                .cloned()
            {
                self.show_locked_layer_toast_for(&locked_id, "add transition", cx);
                return;
            }
            self.message = "Select a clip to add a transition to".into();
            return cx.notify();
        }
        let label = self
            .kernel
            .state()
            .provider("transitions", DEFAULT)
            .and_then(|r| r.definition.get("label")?.as_str().map(str::to_owned))
            .unwrap_or_else(|| "Crossfade".into());
        let (mut commands, mut notice, mut refused) = (vec![], None, None);
        for clip in &clips {
            let across = tracks
                .then(|| crate::transitions::neighbour(&index, &view.reveal, clip, Edge::In))
                .flatten();
            match self.place_transition(clip, Edge::In, across.as_deref(), DEFAULT) {
                Ok(placed) => {
                    commands.extend(placed.commands);
                    notice = notice.or(placed.notice);
                }
                Err(message) => refused = Some(message),
            }
        }
        let placed = if commands.is_empty() {
            Err(refused.unwrap_or_default())
        } else {
            Ok(crate::transitions::Placed {
                commands,
                notice: notice.or(refused),
            })
        };
        self.run_placed(placed, &label, clips, cx);
    }
    /// Runs a placed transition as one undo step (`Set <label>`), or says
    /// why it could not go there; a shortfall of media is said too.
    pub(crate) fn run_placed(
        &mut self,
        placed: Result<crate::transitions::Placed, String>,
        label: &str,
        select: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        match placed {
            Ok(placed) => {
                if let Some(notice) = placed.notice {
                    self.message = notice;
                }
                self.run_layer_plan(
                    crate::layer_commands::Plan {
                        label: format!("Set {label}"),
                        commands: placed.commands,
                        select: Some(select),
                        count_keys: None,
                    },
                    cx,
                );
            }
            Err(message) => {
                self.message = message;
                cx.notify();
            }
        }
    }
    /// The commands for transition `id` on `layer`'s `edge`, or across the
    /// cut to `across` (the clip on the other side, on the same track). An
    /// audio clip fades at its edge and crossfades across a cut.
    pub(crate) fn place_transition(
        &self,
        layer: &str,
        edge: pm_kernel::commands::effects::Edge,
        across: Option<&str>,
        id: &str,
    ) -> Result<crate::transitions::Placed, String> {
        use pm_kernel::commands::effects::Edge;
        let published = self.published.clone().ok_or("No open project")?;
        let state = self.kernel.state();
        if let Some(other) = across {
            let (outgoing, incoming) = match edge {
                Edge::In => (other, layer),
                Edge::Out => (layer, other),
            };
            let is_audio = |id| {
                let root = published.snapshot.root()?;
                let at = pm_kernel::model::find_layer(root, id)?;
                let node = pm_kernel::model::layer_at(root, &at)?;
                Some(node.get("type")?.to_value().as_str()? == "audio")
            };
            if is_audio(outgoing) == Some(false) && is_audio(incoming) == Some(false) {
                use pm_kernel::commands::effects::{EffectCommand, add_transition};
                let EffectCommand::SetTransition { transition, .. } =
                    add_transition(&state, layer, edge, id, None).map_err(|e| e.to_string())?
                else {
                    unreachable!("add_transition returns a single-edge transition");
                };
                return Ok(crate::transitions::Placed {
                    commands: vec![EffectCommand::SetPairedTransition {
                        left: outgoing.to_owned(),
                        right: incoming.to_owned(),
                        transition,
                        offset: None,
                    }.into()],
                    notice: None,
                });
            }
            let wrap = |c| crate::layer_commands::in_tracks(&published, c);
            return crate::transitions::across_cut(
                &state,
                &published,
                outgoing,
                incoming,
                id,
                0.5,
                self.time(),
                wrap,
            );
        }
        let kind = published.snapshot.root().and_then(|root| {
            let at = pm_kernel::model::find_layer(root, layer)?;
            Some(pm_kernel::model::layer_at(root, &at)?.get("type")?.to_value().as_str()?.to_owned())
        });
        let command: pm_kernel::Command = if kind.as_deref() == Some("audio") {
            let mut patch = pm_model::Map::new();
            let field = if edge == Edge::In { "fadeIn" } else { "fadeOut" };
            patch.insert(field, pm_model::Value::Number(0.5));
            pm_kernel::ContentCommand::Set {
                layer_id: layer.to_owned(),
                patch,
                time: self.time(),
            }
            .into()
        } else {
            pm_kernel::commands::effects::add_transition(&state, layer, edge, id, None)
                .map_err(|e| e.to_string())?
                .into()
        };
        Ok(crate::transitions::Placed {
            commands: vec![command],
            notice: None,
        })
    }
    pub(crate) fn place_project_items(
        &mut self,
        at: f64,
        index: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        self.place_project_items_at(at, index, SvgPlacement::default(), cx);
    }

    pub(crate) fn place_project_items_at(
        &mut self,
        at: f64,
        index: Option<usize>,
        svg: SvgPlacement,
        cx: &mut Context<Self>,
    ) {
        self.place_project_items_on_track(at, index, None, svg, cx);
    }

    pub(crate) fn place_project_items_on_track(
        &mut self,
        at: f64,
        index: Option<usize>,
        target_track: Option<(bool, u32)>,
        svg: SvgPlacement,
        cx: &mut Context<Self>,
    ) {
        let (Some(runtime), Some(published)) =
            (self.builtins.runtime.clone(), self.published.clone())
        else {
            if let Some(view) = self.builtins.views.get(pm_builtins::PROJECT_PANEL).cloned() {
                view.update(cx, |v, cx| v.end_drag(cx));
            }
            return;
        };
        let check = runtime.clone();
        let still = self.pro_media.preferences().placing();
        let track_run = if index.is_none() || target_track.is_some() {
            self.track_run(target_track, cx)
        } else {
            None
        };
        let document = published.snapshot.doc_id;
        let revision = published.revision();
        let composition = published.snapshot.open_comp();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let drag = runtime.project_drag()?;
                    let (assets, compositions) = match &drag.primary {
                        pm_panel_media::ItemId::Composition(id) => (vec![], vec![id.clone()]),
                        _ => (drag.assets, vec![]),
                    };
                    Some(
                        pm_builtins::media_import::place_items_in_tracks(
                            &published,
                            &assets,
                            &compositions,
                            at,
                            index,
                            still,
                            track_run.as_ref(),
                            svg,
                        )
                        .map(|(layers, commands, notices)| (drag.name, layers, commands, notices)),
                    )
                })
                .await;
            let _ = this.update(cx, |v, cx| {
                if !v
                    .builtins
                    .runtime
                    .as_ref()
                    .is_some_and(|r| Arc::ptr_eq(r, &check))
                {
                    return;
                }
                if let Some(view) = v.builtins.views.get(pm_builtins::PROJECT_PANEL).cloned() {
                    view.update(cx, |v, cx| v.end_drag(cx));
                }
                if v.published.as_ref().is_none_or(|p| {
                    p.snapshot.doc_id != document || p.snapshot.open_comp() != composition
                }) {
                    return;
                }
                match result {
                    Some(Ok((name, layers, commands, mut notices))) => {
                        let plan = crate::layer_commands::Plan {
                            label: format!("Add {name}"),
                            commands,
                            select: Some(layers),
                            count_keys: None,
                        };
                        v.run_layer_plan_with_svg(plan, Some(revision), notices.pop(), cx);
                    }
                    Some(Err(why)) => {
                        v.message = why;
                        cx.notify();
                    }
                    None => {}
                }
            });
        })
        .detach();
    }
    /// What a drop imports, as Import Media does: a project opens; caption
    /// files become captions layers where media lands; a folder of numbered
    /// frames is offered as one image sequence (Option keeps its files
    /// apart), any other folder keeps its structure in the Project panel and
    /// places nothing; loose files are offered as a sequence when they are
    /// one, else imported. `place`: the time and stack place layers land at
    /// (`None`: the Project panel only, into `folder`).
    fn import_drop(
        &mut self,
        paths: Vec<PathBuf>,
        alt: bool,
        place: Option<(f64, Option<usize>)>,
        folder: Option<String>,
        svg: SvgPlacement,
        cx: &mut Context<Self>,
    ) {
        self.import_drop_on_track(paths, alt, place, folder, None, svg, cx);
    }

    #[allow(clippy::too_many_arguments)]
    fn import_drop_on_track(
        &mut self,
        paths: Vec<PathBuf>,
        alt: bool,
        place: Option<(f64, Option<usize>)>,
        folder: Option<String>,
        target_track: Option<(bool, u32)>,
        svg: SvgPlacement,
        cx: &mut Context<Self>,
    ) {
        let media = self.open_dropped_project(paths, cx);
        if media.is_empty() {
            return;
        }
        if self.session.is_none() {
            self.message = "Open a project before importing media".into();
            cx.notify();
            return;
        }
        let (captions, media): (Vec<_>, Vec<_>) = media
            .into_iter()
            .partition(|p| crate::captions_panel::is_caption_file(p));
        if let Some((at, _)) = place {
            for path in captions {
                self.import_captions(path, at, cx);
            }
        }
        if media.is_empty() {
            return;
        }
        // Keep drag-and-drop promised/temp files alive across the background
        // directory scan (`plan_import`) until `bring` hands them to imports.
        let received = lookup_received_drop(&media);
        cx.spawn(async move |this, cx| {
            let plan = cx
                .background_executor()
                .spawn(async move { plan_import(media, alt) })
                .await;
            let _ = this.update(cx, |v, cx| {
                if v.session.is_none() {
                    return;
                }
                v.bring(plan, place, folder, target_track, svg, cx);
                drop(received);
            });
        })
        .detach();
    }
    /// Imports what `plan` brings: kept folders into the Project panel, files
    /// placed at `place` (a time and a place in the stack), and the sequence
    /// it found offered on its sheet, its layer landing at the same place.
    fn bring(
        &mut self,
        plan: Brought,
        place: Option<(f64, Option<usize>)>,
        folder: Option<String>,
        target_track: Option<(bool, u32)>,
        svg: SvgPlacement,
        cx: &mut Context<Self>,
    ) {
        if !plan.kept.is_empty() {
            self.import(
                ImportRequest {
                    paths: plan.kept,
                    folder: folder.clone(),
                    keep_folders: true,
                    ..Default::default()
                },
                cx,
            );
        }
        if !plan.files.is_empty() {
            let track_run = target_track
                .and_then(|preferred| self.track_run(Some(preferred), cx));
            self.import(
                ImportRequest {
                    paths: plan.files,
                    folder: folder.clone(),
                    place_at: place.map(|(at, _)| at),
                    place_index: place.and_then(|(_, index)| index),
                    track_run,
                    svg,
                    ..Default::default()
                },
                cx,
            );
        }
        if let Some((frames, picked)) = plan.sequence {
            self.choose_sequence(frames, Some(picked), false, place, folder, cx);
        }
    }
    /// A dropped project opens instead of importing. Returns the media to import.
    fn open_dropped_project(
        &mut self,
        paths: Vec<PathBuf>,
        cx: &mut Context<Self>,
    ) -> Vec<PathBuf> {
        let (projects, media): (Vec<_>, Vec<_>) = paths
            .into_iter()
            .partition(|path| crate::new_from_media::is_project(path));
        match projects.into_iter().next() {
            Some(path) => {
                self.open_file(path, cx);
                vec![]
            }
            None => media,
        }
    }
    /// Batches run in order: user order and project identity both depend on it.
    pub(crate) fn import(&mut self, mut request: ImportRequest, cx: &mut Context<Self>) {
        if request.received.is_none() {
            request.received = lookup_received_drop(&request.paths);
        }
        self.imports.push_back((request, None));
        self.next_import(cx);
    }
    /// `media.importFiles` from a panel: files and folders into the Project
    /// panel (`folder`), or placed at the playhead too, answered once they
    /// are in the project. Numbered images come in one by one: a panel asks
    /// for files, and no sheet of the app's opens over it.
    pub(crate) fn import_files_for_panel(
        &mut self,
        paths: Vec<PathBuf>,
        folder: Option<String>,
        place: bool,
        reply: impl FnOnce(Result<Value, String>) + 'static,
        cx: &mut Context<Self>,
    ) {
        let Some(document) = self.published.as_ref().map(|p| p.snapshot.doc_id) else {
            return reply(Err("Open a project before importing media".into()));
        };
        let at = place.then(|| self.time());
        let scan = cx.background_executor().spawn(async move {
            let (found, gone): (Vec<_>, Vec<_>) = paths.into_iter().partition(|p| p.exists());
            let (captions, media): (Vec<_>, Vec<_>) =
                found.into_iter().partition(|p| at.is_some() && crate::captions_panel::is_caption_file(p));
            (plan_import(media, true), captions, gone)
        });
        cx.spawn(async move |this, cx| {
            let (plan, captions, gone) = scan.await;
            let _ = this.update(cx, |v, cx| {
                if v.published.as_ref().is_none_or(|p| p.snapshot.doc_id != document) {
                    return reply(Err("The project closed before the import began".into()));
                }
                for path in captions {
                    v.import_captions(path, at.unwrap_or_default(), cx);
                }
                let kept = (!plan.kept.is_empty()).then(|| ImportRequest {
                    paths: plan.kept,
                    folder: folder.clone(),
                    keep_folders: true,
                    ..Default::default()
                });
                let files = (!plan.files.is_empty()).then(|| ImportRequest {
                    paths: plan.files,
                    folder,
                    place_at: at,
                    place_index: at.map(|_| 0),
                    // A 3D model asked for as media brings no layer with it.
                    models: at.is_none(),
                    ..Default::default()
                });
                let batches: Vec<ImportRequest> = kept.into_iter().chain(files).collect();
                let name = |p: &PathBuf| {
                    p.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned())
                };
                let answer = Rc::new(RefCell::new(FilesImport {
                    left: batches.len().max(1),
                    assets: vec![],
                    failed: gone.iter().map(|p| (name(p), "There is no file at that path".into())).collect(),
                    error: None,
                    reply: Some(Box::new(reply)),
                }));
                if batches.is_empty() {
                    answer.borrow_mut().ended(Ok(&Outcome::default()), |_| json!([]));
                    return;
                }
                for batch in batches {
                    v.imports.push_back((batch, Some(ImportCaller::Files(answer.clone()))));
                }
                v.next_import(cx);
            });
        })
        .detach();
    }
    /// Tells whoever asked for a batch how it ended.
    fn answer_caller(&mut self, caller: &ImportCaller, result: Result<&Outcome, &str>) {
        match caller {
            ImportCaller::Extension(import) => match result {
                Ok(outcome) => match outcome.assets.first() {
                    Some(id) => self.answer_import(import, Ok(id)),
                    None => self.answer_import(import, Err(&outcome.summary())),
                },
                Err(error) => self.answer_import(import, Err(error)),
            },
            ImportCaller::Files(answer) => {
                let latest = self
                    .session
                    .as_ref()
                    .and_then(|session| self.kernel.published(&session.project));
                answer
                    .borrow_mut()
                    .ended(result, |ids| imported_assets(latest.as_deref(), ids));
            }
        }
    }
    /// `assets.import` from an extension: the held file into the Project panel,
    /// no layer, answering the realm with the new asset's id.
    /// `assets.importUrl`: main's media download (public HTTPS, five
    /// redirects, 512 MiB, type from the bytes) on a worker, then the import.
    pub(crate) fn download_for_extension(
        &mut self,
        answer: u64,
        url: String,
        cx: &mut Context<Self>,
    ) {
        let download = cx.background_executor().spawn(async move {
            let response = pm_compat_runner::net::download(&url, 512 << 20, 600)
                .map_err(|e| format!("The download failed: {}", pm_runtime_v8::plain_error(&e.to_string())))?;
            if !(200..300).contains(&response.status) {
                return Err(format!("The download returned {}", response.status));
            }
            let extension = pm_compat_runner::files::media_extension(&response.body)
                .ok_or("The download isn't an image, video, audio or 3D file")?;
            let name = pm_compat_runner::files::download_name(&url, extension);
            pm_compat_runner::files::stage(&response.body, &name)
                .map_err(|e| pm_runtime_v8::plain_error(&e.to_string()))
        });
        cx.spawn(async move |this, cx| {
            let staged = download.await;
            let _ = this.update(cx, |v, cx| match staged {
                Ok(file) => v.import_for_extension(answer, file, None, String::new(), cx),
                Err(error) => {
                    if let Some(host) = &v.extensions.host {
                        host.answer(answer, json!({ "error": error }));
                    }
                }
            });
        })
        .detach();
    }
    pub(crate) fn import_for_extension(
        &mut self,
        answer: u64,
        file: u64,
        layer_definition: Option<String>,
        kind: String,
        cx: &mut Context<Self>,
    ) {
        let import = ExtensionImport { answer, file };
        let Some(path) = pm_compat_runner::files::path(file) else {
            self.answer_import(&import, Err("The file is no longer available"));
            return;
        };
        if self.session.is_none() {
            self.answer_import(&import, Err("Open a project before importing media"));
            return;
        }
        // As v1's assets.import: a LUT is a `lut` asset, as Apply LUT… keeps it.
        if crate::colour::lut_file(&path).is_some() {
            self.import_lut_for_extension(import, path, cx);
            return;
        }
        // v1 took a file as media by its type before its name: bytes an
        // extension made as `video/mp4` import under any name. The copy
        // written for it takes the name Import Media reads it by.
        if pm_builtins::media_import::classify(&path).is_none() && typed_media(&kind) {
            let executor = cx.background_executor().clone();
            cx.spawn(async move |this, cx| {
                executor.spawn(async move {
                    let mut head = Vec::with_capacity(1024);
                    use std::io::Read;
                    std::fs::File::open(&path).ok()?.take(1024).read_to_end(&mut head).ok()?;
                    let extension = typed_extension(&kind, &head)?;
                    let name = path.file_name()?.to_string_lossy().into_owned();
                    let typed = format!("{name}.{extension}");
                    pm_compat_runner::files::rename_staged(file, &typed).ok()
                })
                .await;
                // Renamed or not (a picked file keeps its name), Import Media
                // takes it or says why it can't.
                let _ = this.update(cx, |v, cx| match pm_compat_runner::files::path(file) {
                    Some(path) => v.queue_extension_import(import, path, layer_definition, cx),
                    None => v.answer_import(&import, Err("The file is no longer available")),
                });
            })
            .detach();
            return;
        }
        self.queue_extension_import(import, path, layer_definition, cx);
    }
    fn queue_extension_import(
        &mut self,
        import: ExtensionImport,
        path: PathBuf,
        layer_definition: Option<String>,
        cx: &mut Context<Self>,
    ) {
        // As main's assets.import: 3D models too, and the layer definition kept.
        let request = ImportRequest {
            paths: vec![path],
            models: true,
            layer_definition,
            ..Default::default()
        };
        self.imports.push_back((request, Some(ImportCaller::Extension(import))));
        self.next_import(cx);
    }
    /// A `.cube` or `.3dl` an extension imports: checked and kept as Apply
    /// LUT… keeps one, then a `lut` asset in the Project panel.
    fn import_lut_for_extension(
        &mut self,
        import: ExtensionImport,
        path: PathBuf,
        cx: &mut Context<Self>,
    ) {
        let profile = self.profile.clone();
        let name = path
            .file_name()
            .map_or_else(|| "LUT".into(), |n| n.to_string_lossy().into_owned());
        let retained = cx
            .background_executor()
            .spawn(async move { crate::colour::retain_lut(&profile, &path) });
        cx.spawn(async move |this, cx| {
            let retained = retained.await;
            let start = this.update(cx, |v, _| {
                let retained = retained?;
                let p = v
                    .published
                    .clone()
                    .ok_or("Open a project before importing media")?;
                v.kernel.brought(&p.project, &pm_kernel::project_files::Sources::link(&retained));
                let id = pm_kernel::new_id("lut");
                let add = pm_kernel::MediaCommand::AddAsset {
                    asset_id: id.clone(),
                    asset: crate::colour::lut_asset(&name, &retained),
                };
                let request = crate::colour::transact(&p, "Import LUT", vec![add.into()]);
                Ok::<_, String>((id, v.kernel.call(&p.project, request)))
            });
            let result = match start {
                Ok(Ok((id, pending))) => match pending.await {
                    Some(Ok(_)) => Ok(id),
                    Some(Err(error)) => Err(error.to_string()),
                    None => Err("The app is closing.".to_owned()),
                },
                Ok(Err(error)) => Err(error),
                // The window closed: nobody waits on the answer.
                Err(_) => {
                    let file = import.file;
                    std::thread::spawn(move || pm_compat_runner::files::release_staged(file));
                    return;
                }
            };
            let _ = this.update(cx, |v, cx| {
                v.answer_import(&import, result.as_deref().map_err(String::as_str));
                v.refresh(cx);
            });
        })
        .detach();
    }
    /// An import's answer: an error at once; the new asset once the media
    /// catalog holds its file (`answer_cataloged_imports`), so the extension
    /// can read it back straight away, as v1 answered once it was stored.
    fn answer_import(&mut self, import: &ExtensionImport, result: Result<&str, &str>) {
        let file = import.file;
        // Deleting a staged copy is disk work: never on the main thread.
        std::thread::spawn(move || pm_compat_runner::files::release_staged(file));
        match result {
            Ok(id) => {
                self.import_answers.push((import.answer, id.to_owned()));
                self.answer_cataloged_imports(false);
            }
            Err(error) => {
                if let Some(host) = &self.extensions.host {
                    host.answer(import.answer, json!({ "error": error }));
                }
            }
        }
    }
    /// Abandons queued batches; an extension waiting on one hears why.
    fn drop_imports(&mut self, reason: &str) {
        self.import_wait = None;
        for (_, caller) in std::mem::take(&mut self.imports) {
            if let Some(caller) = caller {
                self.answer_caller(&caller, Err(reason));
            }
        }
    }
    /// `assets.pick`: the open panel, the chosen files held for the realm.
    pub(crate) fn pick_for_extension(
        &mut self,
        answer: u64,
        accept: &str,
        multiple: bool,
        cx: &mut Context<Self>,
    ) {
        let extensions = pm_builtins::media_import::accept_extensions(accept);
        let extensions: Vec<&str> = extensions.iter().map(String::as_str).collect();
        let rx = platform::import_paths(&self.host.borrow().window, false, multiple, &extensions);
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let paths = rx.recv().await.unwrap_or_default();
            // File facts come from disk (maybe a network volume): on a worker.
            let files: Vec<_> = executor.spawn(async move { paths
                .into_iter()
                .filter_map(|path| {
                    let meta = std::fs::metadata(&path).ok()?;
                    let name = path.file_name()?.to_string_lossy().into_owned();
                    let kind = pm_builtins::media_import::classify(&path).map(|(_, mime)| mime);
                    let modified = meta
                        .modified()
                        .ok()
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map_or(0, |d| d.as_millis() as u64);
                    let token = pm_compat_runner::files::hold_picked(path);
                    Some(json!({"token":token.to_string(),"name":name,"type":kind.unwrap_or_default(),
                        "size":meta.len(),"lastModified":modified}))
                })
                .collect::<Vec<_>>() }).await;
            let _ = this.update(cx, |v, _| {
                if let Some(host) = &v.extensions.host {
                    host.answer(answer, files.into());
                }
            });
        })
        .detach();
    }
    /// `PM.MediaStore.get`: the original file of a project asset, held like a
    /// picked file (read only when the extension reads it), or null. An
    /// import answers only once the catalog holds its file, so one just
    /// imported is here.
    pub(crate) fn media_file_for_extension(
        &mut self,
        answer: u64,
        asset: &str,
        cx: &mut Context<Self>,
    ) {
        let path = self.media.originals.get(asset).cloned();
        let file = cx
            .background_executor()
            .spawn(async move { path.as_deref().and_then(held_media_file) });
        cx.spawn(async move |this, cx| {
            let file = file.await;
            let _ = this.update(cx, |v, _| {
                if let Some(host) = &v.extensions.host {
                    host.answer(answer, file.unwrap_or(serde_json::Value::Null));
                }
            });
        })
        .detach();
    }
    /// The encode's progress line in the status bar until the import ends.
    fn show_sequence_progress(
        &mut self,
        progress: Arc<std::sync::Mutex<String>>,
        cancel: Arc<AtomicBool>,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(200))
                    .await;
                let line = progress.lock().map(|p| p.clone()).unwrap_or_default();
                let running = this
                    .update(cx, |v, cx| {
                        let current = v
                            .importing
                            .as_ref()
                            .is_some_and(|c| Arc::ptr_eq(c, &cancel));
                        if current && !line.is_empty() && v.message != line {
                            v.message = line;
                            cx.notify();
                        }
                        current
                    })
                    .unwrap_or(false);
                if !running {
                    return;
                }
            }
        })
        .detach();
    }
    /// The toolbar's task pill while this import runs (v1's TaskPill):
    /// files read of the total, the file, Cancel; "Done" a moment after it
    /// ends, then the pill hides unless the next import has taken it.
    fn show_import_task(
        &mut self,
        progress: ImportProgress,
        sequence: Option<Arc<std::sync::Mutex<String>>>,
        cancel: Arc<AtomicBool>,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            loop {
                let line = sequence
                    .as_ref()
                    .and_then(|s| s.lock().ok().map(|s| s.clone()));
                let running = this
                    .update(cx, |v, _| {
                        let current = v
                            .importing
                            .as_ref()
                            .is_some_and(|c| Arc::ptr_eq(c, &cancel));
                        if current {
                            let task = import_task(progress.read(), line, v.imports.len());
                            v.host.borrow_mut().set_task(Some(task));
                        }
                        current
                    })
                    .unwrap_or(false);
                if !running {
                    break;
                }
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(200))
                    .await;
            }
            let done = |v: &mut Controller| {
                if v.importing.is_none() {
                    Some(v.host.clone())
                } else {
                    None
                }
            };
            let Ok(Some(host)) = this.update(cx, |v, _| done(v)) else {
                return;
            };
            host.borrow_mut().set_task(Some(pm_shell::TaskStatus {
                title: "Import finished".into(),
                finished: true,
                ..Default::default()
            }));
            cx.background_executor().timer(TASK_DONE_SHOWN).await;
            if let Ok(Some(host)) = this.update(cx, |v, _| done(v)) {
                host.borrow_mut().set_task(None);
            }
        })
        .detach();
    }
    /// An agent's call holds the project (`try_operation`): the import takes
    /// the next free moment, and is given up only when none comes.
    fn wait_to_import(
        &mut self,
        document: u64,
        waited: Option<std::time::Instant>,
        cx: &mut Context<Self>,
    ) {
        let now = std::time::Instant::now();
        let since = waited.unwrap_or(now);
        self.import_wait = Some((since, document));
        if now - since >= IMPORT_PATIENCE {
            const BUSY: &str =
                "The project stayed busy, so nothing was imported. Import again when it is free.";
            self.drop_imports(BUSY);
            self.errors.borrow_mut().push("Import", BUSY);
            self.message = BUSY.into();
            cx.notify();
            return;
        }
        if waited.is_none() {
            self.message = "Waiting to import…".into();
            cx.notify();
        }
        self.ask_for_turn(now - since);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(IMPORT_LOOK).await;
            let _ = this.update(cx, |v, cx| {
                let Some((since, document)) = v.import_wait else { return };
                if v.published.as_ref().is_none_or(|p| p.snapshot.doc_id != document) {
                    return v.drop_imports("The project closed before the import began");
                }
                v.import_wait = None;
                v.start_import(Some(since), cx);
            });
        })
        .detach();
    }
    /// Keeps agents from starting more calls, by one that has `waited` for
    /// its turn: for less than their calls retry for, then not for a while, so
    /// a call that needs another to end can finish.
    pub(crate) fn ask_for_turn(&self, waited: std::time::Duration) {
        if waited.as_millis() % 3000 < 1000 {
            self.mcp.request_turn(IMPORT_LOOK * 4);
        }
    }
    /// Whether an import asked for now would begin at once.
    pub(crate) fn can_import(&self) -> bool {
        self.importing.is_none() && self.import_wait.is_none() && self.mcp.try_operation().is_some()
    }
    fn next_import(&mut self, cx: &mut Context<Self>) {
        // One already waiting takes the queue when it gets its turn.
        if self.importing.is_some() || self.import_wait.is_some() {
            return;
        }
        self.start_import(None, cx);
    }
    /// `waited`: since when this batch has waited for its turn.
    fn start_import(&mut self, waited: Option<std::time::Instant>, cx: &mut Context<Self>) {
        let (Some(published), Some(runtime)) =
            (self.published.clone(), self.builtins.runtime.clone())
        else {
            self.drop_imports("Open a project before importing media");
            return;
        };
        let Some((mut request, extension)) = self.imports.pop_front() else {
            return;
        };
        // What plays now: an imported file that is a missing item relinks it.
        request.originals = self.media_base.originals.clone();
        let placing = self.pro_media.preferences().placing();
        (request.still, request.fit) = (placing.still, placing.fit);
        if request.track_run.is_none()
            && request.place_at.is_some()
            && request.place_index.is_none()
            && request.replace.is_none()
            && request.sequence.is_none()
            && request.paths.len() > 1
        {
            request.track_run = self.track_run(None, cx);
        }
        // Close and quit wait for this fence, so an import never lands half way.
        let Some(operation) = self.mcp.try_operation() else {
            self.imports.push_front((request, extension));
            return self.wait_to_import(published.snapshot.doc_id, waited, cx);
        };
        let cancel = Arc::new(AtomicBool::new(false));
        self.importing = Some(cancel.clone());
        self.importing_cutout = !request.cutouts.is_empty();
        self.message = "Importing…".into();
        cx.notify();
        if let Some(sequence) = &request.sequence {
            self.show_sequence_progress(sequence.progress.clone(), cancel.clone(), cx);
        }
        self.show_import_task(
            request.progress.clone(),
            request.sequence.as_ref().map(|s| s.progress.clone()),
            cancel.clone(),
            cx,
        );
        let document = published.snapshot.doc_id;
        let profile = self.profile.clone();
        let note = request.note.clone();
        let add_3d = request.add_3d;
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { runtime.import_media(document, &profile, request, &cancel) })
                .await;
            // The next batch takes this fence itself.
            drop(operation);
            let _ = this.update(cx, |v, cx| {
                v.importing = None;
                if let Some(caller) = &extension {
                    v.answer_caller(caller, result.as_ref().map_err(String::as_str));
                }
                v.message = match result {
                    Ok(outcome) => {
                        // Settings › Media › Create Proxies, once the
                        // catalog resolves the new files.
                        v.pro_media.after_import(outcome.assets.clone());
                        if let Some(svg) = outcome.svg.last() {
                            v.show_svg_import_toast(svg, document, cx);
                        }
                        if add_3d && !outcome.assets.is_empty() {
                            v.add_imported_models(outcome.assets.clone(), cx);
                        }
                        for (file, error) in &outcome.failed {
                            v.errors
                                .borrow_mut()
                                .push("Import", &format!("{file}: {error}"));
                        }
                        match note {
                            Some(note) if outcome.failed.is_empty() && !outcome.cancelled => note,
                            _ => outcome.summary(),
                        }
                    }
                    Err(error) => {
                        v.errors.borrow_mut().push("Import", &error);
                        error
                    }
                };
                v.refresh(cx);
                v.next_import(cx);
            });
        })
        .detach();
    }
}

/// Whether v1 took a file of this type as media whatever its name
/// (`assetKind`: images, video, audio and 3D models).
pub(crate) fn typed_media(kind: &str) -> bool {
    let kind = kind.to_ascii_lowercase();
    ["image/", "video/", "audio/"].iter().any(|family| kind.starts_with(family))
        || matches!(
            kind.as_str(),
            "model/obj" | "text/plain+obj" | "model/gltf-binary" | "model/gltf+json"
        )
}
/// The extension Import Media reads a file of type `kind` by: what its
/// first bytes are, else what its type names. `None` when that is no media
/// Import Media takes.
pub(crate) fn typed_extension(kind: &str, head: &[u8]) -> Option<String> {
    let kind = kind.to_ascii_lowercase();
    let named = match kind.as_str() {
        "model/obj" | "text/plain+obj" => "obj",
        "model/gltf-binary" => "glb",
        "model/gltf+json" => "gltf",
        "image/jpeg" => "jpg",
        "image/svg+xml" => "svg",
        "audio/mpeg" => "mp3",
        "audio/mp4" | "audio/x-m4a" => "m4a",
        "audio/x-wav" | "audio/wave" => "wav",
        "video/quicktime" => "mov",
        "video/x-matroska" => "mkv",
        other => other.split('/').nth(1).unwrap_or_default(),
    };
    let extension = pm_compat_runner::files::media_extension(head)
        .unwrap_or(named)
        .trim_start_matches("x-");
    pm_builtins::media_import::classify(std::path::Path::new(&format!("file.{extension}")))
        .map(|_| extension.to_owned())
}
/// The file of an asset as an extension holds it: a token and its facts.
/// Disk work: on a worker.
pub(crate) fn held_media_file(path: &std::path::Path) -> Option<serde_json::Value> {
    let meta = std::fs::metadata(path).ok().filter(|m| m.is_file())?;
    let name = path.file_name()?.to_string_lossy().into_owned();
    let kind = pm_builtins::media_import::classify(path).map(|(_, mime)| mime);
    let token = pm_compat_runner::files::hold_picked(path.to_owned());
    Some(json!({"token":token.to_string(),"name":name,"type":kind.unwrap_or_default(),
        "size":meta.len(),"lastModified":0}))
}

pub(crate) fn svg_drop_placement(
    alt: bool,
    center: Option<(f64, f64)>,
    at: Option<f64>,
) -> SvgPlacement {
    use pm_builtins::svg_import::SvgMode;
    SvgPlacement {
        mode: if alt {
            SvgMode::Image
        } else {
            SvgMode::Editable
        },
        center,
        at,
    }
}

fn stage_pasted_svg(text: &str) -> Result<(tempfile::TempDir, PathBuf), String> {
    let dir = tempfile::Builder::new()
        .prefix("powermove-paste-")
        .tempdir()
        .map_err(|err| err.to_string())?;
    let path = dir.path().join("Pasted SVG.svg");
    let text = text
        .trim_start()
        .trim_start_matches('\u{feff}')
        .trim_start();
    std::fs::write(&path, text).map_err(|err| err.to_string())?;
    Ok((dir, path))
}

/// How often a waiting import looks for its turn, and for how long.
pub(crate) const IMPORT_LOOK: std::time::Duration = std::time::Duration::from_millis(50);
const IMPORT_PATIENCE: std::time::Duration = std::time::Duration::from_secs(60);
/// How long the pill says "Done" after the last import ends (v1's 3.4 s).
const TASK_DONE_SHOWN: std::time::Duration = std::time::Duration::from_millis(3400);
/// The pill for an import: files read of `total` (`done`, the file being
/// read), or the encode's line for an image sequence; imports waiting
/// behind it are counted in the title.
pub(crate) fn import_task(
    (done, total, file): (usize, usize, String),
    sequence: Option<String>,
    queued: usize,
) -> pm_shell::TaskStatus {
    let mut title = match (total, &sequence) {
        (_, Some(_)) | (0, _) => "Importing…".to_owned(),
        (1, _) => "Importing 1 file".to_owned(),
        (total, _) => format!("Importing {} of {total}", (done + 1).min(total)),
    };
    if queued > 0 {
        title.push_str(&format!(" · {queued} more waiting"));
    }
    let progress =
        (sequence.is_none() && total > 0).then(|| done.min(total) as f32 / total as f32);
    pm_shell::TaskStatus {
        title,
        detail: sequence.filter(|s| !s.is_empty()).unwrap_or(file),
        progress,
        finished: false,
        cancel: Some(("Cancel Import".into(), "cancelImport".into())),
    }
}
#[cfg(test)]
mod files_import_tests {
    use super::*;
    /// The answer of an import of `left` batches that end as `ends`.
    fn answered(failed: &[(&str, &str)], ends: &[Result<Outcome, &str>]) -> Result<Value, String> {
        let heard = Rc::new(RefCell::new(None));
        let hears = heard.clone();
        let mut import = FilesImport {
            left: ends.len(),
            assets: vec![],
            failed: failed.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect(),
            error: None,
            reply: Some(Box::new(move |result| *hears.borrow_mut() = Some(result))),
        };
        for (i, end) in ends.iter().enumerate() {
            assert!(heard.borrow().is_none(), "answered before batch {i} ended");
            import.ended(end.as_ref().map_err(|e| *e), |ids| json!(ids));
        }
        heard.take().expect("answered")
    }
    fn came(assets: &[&str], failed: &[(&str, &str)]) -> Outcome {
        Outcome {
            assets: assets.iter().map(|a| a.to_string()).collect(),
            failed: failed.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect(),
            ..Default::default()
        }
    }
    #[test]
    fn a_panels_import_answers_once_with_what_came_in_and_what_did_not() {
        let both = answered(
            &[("gone.png", "no file")],
            &[Ok(came(&["a"], &[])), Ok(came(&["b"], &[("x.txt", "not media")]))],
        );
        assert_eq!(
            both.unwrap(),
            json!({"assets": ["a", "b"], "failed": [
                {"name": "gone.png", "error": "no file"}, {"name": "x.txt", "error": "not media"}]})
        );
        // One batch refused: said beside what came in.
        let part = answered(&[], &[Ok(came(&["a"], &[])), Err("busy")]).unwrap();
        assert_eq!(part["failed"], json!([{"name": null, "error": "busy"}]));
    }
    #[test]
    fn a_panels_import_that_brings_nothing_says_why() {
        assert_eq!(answered(&[], &[Err("Finish the current edit")]).unwrap_err(), "Finish the current edit");
        assert_eq!(answered(&[], &[Ok(came(&[], &[("x.txt", "not media")]))]).unwrap_err(), "x.txt: not media");
        let stopped = Outcome { cancelled: true, ..Default::default() };
        assert_eq!(answered(&[], &[Ok(stopped)]).unwrap_err(), "Import cancelled");
        // Nothing asked for, nothing wrong.
        assert_eq!(answered(&[], &[Ok(Outcome::default())]).unwrap(), json!({"assets": [], "failed": []}));
    }
}
#[cfg(test)]
mod task_tests {
    use super::import_task;
    #[test]
    fn the_pill_counts_files_and_says_which_one_is_read() {
        let t = import_task((2, 8, "clip.mov".into()), None, 0);
        assert_eq!(t.title, "Importing 3 of 8");
        assert_eq!(t.detail, "clip.mov");
        assert_eq!(t.progress, Some(0.25));
        assert_eq!(t.pill(), "25%");
        assert_eq!(t.cancel.as_ref().map(|c| c.1.as_str()), Some("cancelImport"));
        // Every file read: full, before the project takes them.
        assert_eq!(import_task((8, 8, String::new()), None, 0).pill(), "100%");
    }
    #[test]
    fn unknown_shares_turn_and_queued_imports_are_counted() {
        let starting = import_task((0, 0, String::new()), None, 2);
        assert_eq!(starting.progress, None);
        assert_eq!(starting.pill(), "");
        assert_eq!(starting.title, "Importing… · 2 more waiting");
        let encode = import_task((0, 1, "a_0001.png".into()), Some("Frame 40 of 300".into()), 0);
        assert_eq!((encode.progress, encode.detail.as_str()), (None, "Frame 40 of 300"));
        assert_eq!(import_task((0, 1, "a.mov".into()), None, 0).title, "Importing 1 file");
    }
}
/// Whether copied files give the importer anything: a media file, or a
/// folder (which it reads for media).
pub(crate) fn pasted_files_hold_media(paths: &[PathBuf]) -> bool {
    paths
        .iter()
        .any(|p| pm_builtins::media_import::classify(p).is_some() || p.is_dir())
}
/// A copied picture as a PNG file in scratch that lasts until its import is done.
pub(crate) fn stage_pasted_image(data: Vec<u8>, png: bool) -> Option<(tempfile::TempDir, PathBuf)> {
    let png = if png {
        data
    } else {
        platform::tiff_to_png(&data)?
    };
    let dir = tempfile::Builder::new()
        .prefix("powermove-paste-")
        .tempdir()
        .ok()?;
    let path = dir.path().join("Pasted Image.png");
    std::fs::write(&path, png).ok()?;
    Some((dir, path))
}

/// What picked or dropped paths bring in ([`plan_import`]).
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Brought {
    /// Folders that keep their structure in the Project panel.
    pub kept: Vec<PathBuf>,
    /// Files imported as they are.
    pub files: Vec<PathBuf>,
    /// One image sequence to offer: its frames, and what Individual Images
    /// imports instead.
    pub sequence: Option<(Vec<PathBuf>, Vec<PathBuf>)>,
}
/// A folder of numbered frames, numbered files chosen together, or one
/// numbered frame with its run beside it is offered as one image sequence
/// (never with `alt`: Option keeps files apart); other folders keep their
/// structure; other files import as they are.
pub(crate) fn plan_import(paths: Vec<PathBuf>, alt: bool) -> Brought {
    let (folders, files): (Vec<_>, Vec<_>) = paths.into_iter().partition(|p| p.is_dir());
    let mut plan = Brought::default();
    for dir in folders {
        let frames = folder_frames(&dir);
        if !alt
            && plan.sequence.is_none()
            && !frames
                .iter()
                .any(|path| pm_builtins::media_import::is_svg_path(path))
            && crate::media_sequence::candidate(&frames)
        {
            plan.sequence = Some((frames.clone(), frames));
        } else {
            plan.kept.push(dir);
        }
    }
    match (!alt
        && plan.sequence.is_none()
        && !files
            .iter()
            .any(|path| pm_builtins::media_import::is_svg_path(path)))
    .then(|| crate::media_sequence::offered(&files))
    .flatten()
    {
        Some(frames) => plan.sequence = Some((frames, files)),
        None => plan.files = files,
    }
    plan
}

/// A dropped folder's own media files (not its subfolders'), in name order:
/// what is offered as an image sequence when they are one.
fn folder_frames(dir: &std::path::Path) -> Vec<PathBuf> {
    let mut frames: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|p| pm_builtins::media_import::classify(p).is_some() && p.is_file())
        .collect();
    frames.sort();
    frames
}

#[cfg(test)]
mod drop_tests {
    use super::{Brought, folder_frames, plan_import};

    /// An extension's `assets.import` takes what the shipped v1 took as
    /// media (`assetKind`): by type before name, LUTs, 3D models. A text
    /// file was refused there too ("Unsupported media file").
    #[test]
    fn an_extension_imports_what_v1_took_as_media() {
        use super::{typed_extension, typed_media};
        let png = b"\x89PNG\r\n\x1a\n";
        let mp4 = b"\0\0\0\x18ftypisom";
        // Bytes made as media import under any name, as what they are.
        assert_eq!(typed_extension("video/mp4", mp4).as_deref(), Some("mp4"));
        assert_eq!(typed_extension("image/png", png).as_deref(), Some("png"));
        assert_eq!(typed_extension("image/png", b"not yet").as_deref(), Some("png"));
        assert_eq!(typed_extension("audio/mpeg", b"").as_deref(), Some("mp3"));
        assert_eq!(typed_extension("video/quicktime", b"").as_deref(), Some("mov"));
        assert_eq!(typed_extension("model/gltf-binary", b"glTF").as_deref(), Some("glb"));
        assert_eq!(typed_extension("text/plain+obj", b"v 0 0 0").as_deref(), Some("obj"));
        assert_eq!(typed_extension("image/x-nothing", b"").as_deref(), None);
        assert!(typed_media("IMAGE/PNG") && typed_media("audio/x-wav") && typed_media("model/obj"));
        // Not media to v1 either.
        for kind in ["text/plain", "application/json", "application/octet-stream", ""] {
            assert!(!typed_media(kind), "{kind}");
        }
        // A LUT imports as a `lut` asset; a text file isn't media.
        assert!(crate::colour::lut_file(std::path::Path::new("Grade.CUBE")).is_some());
        assert!(crate::colour::lut_file(std::path::Path::new("look.3dl")).is_some());
        assert!(pm_builtins::media_import::classify(std::path::Path::new("notes.txt")).is_none());
        // A file written for it is named for Import Media in its own folder.
        let file = pm_compat_runner::files::stage(mp4, "clip").unwrap();
        let renamed = pm_compat_runner::files::rename_staged(file, "clip.mp4").unwrap();
        assert_eq!(pm_builtins::media_import::classify(&renamed).unwrap().0, "video");
        pm_compat_runner::files::release(file);
    }
    /// What Import and a drop bring: a folder of numbered frames and one
    /// numbered frame with its run each offer one sequence (Individual
    /// Images keeps what was picked); with Option they import apart; another
    /// folder keeps its structure.
    #[test]
    fn picked_and_dropped_frames_are_offered_as_a_sequence() {
        let dir = tempfile::tempdir().unwrap();
        let renders = dir.path().join("renders");
        std::fs::create_dir_all(&renders).unwrap();
        for n in 1..=3 {
            std::fs::write(renders.join(format!("shot.{n:04}.png")), b"png").unwrap();
        }
        let frames = folder_frames(&renders);
        let mixed = dir.path().join("mixed");
        std::fs::create_dir_all(&mixed).unwrap();
        std::fs::write(mixed.join("intro.png"), b"png").unwrap();
        assert_eq!(
            plan_import(vec![renders.clone(), mixed.clone()], false),
            Brought {
                kept: vec![mixed.clone()],
                files: vec![],
                sequence: Some((frames.clone(), frames.clone())),
            }
        );
        let one = renders.join("shot.0002.png");
        assert_eq!(
            plan_import(vec![one.clone()], false),
            Brought {
                sequence: Some((frames.clone(), vec![one.clone()])),
                ..Default::default()
            }
        );
        assert_eq!(
            plan_import(vec![one.clone(), renders.clone()], true),
            Brought {
                kept: vec![renders],
                files: vec![one],
                sequence: None,
            }
        );
    }

    /// A dropped folder of numbered frames is offered as one image sequence
    /// (its own media files in name order; notes and subfolders are not
    /// frames); a folder of unrelated media is not.
    #[test]
    fn a_dropped_folder_of_numbered_frames_is_offered_as_a_sequence() {
        let dir = tempfile::tempdir().unwrap();
        let renders = dir.path().join("renders");
        std::fs::create_dir_all(renders.join("old")).unwrap();
        for n in [3, 1, 2, 10] {
            std::fs::write(renders.join(format!("shot.{n:04}.png")), b"png").unwrap();
        }
        std::fs::write(renders.join("notes.txt"), b"not a frame").unwrap();
        std::fs::write(renders.join("old/shot.0001.png"), b"png").unwrap();
        let frames = folder_frames(&renders);
        let names: Vec<_> = frames
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            names,
            [
                "shot.0001.png",
                "shot.0002.png",
                "shot.0003.png",
                "shot.0010.png"
            ]
        );
        assert!(crate::media_sequence::candidate(&frames));
        let mixed = dir.path().join("mixed");
        std::fs::create_dir_all(&mixed).unwrap();
        std::fs::write(mixed.join("intro.png"), b"png").unwrap();
        std::fs::write(mixed.join("music.wav"), b"wav").unwrap();
        assert!(!crate::media_sequence::candidate(&folder_frames(&mixed)));
    }
}
