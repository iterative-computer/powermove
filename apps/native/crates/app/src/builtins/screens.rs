//! Home and the Store use the same interface preferences and v4 generations as
//! the editor. The native controllers keep ownership of navigation and sheets.
use super::*;
use pm_design::UiMountMode;
use std::cell::RefCell;

fn candidates(page: &str) -> impl Iterator<Item = &str> {
    std::iter::once(page).chain(matches!(page, "recents" | "trash").then_some("home"))
}

fn compose(
    native: AnyElement,
    mode: UiMountMode,
    custom: AnyElement,
    horizontal: bool,
) -> AnyElement {
    let container = div()
        .flex()
        .min_w(px(0.))
        .min_h(px(0.))
        .when(!horizontal, |d| d.flex_col())
        .when(!horizontal, |d| d.flex_1())
        .when(horizontal, |d| d.flex_none().h_full());
    match mode {
        UiMountMode::Replace => container.child(custom),
        UiMountMode::Prepend => container.child(custom).child(native),
        UiMountMode::Append => container.child(native).child(custom),
    }
    .into_any_element()
}

pub(crate) fn render(
    owner: Option<&WeakEntity<Controller>>,
    page: &str,
    state: impl FnOnce() -> Value,
    sidebar: Option<AnyElement>,
    content: AnyElement,
    native_content: Rc<std::cell::Cell<bool>>,
    window: &mut Window,
    cx: &mut App,
) -> Vec<AnyElement> {
    native_content.set(true);
    let native =
        |sidebar: Option<AnyElement>, content| sidebar.into_iter().chain([content]).collect();
    let Some(owner) = owner.and_then(WeakEntity::upgrade) else {
        return native(sidebar, content);
    };
    owner.update(cx, |ctrl, cx| {
        let shell = ctrl.shell_entity().ok().filter(|s| {
            s.read(cx)
                .controls
                .components
                .keys()
                .any(|key| key.starts_with("screen."))
        });
        let mut mount = |suffix: &str, cx: &mut App| {
            let shell = shell.as_ref()?;
            candidates(page).find_map(|id| {
                shell.update(cx, |editor, cx| {
                    editor.screen_mount(&format!("screen.{id}{suffix}"), page, window, cx)
                })
            })
        };
        let root = mount("", cx);
        if let Some((UiMountMode::Replace, custom)) = root {
            native_content.set(false);
            return vec![
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .child(custom)
                    .into_any_element(),
            ];
        }
        let sidebar = sidebar.map(|s| match mount(".sidebar", cx) {
            Some((mode, custom)) => compose(s, mode, custom, true),
            None => s,
        });
        let content = match mount(".content", cx) {
            Some((mode, custom)) => {
                if mode == UiMountMode::Replace {
                    native_content.set(false);
                }
                compose(content, mode, custom, false)
            }
            None => content,
        };
        let view = ctrl.screen_view(page, state, window, cx);
        let body = if let Some(view) = view {
            attach_regions(&view, page, sidebar, content, native_content, cx);
            vec![view.into_any_element()]
        } else {
            native(sidebar, content)
        };
        match root {
            None => body,
            Some((mode, custom)) => {
                let body = div().flex().flex_1().min_h(px(0.)).children(body);
                vec![compose(body.into_any_element(), mode, custom, false)]
            }
        }
    })
}

fn attach_regions(
    view: &Entity<SurfaceView>,
    page: &str,
    sidebar: Option<AnyElement>,
    content: AnyElement,
    native_content: Rc<std::cell::Cell<bool>>,
    cx: &mut App,
) {
    // Only the first unique semantic node can claim a native element.
    // These are frame-local, like the containing uncached SurfaceView.
    let has_content = native_content.replace(false);
    let mut mounts = pm_shell::integration::ChromeMounts::new();
    for (name, element) in [
        ("screen.sidebar", sidebar),
        ("screen.content", Some(content)),
    ] {
        if let Some(element) = element {
            let claimed = native_content.clone();
            let slot = RefCell::new(Some(element));
            mounts.insert(
                name.into(),
                Rc::new(move || {
                    if name == "screen.content" {
                        claimed.set(has_content);
                    }
                    slot.borrow_mut()
                        .take()
                        .unwrap_or_else(|| div().into_any_element())
                }),
            );
        }
    }
    view.update(cx, |v, cx| v.set_chrome_mounts(mounts, json!(page), cx));
}

impl Controller {
    fn screen_fork<'a>(&self, page: &'a str) -> Option<&'a str> {
        candidates(page).find(|id| {
            self.extensions
                .forks
                .values()
                .any(|(target, _)| target == id)
                || self.extensions.panel_replacements.contains_key(*id)
        })
    }

    fn screen_view(
        &mut self,
        page: &str,
        state: impl FnOnce() -> Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<SurfaceView>> {
        let id = self.screen_fork(page)?;
        let runtime = self.builtins.runtime.clone()?;
        let generation = *self.builtins.generations.get(id)?;
        if !self.builtins.ready.contains(id) || !runtime.screen_healthy(id, generation) {
            return None;
        }
        runtime.update_screen(id, state());
        let tokens = self.host.borrow().tokens.clone();
        let controls = self.builtins.controls.clone();
        if let Some(p) = self.builtins.pending.remove(id)
            && p.generation == generation
        {
            let natives = self.builtins.natives.clone();
            let view = cx.new(|cx| {
                SurfaceView::new_with_controls(
                    runtime,
                    p,
                    tokens.clone(),
                    controls.clone(),
                    natives,
                    window,
                    cx,
                )
            });
            self.builtins.views.insert(id.into(), view);
        }
        let view = self.builtins.views.get(id)?.clone();
        let publication = &view.read(cx).publication;
        if publication.generation != generation || publication.surface.nodes().len() <= 1 {
            return None;
        }
        view.update(cx, |v, cx| {
            v.attach(window, cx);
            if *v.tokens() != tokens || v.controls() != &controls {
                v.retheme_with_controls(tokens, controls, cx);
            }
        });
        Some(view)
    }

    pub(super) fn screen_action(
        &mut self,
        id: &str,
        input: &Value,
        cx: &mut Context<Self>,
    ) -> Result<Value, String> {
        let kind = input["kind"].as_str().unwrap_or("");
        let value = input["value"].as_str().unwrap_or("");
        if value.len() > 4096 {
            return Err("Screen action value too long".into());
        }
        // A late click after navigation must not target a different page.
        if self.pages.shown.as_deref() == Some("store") && id == "store" {
            if let Some(store) = self.store.clone()
                && input["page"] == store.read(cx).screen_page()
            {
                if kind == "home" {
                    self.surface_command("home", cx);
                } else {
                    store.update(cx, |s, cx| s.screen_action(kind, value, cx))?;
                }
                return Ok(Value::Null);
            }
        } else if self.pages.shown.is_none()
            && self.home_shown()
            && let Some(library) = self.library.clone()
        {
            let page = library.read(cx).controller.query.section.key();
            if self.screen_fork(page) == Some(id) && input["page"] == page {
                match kind {
                    "newProject" | "store" => self.host.borrow().send_command(kind, vec![]),
                    "openFile" => self.host.borrow().send_command("open", vec![]),
                    _ => {
                        // Opening a project calls back into this controller via the
                        // library sink. Release its current borrow before pumping.
                        let (kind, value) = (kind.to_owned(), value.to_owned());
                        let errors = self.errors.clone();
                        cx.defer(move |cx| {
                            if library.read(cx).controller.query.section.key() == page
                                && let Err(error) =
                                    library.update(cx, |s, cx| s.screen_action(&kind, &value, cx))
                            {
                                errors
                                    .borrow_mut()
                                    .push("Extension", &format!("{page}: {error}"));
                            }
                        });
                    }
                }
                return Ok(Value::Null);
            }
        }
        Ok(Value::Bool(false))
    }
}

/// At startup there is no document host. Only load enabled, trusted v4
/// replacements for application screens. Never boot unrelated extensions.
fn application_screens(
    runtime: &Builtins,
    profile: &std::path::Path,
    enabled: &BTreeMap<String, pm_kernel::state::ExtensionEntry>,
    saved: &BTreeMap<String, String>,
) -> Vec<Value> {
    use pm_compat_runner::{compile, discovery};
    use pm_ext_history::origin::{Origin, Runs};
    let compiler = compile::LazySvelte::new(runtime.compiler_pool());
    let cache = profile.join("extensions-build");
    discovery::scan(&crate::extensions::roots(profile))
        .into_iter()
        .filter_map(|found| {
            let manifest = found.manifest.as_ref().ok()?;
            let declared = crate::extension_authoring::replaced_panel(manifest);
            let panel = match declared {
                Some(id) => id,
                None if manifest["replaces"]
                    .as_array()
                    .is_some_and(|ids| !ids.is_empty()) =>
                {
                    return None;
                }
                None => saved.iter().find(|(_, id)| **id == found.id)?.0.as_str(),
            };
            if !pm_builtins::SCREENS.contains(&panel)
                || pm_builtins::is_protected_surface(&found.id)
                || manifest["apiVersion"] != 4
                || enabled
                    .get(&found.id)
                    .is_some_and(|e| !e.enabled || e.stopped_this_run())
            {
                return None;
            }
            let mut record = discovery::record(&found, true, Ok(Value::Null));
            if record["trust"] == "store" {
                return None;
            }
            let entry = manifest["entry"].as_str().unwrap_or("index.ts");
            // What it may run as is asked of the files compiled, as the host does.
            match compile::compile(&Origin::of(&found.directory), entry, 4, &compiler, Some(&cache)) {
                Ok(graph) if graph.runs() != Runs::Freely => None,
                Ok(graph) => {
                    if declared.is_none() && !graph.has_panel {
                        return None;
                    }
                    record["graph"] = graph.to_json();
                    Some(record)
                }
                Err(error) => {
                    runtime.report_screen_error(panel, &format!("{}: {error}", found.id));
                    None
                }
            }
        })
        .collect()
}

type Entries = Arc<BTreeMap<String, pm_kernel::state::ExtensionEntry>>;

struct ScreenScan {
    revision: u64,
    entries: Entries,
    epoch: Arc<()>,
    saved: BTreeMap<String, String>,
}

impl ScreenScan {
    fn current(&self, revision: u64, entries: &Entries, epoch: &Arc<()>) -> bool {
        self.revision == revision
            && Arc::ptr_eq(&self.entries, entries)
            && Arc::ptr_eq(&self.epoch, epoch)
    }
}

impl Controller {
    fn saved_screen_panels(&self, cx: &App) -> BTreeMap<String, String> {
        let Ok(shell) = self.shell_entity() else {
            return BTreeMap::new();
        };
        let saved = &shell.read(cx).chrome.panel_replacements;
        pm_builtins::SCREENS
            .into_iter()
            .filter_map(|id| Some((id.to_owned(), saved.get(id)?.clone())))
            .collect()
    }

    /// A saved panel may stand in for more than one screen. Load only its
    /// requested screen instances, never its normal dock or background work.
    fn apply_application_screens(
        &mut self,
        records: Vec<Value>,
        saved: &BTreeMap<String, String>,
        runtime: &Arc<Builtins>,
        cx: &mut Context<Self>,
    ) {
        let (mut forks, panels): (Vec<_>, Vec<_>) = records
            .into_iter()
            .partition(|r| crate::extension_authoring::replaced_panel(&r["manifest"]).is_some());
        for target in pm_builtins::SCREENS {
            let replacement = saved
                .get(target)
                .and_then(|id| panels.iter().find(|p| p["id"] == *id).map(|p| (id, p)));
            if let Some((id, panel)) = replacement {
                self.mount_panel_replacement(
                    target,
                    id,
                    panel["graph"].clone(),
                    runtime.clone(),
                    cx,
                );
            } else if self.extensions.panel_replacements.remove(target).is_some() {
                self.builtins.forget_surface(target);
                let worker = runtime.clone();
                self.extensions
                    .surface_job(target, cx, move || worker.restore_screen(target))
                    .detach();
            }
        }
        // Retire a shadowed fork's bookkeeping too, so it can remount
        // immediately when a saved replacement is switched off.
        forks.retain(|record| {
            crate::extension_authoring::replaced_panel(&record["manifest"])
                .is_some_and(|id| !self.extensions.panel_replacements.contains_key(id))
        });
        self.apply_surfaces(forks, true, cx);
    }

    pub(super) fn watch_application_screens(
        &self,
        runtime: &Arc<Builtins>,
        cx: &mut Context<Self>,
    ) {
        let runtime = Arc::downgrade(runtime);
        let kernel = self.kernel.clone();
        let profile = self.profile.clone();
        cx.spawn(async move |this, cx| {
            let mut seen: Option<ScreenScan> = None;
            loop {
                let Some(current) = runtime.upgrade() else {
                    break;
                };
                let Ok(epoch) = this.update(cx, |v, cx| {
                    v.extensions
                        .host
                        .is_none()
                        .then(|| (v.extensions.native_epoch.clone(), v.saved_screen_panels(cx)))
                }) else {
                    break;
                };
                let entries = kernel.state().extensions.clone();
                let revision = pm_compat_runner::host::rescan_revision();
                // Opening a project replaces the extension host, even on a failed
                // or AlreadyOpen result. Resume Home on the new host generation.
                if let Some((epoch, saved)) = epoch {
                    if seen.as_ref().is_none_or(|scan| {
                        scan.saved != saved || !scan.current(revision, &entries, &epoch)
                    }) {
                        let scan = ScreenScan {
                            revision,
                            entries,
                            epoch,
                            saved,
                        };
                        let profile = profile.clone();
                        let worker = current.clone();
                        let snapshot = scan.entries.clone();
                        let targets = scan.saved.clone();
                        let wanted = cx
                            .background_spawn(async move {
                                application_screens(&worker, &profile, &snapshot, &targets)
                            })
                            .await;
                        let applied = this
                            .update(cx, |v, cx| {
                                if !v.builtins.owns_runtime(&current)
                                    || v.extensions.host.is_some()
                                    || v.saved_screen_panels(cx) != scan.saved
                                    || !scan.current(
                                        pm_compat_runner::host::rescan_revision(),
                                        &kernel.state().extensions,
                                        &v.extensions.native_epoch,
                                    )
                                {
                                    return false;
                                }
                                v.apply_application_screens(wanted, &scan.saved, &current, cx);
                                cx.notify();
                                true
                            })
                            .unwrap_or(false);
                        if applied {
                            seen = Some(scan);
                        }
                    }
                } else {
                    seen = None;
                }
                drop(current);
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(1))
                    .await;
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[::core::prelude::v1::test]
    fn screen_fork_reloads_after_failed_or_already_open_resets_even_between_polls() {
        let entries = Arc::new(BTreeMap::new());
        let initial = crate::extensions::Extensions::default();
        let scan = ScreenScan {
            revision: 1,
            entries: entries.clone(),
            epoch: initial.native_epoch.clone(),
            saved: BTreeMap::new(),
        };
        assert!(scan.current(1, &entries, &initial.native_epoch));
        // Both failures reset Extensions without changing disk or the application runtime.
        let reset = crate::extensions::Extensions::default();
        assert!(!scan.current(1, &entries, &reset.native_epoch));
        assert!(!scan.current(2, &entries, &initial.native_epoch));
    }

    #[::core::prelude::v1::test]
    fn screen_forks_before_a_project_opens_are_scoped_and_receive_live_state() {
        let dir = tempfile::tempdir().unwrap();
        let actor = pm_kernel::KernelActor::spawn(pm_kernel::KernelConfig::default());
        let runtime = Builtins::application(actor.handle(), || {}, None).unwrap();
        for panel in ["home", "store", "timeline", "settings"] {
            let id = format!("test-{panel}");
            let root = dir.path().join("extensions").join(&id);
            std::fs::create_dir_all(&root).unwrap();
            if panel == "store" {
                // Store installs without an explicit trust decision cannot run at launch.
                std::fs::write(root.join(".powermove-store.json"), "{}").unwrap();
            }
            let manifest = json!({"id":id, "name":"Custom screen", "version":"1.0.0",
                "apiVersion":4, "entry":"mount.tsx", "replaces":[panel]});
            std::fs::write(root.join("manifest.json"), manifest.to_string()).unwrap();
            std::fs::write(root.join("mount.tsx"), r#"
                export async function mount(env) {
                    const root = env.root();
                    const refresh = () => root.render(<text>{env.native("screen.state")?.page ?? "initial"}</text>);
                    await refresh();
                    return { root, publish: refresh, dispose: () => root.dispose() };
                }
            "#).unwrap();
        }
        let local = dir.path().join("extensions/custom-panel");
        std::fs::create_dir_all(&local).unwrap();
        std::fs::write(
            local.join("manifest.json"),
            json!({"id":"custom-panel", "name":"Saved panel",
            "version":"1.0.0","apiVersion":4,"entry":"mount.tsx"})
            .to_string(),
        )
        .unwrap();
        std::fs::copy(
            dir.path().join("extensions/test-home/mount.tsx"),
            local.join("mount.tsx"),
        )
        .unwrap();
        let saved = BTreeMap::from([("store".to_owned(), "custom-panel".to_owned())]);
        let restored = application_screens(&runtime, dir.path(), &BTreeMap::new(), &saved);
        assert!(
            restored
                .iter()
                .any(|p| p["id"] == "custom-panel" && p["graph"]["hasPanel"] == true)
        );
        let disabled = pm_kernel::state::ExtensionEntry {
            id: "test-home".into(),
            installed: true,
            enabled: false,
            version: "1.0.0".into(),
            source: pm_model::Value::Null,
        };
        assert!(
            application_screens(
                &runtime,
                dir.path(),
                &BTreeMap::from([(disabled.id.clone(), disabled)]),
                &BTreeMap::new()
            )
            .is_empty()
        );
        let screens = application_screens(&runtime, dir.path(), &BTreeMap::new(), &BTreeMap::new());
        assert_eq!(screens.len(), 1);
        assert_eq!(screens[0]["id"], "test-home");
        let ticket = runtime
            .replace("home", "test-home", &screens[0]["graph"])
            .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        let generation = crate::ticket::answer(ticket, deadline)
            .unwrap()
            .unwrap()
            .generation
            .number;
        assert!(runtime.screen_healthy("home", generation));
        runtime.restore_screen("home");
        assert!(!runtime.is_panel_generation("home", generation));
        assert!(!runtime.interface_sources().contains_key("home"));
        let generation = crate::ticket::answer(
            runtime
                .replace("home", "test-home", &screens[0]["graph"])
                .unwrap(),
            deadline,
        )
        .unwrap()
        .unwrap()
        .generation
        .number;
        assert!(runtime.screen_healthy("home", generation));
        for page in ["recents", "trash"] {
            runtime.update_screen("home", json!({"page":page}));
            loop {
                if runtime.take_publications().iter().any(|p| {
                    p.panel == "home" && p.surface.nodes().values().any(|node| node.text == page)
                }) {
                    break;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "{:?}",
                    runtime.take_errors()
                );
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
        runtime.close();
        actor.shutdown();
    }

    #[::core::prelude::v1::test]
    fn screen_fork_action_rejection_keeps_the_screen_healthy() {
        let dir = tempfile::tempdir().unwrap();
        let template = include_str!("../../../../js/v4/panels/screen/mount.tsx");
        let edit = template.replace(
            r#"<div id="screen.content" role="group" label="Content" />"#,
            r#"<button id="test-action" onClick={() => act("bad")}>Test</button>"#,
        );
        std::fs::write(dir.path().join("mount.tsx"), edit).unwrap();
        let actor = pm_kernel::KernelActor::spawn(pm_kernel::KernelConfig::default());
        let runtime = Builtins::application(actor.handle(), || {}, None).unwrap();
        let compiler = pm_compat_runner::compile::LazySvelte::new(runtime.compiler_pool());
        let graph = pm_compat_runner::compile::compile(&pm_ext_history::origin::Origin::of(dir.path()), "mount.tsx", 4, &compiler, None)
            .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        let generation = crate::ticket::answer(
            runtime
                .replace("store", "test-store", &graph.to_json())
                .unwrap(),
            deadline,
        )
        .unwrap()
        .unwrap()
        .generation
        .number;
        let p = runtime.take_publications().pop().unwrap();
        let target = p
            .surface
            .nodes()
            .values()
            .find(|n| n.props.get("id").and_then(Value::as_str) == Some("test-action"))
            .unwrap()
            .id;
        let click = runtime
            .event(
                "store",
                generation,
                p.surface.revision(),
                target,
                "click",
                Default::default(),
            )
            .unwrap();
        crate::ticket::answer(click, deadline).unwrap().unwrap();
        let request = runtime
            .take_platform_requests()
            .into_iter()
            .find(|r| r.operation == "screen.action")
            .unwrap();
        runtime.platform_reply(request.id, Err("Unknown Store action".into()));
        loop {
            let errors = runtime.take_errors();
            if !errors.is_empty() {
                assert!(errors[0].contains("Unknown Store action"), "{errors:?}");
                break;
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(runtime.screen_healthy("store", generation));
        runtime.close();
        actor.shutdown();
    }

    #[::core::prelude::v1::test]
    fn screen_fork_native_regions_lay_out_and_repaint_inside_jsx() {
        struct Probe(Entity<SurfaceView>);
        impl Render for Probe {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let sidebar = div()
                    .id("side")
                    .debug_selector(|| "screen-side".into())
                    .flex_none()
                    .w(px(180.))
                    .h_full();
                let content = div()
                    .id("body")
                    .debug_selector(|| "screen-body".into())
                    .flex_1()
                    .h_full();
                attach_regions(
                    &self.0,
                    "recents",
                    Some(sidebar.into_any_element()),
                    content.into_any_element(),
                    Rc::new(std::cell::Cell::new(true)),
                    cx,
                );
                div().size_full().child(self.0.clone())
            }
        }
        let actor = pm_kernel::KernelActor::spawn(pm_kernel::KernelConfig::default());
        let mut runtime = Builtins::application(actor.handle(), || {}, None).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        crate::ticket::answer(runtime.mount("home").unwrap(), deadline)
            .unwrap()
            .unwrap();
        let publication = runtime.take_publications().pop().unwrap();
        let runtime = Arc::new(runtime);
        let mut app = TestAppContext::single();
        let (probe, cx) = app.add_window_view(|window, cx| {
            Probe(cx.new(|cx| {
                SurfaceView::new(
                    runtime.clone(),
                    publication,
                    pm_design::Tokens::new(pm_design::Scheme::Light, Default::default()),
                    Default::default(),
                    window,
                    cx,
                )
            }))
        });
        for _ in 0..2 {
            probe.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
            let side = cx.debug_bounds("screen-side").unwrap();
            let body = cx.debug_bounds("screen-body").unwrap();
            assert_eq!(side.size.width, px(180.));
            assert_eq!(side.right(), body.left());
            assert!(
                body.size.width > px(100.) && body.size.height > px(100.),
                "{body:?}"
            );
        }
        runtime.close();
        actor.shutdown();
    }
}
