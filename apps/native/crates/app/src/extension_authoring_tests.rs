use super::*;
use pm_mcp::extensions::{ExtensionHost, fork};
use serde_json::json;
use std::{
    fs,
    time::{Duration, Instant},
};

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(pm_kernel::new_id(name));
    fs::create_dir_all(&dir).unwrap();
    dir
}
fn write(dir: &Path, manifest: Value, files: &[(&str, &str)]) -> Value {
    fs::create_dir_all(dir).unwrap();
    fs::write(dir.join("manifest.json"), manifest.to_string()).unwrap();
    for (name, text) in files {
        fs::write(dir.join(name), text).unwrap();
    }
    manifest::parse(&manifest).unwrap()
}

#[test]
fn shipped_api_pack_includes_hand_editing_guidance() {
    for (index, path) in [
        ("EXTENSIONS.md", "HANDOFF.md"),
        ("v3/EXTENSIONS.md", "v3/HANDOFF.md"),
    ] {
        let read = |path| PACK.iter().find(|entry| entry.0 == path).unwrap().1;
        assert!(read(index).contains("[Leave the project ready for hand editing](HANDOFF.md)"));
        assert!(read(path).starts_with("## Leave the project ready for hand editing"));
        assert_eq!(read(path), HANDOFF_GUIDE);
    }
}

#[test]
fn the_shipped_sample_and_a_v3_extension_pass_and_broken_code_reports_why() {
    let root = scratch("pm-authoring-check");
    let sample = PACK
        .iter()
        .filter_map(|(n, t)| n.strip_prefix("samples/hello-panel/").map(|n| (n, *t)))
        .collect::<Vec<_>>();
    let raw: Value = serde_json::from_str(
        sample
            .iter()
            .find(|(n, _)| *n == "manifest.json")
            .unwrap()
            .1,
    )
    .unwrap();
    let parsed = write(&root.join("hello-panel"), raw, &sample);
    check(&Origin::of(&root.join("hello-panel")), &parsed).unwrap();

    let v3 = write(
        &root.join("v3-command"),
        json!({"id":"v3-command","name":"V3","version":"1.0.0","apiVersion":3,"entry":"index.ts"}),
        &[("index.ts", "export default function activate() {}")],
    );
    check(&Origin::of(&root.join("v3-command")), &v3).unwrap();

    let broken = write(
        &root.join("broken"),
        json!({"id":"broken","name":"Broken","version":"1.0.0","apiVersion":4,"entry":"index.tsx"}),
        &[("index.tsx", "export const nothing = 1;")],
    );
    let error = check(&Origin::of(&root.join("broken")), &broken).unwrap_err();
    assert!(
        error.contains("exports view(), mount(env), or activate(ctx)"),
        "{error}"
    );
    // A compile error names the file, line and column, as main's did.
    fs::write(
        root.join("broken/index.tsx"),
        "export const a = 1;\nexport function view( {",
    )
    .unwrap();
    let error = check(&Origin::of(&root.join("broken")), &broken).unwrap_err();
    assert!(error.starts_with("index.tsx:2:"), "{error}");
    assert!(!error.contains("OxcDiagnostic"), "{error}");
    fs::write(
        root.join("broken/index.tsx"),
        "import { readFileSync } from 'node:fs'; export const view = () => String(readFileSync);",
    )
    .unwrap();
    assert!(
        check(&Origin::of(&root.join("broken")), &broken)
            .unwrap_err()
            .contains("node:fs")
    );
    let _ = fs::remove_dir_all(root);
}

/// Each replaceable built-in ships source that compiles in a panel isolate.
#[test]
fn supported_built_ins_fork_and_compile_but_settings_is_protected() {
    let profile = scratch("pm-authoring-forks");
    let host = AppExtensions::new(profile.clone());
    let stage = profile.join("stage");
    let builtins = host.builtins().unwrap();
    for panel in pm_builtins::BUILTIN_PANELS.iter().map(|p| p.id.as_str()) {
        assert!(
            builtins.join(panel).join("manifest.json").exists(),
            "{panel}"
        );
        if panel == "settings" {
            assert!(pm_builtins::is_protected_surface(panel));
            assert!(fork(&host, panel, None, &stage).is_err());
            let manifest = json!({
                "id": "synthetic-settings-fork",
                "name": "Synthetic Settings Fork",
                "version": "1.0.0",
                "apiVersion": 4,
                "entry": "index.tsx",
                "replaces": ["settings"],
            });
            assert!(host.manifest(&manifest).is_err());
            assert_eq!(replaced_panel(&manifest), None);
            continue;
        }
        let forked = fork(&host, panel, None, &stage).unwrap();
        let dir = PathBuf::from(forked["dir"].as_str().unwrap());
        let raw: Value =
            serde_json::from_slice(&fs::read(dir.join("manifest.json")).unwrap()).unwrap();
        let parsed = host.manifest(&raw).unwrap();
        assert_eq!(replaced_panel(&parsed), Some(panel));
        assert!(
            dir.join("README.md").is_file(),
            "{panel} fork documentation"
        );
        let readme = fs::read_to_string(dir.join("README.md")).unwrap();
        assert!(
            readme.contains("## Customizing a fork"),
            "{panel} fork documentation"
        );
        // Exercise publication, not just compilation: the same path agents use.
        publish_fork(panel, None);
        println!("{panel}: unedited fork compiled, published and replaced the built-in");
    }
    // The copy is content-addressed: a second call reuses it.
    assert_eq!(host.builtins().unwrap(), builtins);
    let _ = fs::remove_dir_all(profile);
}

const PROJECT: &str = r##"{"id":"synthetic","name":"Synthetic Film","compId":"c","w":640,"h":360,"fps":30,"dur":10,"bg":"#000000","assets":{},"comps":{},"layers":[{"id":"a","type":"shape","name":"Headline","from":0,"dur":10,"on":true,"lock":false,"p":{"opacity":{"v":100,"kf":[]},"position.x":{"v":320,"kf":[]},"position.y":{"v":180,"kf":[]}},"d":{"w":100,"h":100},"fx":[]}]}"##;

/// Publish via the same MCP tools agents call, then open the *installed* source
/// on the native panel runtime. Each case gets its own isolated profile.
fn publish_fork(panel: &str, edit: Option<(&str, &str, &str, &str)>) {
    use pm_mcp::{Automation, McpSession};
    use std::sync::{Arc, Mutex};
    let profile = tempfile::tempdir().unwrap();
    let root = profile.path();
    let live = root.join("extensions");
    let mut automation = Automation::new(root.to_owned(), root.join("exports")).unwrap();
    automation
        .create_project(&json!({"name":"Synthetic"}))
        .unwrap();
    automation.extensions = Some(Arc::new(AppExtensions::new(root.to_owned())));
    let mut session = McpSession::new(Arc::new(Mutex::new(automation)));
    session
        .dispatch(
            "start_session",
            &json!({"prompt":"Customize a built-in panel","includeExtensionStaging":true}),
        )
        .unwrap();
    let forked = session
        .dispatch("fork_builtin_extension", &json!({"id":panel}))
        .unwrap_or_else(|e| panic!("{panel} fork: {e:?}"));
    let id = forked["forkId"].as_str().unwrap();
    let dir = PathBuf::from(forked["dir"].as_str().unwrap());
    if let Some((file, original, replacement, _)) = edit {
        let path = dir.join(file);
        let source = fs::read_to_string(&path).unwrap();
        assert!(
            source.contains(original),
            "{panel}: edit source no longer present"
        );
        fs::write(path, source.replacen(original, replacement, 1)).unwrap();
    }
    let published = session
        .dispatch(
            "publish_extensions",
            &json!({
                "extensions":[{"id":id,"action":"created","summary":"Customize panel"}]
            }),
        )
        .unwrap_or_else(|e| panic!("{panel} publish: {e:?}"));
    assert!(published["changeSetId"].is_string(), "{panel}: {published}");
    if matches!(panel, "toolbar" | "panel-header") {
        assert!(edit.is_none());
        let compiler = CompatRunner::new(&pm_compat_runner::initial()).unwrap();
        let graph = compiler.compile(&Origin::of(&live.join(id)), "mount.tsx", 4).unwrap().to_json();
        let actor = pm_kernel::KernelActor::spawn(pm_kernel::KernelConfig::default());
        actor.handle().open("synthetic", pm_kernel::OpenSource::Untitled(pm_model::json::parse(PROJECT).unwrap())).wait().unwrap().unwrap();
        let mut panels = Builtins::new(actor.handle(), "synthetic", || {}).unwrap();
        panels.update_panel_header_regions(vec![json!({"key":"group","kind":"docked","tabs":[{"id":"assets","title":"Project"}]})]);
        let mount = crate::ticket::answer(panels.mount(panel).unwrap(), Instant::now() + Duration::from_secs(20)).unwrap().unwrap().generation.number;
        let stock_toolbar = panels.toolbar_declaration_since(u64::MAX);
        let stock_headers = panels.panel_header_plans(mount);
        let fork = crate::ticket::answer(panels.replace(panel, id, &graph).unwrap(), Instant::now() + Duration::from_secs(20)).unwrap().unwrap().generation.number;
        assert_ne!(mount, fork);
        if panel == "toolbar" {
            let stock = stock_toolbar.unwrap().1;
            let replacement = panels.toolbar_declaration_since(u64::MAX).unwrap().1;
            assert!(!stock.is_empty());
            assert_eq!(stock[0]["items"], replacement[0]["items"]);
        } else {
            let replacement = panels.panel_header_plans(fork);
            assert!(!stock_headers.is_empty());
            assert_eq!(stock_headers, replacement);
        }
        assert_eq!(panels.interface_sources().get(panel).map(String::as_str), Some(id));
        assert!(panels.take_errors().is_empty());
        panels.close();
        actor.shutdown();
        session.dispatch("finish_session", &json!({"commit":true})).unwrap();
        return;
    }
    let (target, texts) = drawn(&live, id);
    assert_eq!(target, panel);
    if let Some((_, _, _, expected)) = edit {
        assert!(
            texts.iter().any(|t| t == expected),
            "{panel}: expected {expected:?}, got {texts:?}"
        );
        println!("{panel}: edited fork published and rendered {expected:?}");
    }
    session
        .dispatch("finish_session", &json!({"commit":true}))
        .unwrap();
}

// Every panel family gets an actual, visible JSX edit (not a replacement
// placeholder extension). Keep these examples small so the original mount,
// host data, controls and model still execute after the change.
macro_rules! edited_fork {
    ($test:ident, $panel:literal, $file:literal, $before:literal, $after:literal, $text:literal) => {
        #[test]
        fn $test() {
            publish_fork($panel, Some(($file, $before, $after, $text)));
        }
    };
}
edited_fork!(
    edited_fork_timeline,
    "timeline",
    "panel.tsx",
    "<Head frame={f} send={send} />",
    "<><Head frame={f} send={send} /><text>Custom Timeline</text></>",
    "Custom Timeline"
);
edited_fork!(
    edited_fork_inspector,
    "inspector",
    "view.tsx",
    "Select a layer to edit its properties.",
    "Custom Properties: select a layer.",
    "Custom Properties: select a layer."
);
edited_fork!(
    edited_fork_viewer,
    "viewer",
    "panel.tsx",
    "{viewCamera}",
    "<text>Custom Viewer</text>{viewCamera}",
    "Custom Viewer"
);
edited_fork!(
    edited_fork_assets,
    "assets",
    "index.tsx",
    "<ToolbarItem\n            id=\"media-import\"",
    "<text>Custom Project</text><ToolbarItem\n            id=\"media-import\"",
    "Custom Project"
);
edited_fork!(
    edited_fork_fxbrowser,
    "fxbrowser",
    "panel.tsx",
    "        Effects\n      </text>",
    "        Effects\n      </text><text>Custom Effects</text>",
    "Custom Effects"
);
edited_fork!(
    edited_fork_layer_effects,
    "layer-effects",
    "panel.tsx",
    "Select a layer to see its effects.",
    "Custom Effect Controls",
    "Custom Effect Controls"
);
edited_fork!(
    edited_fork_color,
    "color",
    "panel.tsx",
    "Select a layer to grade it.",
    "Custom Color",
    "Custom Color"
);
edited_fork!(
    edited_fork_easing,
    "easing",
    "panel.tsx",
    "          {PANEL_TITLE}\n        </text>",
    "          {PANEL_TITLE}\n        </text><text>Custom Easing</text>",
    "Custom Easing"
);
edited_fork!(
    edited_fork_outliner,
    "outliner",
    "panel.tsx",
    "3D objects, lights and cameras in this composition appear here.",
    "Custom Outliner",
    "Custom Outliner"
);
edited_fork!(
    edited_fork_export,
    "export",
    "panel.tsx",
    r#"                : "Export"}"#,
    r#"                : "Custom Export"}"#,
    "Custom Export"
);
edited_fork!(
    edited_fork_agent,
    "agent",
    "view.tsx",
    "<Header s={s} n={n} send={send} menu={menu} />",
    "<Header s={s} n={n} send={send} menu={menu} /><text>Custom Agent</text>",
    "Custom Agent"
);

/// The live extension's panel as a window would draw it: compiled from the
/// user folder and mounted on a real kernel, in place of a built-in for a fork.
fn drawn(live: &Path, id: &str) -> (String, Vec<String>) {
    let (panel, surface) = drawn_surface(live, id);
    (panel, surface.nodes().values().map(|n| n.text.clone()).collect())
}
fn drawn_surface(live: &Path, id: &str) -> (String, std::sync::Arc<pm_surface::Surface>) {
    let raw: Value =
        serde_json::from_slice(&fs::read(live.join(id).join("manifest.json")).unwrap()).unwrap();
    let parsed = manifest::parse(&raw).unwrap();
    let runner = CompatRunner::new(&pm_compat_runner::initial()).unwrap();
    let graph = runner
        .compile(&Origin::of(&live.join(id)), parsed["entry"].as_str().unwrap(), 4)
        .unwrap()
        .to_json();
    drop(runner);
    let actor = pm_kernel::KernelActor::spawn(pm_kernel::KernelConfig::default());
    actor
        .handle()
        .open(
            "synthetic",
            pm_kernel::OpenSource::Untitled(pm_model::json::parse(PROJECT).unwrap()),
        )
        .wait()
        .unwrap()
        .unwrap();
    let mut panels = Builtins::new(actor.handle(), "synthetic", || {}).unwrap();
    let panel = replaced_panel(&parsed).unwrap_or(id).to_owned();
    let mut old_generation = None;
    let ticket = match replaced_panel(&parsed) {
        Some(built_in) => {
            settle(panels.mount(built_in).unwrap()).unwrap();
            // Export is a window panel: it does not draw until opened.
            if built_in == "export" {
                settle(panels.show(built_in).unwrap()).unwrap();
            }
            old_generation = Some(
                panels
                    .take_publications()
                    .into_iter()
                    .find(|p| p.panel == panel)
                    .expect("built-in surface")
                    .generation,
            );
            panels.replace(built_in, id, &graph)
        }
        None => panels.mount_extension(id, &graph, None),
    };
    settle(ticket.unwrap()).unwrap_or_else(|e| panic!("{id} activation: {e}"));
    if panel == "export" {
        settle(panels.show(&panel).unwrap()).unwrap();
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    let publication = loop {
        let _ = panels.publish();
        if let Some(p) = panels
            .take_publications()
            .into_iter()
            .rev()
            .find(|p| p.panel == panel && !p.surface.nodes().is_empty())
        {
            assert_ne!(
                old_generation,
                Some(p.generation),
                "{id} must replace the original generation"
            );
            break p;
        }
        assert!(Instant::now() < deadline, "{id} never drew {panel}");
        std::thread::sleep(Duration::from_millis(5));
    };
    let errors = panels.take_errors();
    assert!(errors.is_empty(), "{id}: {errors:?}");
    let surface = publication.surface.clone();
    if panel == "status-bar" && surface.nodes().values().any(|n| n.text == "Custom status strip") {
        let panels = std::sync::Arc::new(panels);
        #[cfg(target_os = "macos")]
        capture_status_bar(panels.clone(), publication);
        panels.close();
    } else {
        panels.close();
    }
    actor.shutdown();
    (panel, surface)
}

/// Full shell rendering with real prepared V8 surfaces and the untouched native
/// fallback, without taking focus from the desktop. The shell has no project
/// attached; the same synthetic facts and workspace are used in each frame.
#[cfg(target_os = "macos")]
fn capture_status_bar(runtime: std::sync::Arc<Builtins>, fork: pm_builtins::Publication) {
    use crate::v4_view::{Natives, SurfaceView};
    use gpui::{AnyElement, App, AppContext, Context, Entity, HeadlessAppContext, IntoElement, Window, px, size};
    use pm_design::{Accessibility, Scheme, Tokens};
    use pm_shell::{integration::Integration, layout::Rect, view::Editor};
    use std::{cell::{Cell, RefCell}, rc::Rc, sync::Arc};

    struct ChromeProbe {
        runtime: Arc<Builtins>,
        publication: Option<pm_builtins::Publication>,
        view: RefCell<Option<Entity<SurfaceView>>>,
        tokens: Tokens,
        state: Rc<RefCell<Value>>,
        drew: Rc<Cell<bool>>,
    }
    impl Integration for ChromeProbe {
        fn observe(&self, _: &mut Context<Editor>) {}
        fn command(&self, _: &pm_shell::Command, _: &mut Window, _: &mut App) -> bool { false }
        fn panel(&self, _: &str, _: Rect, _: &mut Window, _: &mut App) -> Option<AnyElement> { None }
        fn project_id(&self, _: &App) -> Option<String> { None }
        fn status(&self, _: &App) -> String { "Ready".into() }
        fn status_trailing(&self, _: &App) -> String { "640×360 · 30 fps".into() }
        fn drop_paths(&self, _: Vec<PathBuf>, _: &mut App) {}
        fn status_bar_surface(&self, state: Value, _: Rect, focus: &gpui::FocusHandle, mounts: pm_shell::integration::ChromeMounts, window: &mut Window, cx: &mut App)
            -> Option<AnyElement>
        {
            *self.state.borrow_mut() = state;
            let publication = self.publication.clone()?;
            let existing = self.view.borrow().clone();
            let view = existing.unwrap_or_else(|| {
                let view = cx.new(|cx| SurfaceView::new(
                    self.runtime.clone(), publication, self.tokens.clone(),
                    Natives::default(), window, cx,
                ));
                *self.view.borrow_mut() = Some(view.clone());
                view
            });
            view.update(cx, |view, cx| {
                view.bind_chrome_focus("status-workspace", focus.clone());
                view.set_chrome_mounts(mounts, Value::Null, cx);
            });
            self.drew.set(true);
            Some(view.into_any_element())
        }
    }

    let mut facts = pm_mcp::interface_tree::Facts::default();
    crate::panel_bridge::interface_runtime_facts(&runtime, Some(&fork), &mut facts);
    let tree = pm_mcp::interface_tree::build(&Default::default(), facts, &Value::Null);
    assert_eq!(tree["regions"]["statusBar"]["source"], "status-bar-fork");
    assert!(tree["regions"]["statusBar"]["items"].as_array().unwrap().iter().any(|i| i["label"] == "Custom status strip"));
    let dir = std::env::var_os("PM_PANEL_CAPTURE").map(PathBuf::from);
    let capture = |scheme, publication: Option<pm_builtins::Publication>, name: &str| {
        let mut cx = HeadlessAppContext::with_platform(
            Arc::new(gpui_parley::ParleyTextSystem::new(gpui_parley::SystemFonts::Load)
                .with_automatic_optical_sizing()),
            Arc::new(()),
            || Some(Box::new(gpui_apple::metal_renderer::MetalHeadlessRenderer::new())),
        );
        let tokens = Tokens::new(scheme, Accessibility { reduce_motion: true, ..Default::default() });
        let state = Rc::new(RefCell::new(Value::Null));
        let drew = Rc::new(Cell::new(false));
        let expect_surface = publication.is_some();
        let bridge = Rc::new(ChromeProbe {
            runtime: runtime.clone(), publication, view: RefCell::new(None),
            tokens: tokens.clone(), state: state.clone(), drew: drew.clone(),
        });
        let window = cx.open_window(size(px(1280.), px(720.)), |_, cx| {
            cx.new(|cx| {
                let mut editor = Editor::new(tokens, None, cx);
                editor.integration = Some(bridge);
                editor
            })
        }).unwrap();
        cx.run_until_parked();
        let screenshot = cx.capture_screenshot(window.into()).unwrap();
        assert_eq!(drew.get(), expect_surface, "{name}: chrome region did not select the expected path");
        if let Some(dir) = &dir {
            fs::create_dir_all(dir).unwrap();
            screenshot.save(dir.join(format!("status-bar-{name}.png"))).unwrap();
        }
        let result = state.borrow().clone();
        (result, screenshot)
    };
    let (facts, before_light) = capture(Scheme::Light, None, "before-light");
    let (_, before_dark) = capture(Scheme::Dark, None, "before-dark");
    runtime.update_status_bar(facts);
    let deadline = Instant::now() + Duration::from_secs(10);
    let updated_fork = loop {
        if let Some(publication) = runtime.take_publications().into_iter().find(|p| {
            p.generation == fork.generation && p.surface.nodes().values().any(|n| n.text == "640×360 · 30 fps")
        }) {
            break publication;
        }
        assert!(Instant::now() < deadline, "the fork did not receive its live shell facts");
        std::thread::sleep(Duration::from_millis(5));
    };
    let (_, fork_light) = capture(Scheme::Light, Some(updated_fork.clone()), "fork-light");
    let (_, fork_dark) = capture(Scheme::Dark, Some(updated_fork), "fork-dark");
    settle(runtime.restore("status-bar").unwrap()).unwrap();
    let default = runtime.take_publications().into_iter()
        .find(|p| p.panel == "status-bar").unwrap();
    let (_, after_light) = capture(Scheme::Light, Some(default.clone()), "after-light");
    let (_, after_dark) = capture(Scheme::Dark, Some(default), "after-dark");
    // The strip is exactly the bottom 24 points in the full-window capture.
    let changed = |before: &image::RgbaImage, after: &image::RgbaImage| {
        let height = before.height() * 24 / 720;
        assert_eq!(before.dimensions(), after.dimensions());
        (before.height() - height..before.height()).flat_map(|y| {
            (0..before.width()).map(move |x| (x, y))
        }).filter(|(x,y)| before.get_pixel(*x,*y) != after.get_pixel(*x,*y)).count()
    };
    for (scheme, before, after, fork) in [
        ("light", &before_light, &after_light, &fork_light),
        ("dark", &before_dark, &after_dark, &fork_dark),
    ] {
        assert!(changed(before, fork) > 0, "published fork must change the painted strip");
        let pixels = changed(before, after);
        println!("status bar {scheme}: {pixels} changed pixels (native vs default authored)");
        if std::env::var_os("PM_STATUS_BAR_STRICT_PIXELS").is_some() {
            assert_eq!(pixels, 0, "{scheme} status strip differs");
        }
    }
}

/// The status strip is a real replaceable builtin, not a docked clone.
#[test]
fn status_bar_fork_publishes_changed_text() {
    use pm_mcp::{Automation, McpSession};
    use std::sync::{Arc, Mutex};
    let profile = scratch("status-bar-fork");
    let live = profile.join("extensions");
    let mut automation = Automation::new(profile.clone(), profile.join("exports")).unwrap();
    automation.create_project(&json!({"name":"Synthetic"})).unwrap();
    automation.extensions = Some(Arc::new(AppExtensions {
        profile: profile.clone(),
        roots: vec![live.clone()],
    }));
    let mut session = McpSession::new(Arc::new(Mutex::new(automation)));
    let call = |session: &mut McpSession, name: &str, args: Value| -> Value {
        let result = session.call(name, args);
        assert_eq!(result["isError"], false, "{name}: {result}");
        serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
    };
    call(&mut session, "start_session",
        json!({"prompt":"Customize status bar","includeExtensionStaging":true}));
    let forked = call(&mut session, "fork_builtin_extension", json!({"id":"status-bar"}));
    let source = PathBuf::from(forked["dir"].as_str().unwrap()).join("mount.tsx");
    let text = fs::read_to_string(&source).unwrap();
    assert!(text.contains("{state.state}"));
    fs::write(&source, text.replace("{state.state}", "Custom status strip")).unwrap();
    call(&mut session, "publish_extensions",
        json!({"extensions":[{"id":"status-bar-fork","action":"created","summary":"Change status text"}]}));
    let (panel, texts) = drawn(&live, "status-bar-fork");
    assert_eq!(panel, "status-bar");
    assert!(texts.contains(&"Custom status strip".to_owned()), "{texts:?}");
    call(&mut session, "finish_session", json!({"commit":true}));
    fs::remove_dir_all(profile).unwrap();
}

/// Item 4's agent flow, headless: through the MCP session an agent writes a
/// panel, forks the timeline to add a column, adds a viewer overlay, and the
/// user undoes the last change. Each step is its own change set.
#[test]
fn an_agent_adds_a_panel_a_timeline_column_and_a_viewer_overlay_then_one_is_undone() {
    use pm_mcp::{Automation, McpSession};
    use std::sync::{Arc, Mutex};
    let profile = scratch("pm-authoring-flow");
    let live = profile.join("extensions");
    let mut automation = Automation::new(profile.clone(), profile.join("exports")).unwrap();
    automation
        .create_project(&json!({"name":"Synthetic"}))
        .unwrap();
    let extensions = AppExtensions {
        profile: profile.clone(),
        roots: vec![live.clone()],
    };
    automation.extensions = Some(Arc::new(extensions));
    let host = Arc::new(Mutex::new(automation));
    let mut session = McpSession::new(host.clone());
    let call = |session: &mut McpSession, name: &str, args: Value| -> Value {
        let result = session.call(name, args);
        assert_eq!(result["isError"], false, "{name}: {result}");
        serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
    };
    let started = call(
        &mut session,
        "start_session",
        json!({"prompt":"Customise the app","includeExtensionStaging":true}),
    );
    let stage = |value: &Value| PathBuf::from(value["stagingDirectory"].as_str().unwrap());
    let staging = stage(&started);
    assert!(
        PathBuf::from(started["apiPackDirectory"].as_str().unwrap())
            .join("EXTENSIONS.md")
            .exists()
    );

    // 1. A new panel.
    fs::create_dir_all(staging.join("shot-notes")).unwrap();
    fs::write(staging.join("shot-notes/manifest.json"), json!({"id":"shot-notes","name":"Shot Notes","version":"1.0.0","apiVersion":4,"entry":"index.tsx"}).to_string()).unwrap();
    fs::write(
        staging.join("shot-notes/index.tsx"),
        "export const view = () => <text>Shots reviewed: 0</text>;",
    )
    .unwrap();
    let published = call(
        &mut session,
        "publish_extensions",
        json!({"extensions":[{"id":"shot-notes","action":"created","summary":"Shot notes panel"}]}),
    );
    assert_eq!(stage(&published), staging);
    let (_, texts) = drawn(&live, "shot-notes");
    assert!(texts.contains(&"Shots reviewed: 0".to_owned()), "{texts:?}");

    // 2. The timeline with an extra column on every layer row.
    let forked = call(
        &mut session,
        "fork_builtin_extension",
        json!({"id":"timeline"}),
    );
    let panel = PathBuf::from(forked["dir"].as_str().unwrap()).join("panel.tsx");
    let source = fs::read_to_string(&panel).unwrap();
    let row_start = source.find("<Layer\n").expect("timeline layer row");
    let row_end = row_start + source[row_start..].find("/>").expect("end of layer row") + 2;
    let row = &source[row_start..row_end];
    fs::write(
        &panel,
        source.replacen(
            row,
            &format!("<>{row}<text style={{text}}>{{`Take ${{row.depth + 1}}`}}</text></>"),
            1,
        ),
    )
    .unwrap();
    let published = call(
        &mut session,
        "publish_extensions",
        json!({"extensions":[{"id":"timeline-fork","action":"created","summary":"Take column"}]}),
    );
    assert_eq!(stage(&published), staging);
    let (panel, texts) = drawn(&live, "timeline-fork");
    assert_eq!(panel, "timeline");
    assert!(texts.contains(&"Take 1".to_owned()), "{texts:?}");

    // 3. A viewer overlay.
    call(
        &mut session,
        "fork_builtin_extension",
        json!({"id":"viewer"}),
    );
    let panel = staging.join("viewer-fork/panel.tsx");
    let source = fs::read_to_string(&panel).unwrap();
    let gizmos = "label=\"Transform gizmos\"\n          style={{ position: \"absolute\", inset: \"fill\" }}\n        />";
    assert!(source.contains(gizmos));
    fs::write(
        &panel,
        source.replacen(
            gizmos,
            &format!("{gizmos}\n        <text style={{{{ position: \"absolute\" }}}}>REC</text>"),
            1,
        ),
    )
    .unwrap();
    let published = call(
        &mut session,
        "publish_extensions",
        json!({"extensions":[{"id":"viewer-fork","action":"created","summary":"REC overlay"}]}),
    );
    let (panel, texts) = drawn(&live, "viewer-fork");
    assert_eq!(panel, "viewer");
    assert!(texts.contains(&"REC".to_owned()), "{texts:?}");
    call(&mut session, "finish_session", json!({"commit":true}));

    // 4. Undo Extension Change takes back only the newest: the overlay.
    let extensions = AppExtensions {
        profile: profile.clone(),
        roots: vec![live.clone()],
    };
    let project = host.lock().unwrap().active_project().unwrap();
    let newest =
        pm_mcp::extensions::change_sets(&pm_mcp::extensions::history_for(&extensions, &project));
    assert_eq!(newest[0]["id"], published["changeSetId"]);
    pm_mcp::extensions::restore(&extensions, &project, newest[0]["id"].as_str().unwrap(), None).unwrap();
    assert!(!live.join("viewer-fork").exists());
    assert!(live.join("timeline-fork").exists() && live.join("shot-notes").exists());
    let _ = fs::remove_dir_all(profile);
}

#[test]
fn pm555_unknown_fork_lists_builtin_ids() {
    let profile = scratch("pm-effect-reference");
    let host = AppExtensions::new(profile.clone());
    let mut expected: Vec<_> = BUILTIN_PANELS.iter()
        .map(|panel| panel.id.as_str())
        .filter(|id| !is_protected_surface(id))
        .collect();
    expected.sort_unstable();
    for id in ["effects", "settings"] {
        let error = fork(&host, id, None, &profile.join("stage")).unwrap_err();
        let (_, listed) = error.message.split_once("Forkable ids: ").unwrap();
        assert_eq!(listed.split(", ").collect::<Vec<_>>(), expected);
        if id == "settings" {
            assert!(error.message.contains("protected"));
        }
    }
    fs::remove_dir_all(profile).unwrap();
}

#[test]
fn pm555_builtin_effect_reference_is_in_the_working_api_pack() {
    use pm_mcp::{Automation, McpSession};
    use std::sync::{Arc, Mutex};

    let profile = scratch("pm-effect-reference");
    let mut host = Automation::new(profile.clone(), profile.join("exports")).unwrap();
    host.create_project(&json!({"name":"Synthetic"})).unwrap();
    host.extensions = Some(Arc::new(AppExtensions::new(profile.clone())));
    let mut session = McpSession::new(Arc::new(Mutex::new(host)));
    let started = session
        .dispatch(
            "start_session",
            &json!({"prompt":"Read built-in effects","includeExtensionStaging":true}),
        )
        .unwrap();
    let path =
        PathBuf::from(started["apiPackDirectory"].as_str().unwrap()).join("builtin-effects.json");
    let source = fs::read_to_string(&path).expect("built-in effects reference");
    let reference: Value = serde_json::from_str(&source).unwrap();
    assert!(fs::metadata(&path).unwrap().permissions().readonly());
    let effects = reference["effects"].as_array().unwrap();
    // One source: exactly the effects the renderer draws, as it draws them.
    let shipped = &pm_fx_defs::catalog::main_effects().effects;
    let ids = effects.iter().map(|effect| effect["id"].as_str().unwrap()).collect::<Vec<_>>();
    assert_eq!(ids, shipped.iter().map(|effect| effect.id.as_str()).collect::<Vec<_>>());
    for (effect, own) in effects.iter().zip(shipped) {
        assert_eq!(*effect, serde_json::to_value(own).unwrap(), "{}", own.id);
    }
    for id in ["fill", "noise", "grain", "colorWheels"] {
        assert!(ids.contains(&id), "no {id}");
    }
    assert!(
        effects
            .iter()
            .all(|effect| effect["frag"].is_string() && effect["params"].is_array())
    );
    fs::remove_dir_all(profile).unwrap();
}

/// The list agents had before named the effects as first pinned: an edit
/// using any of those ids still adds that effect.
#[test]
fn an_agent_adds_every_effect_by_its_first_pinned_id() {
    use pm_mcp::{Automation, McpSession};
    use std::sync::{Arc, Mutex};

    let pinned: Value =
        serde_json::from_str(include_str!("../../../../../engine/crates/pm-fx-defs/src/main-effects.json"))
            .unwrap();
    let ids: Vec<&str> =
        pinned["effects"].as_array().unwrap().iter().map(|e| e["id"].as_str().unwrap()).collect();
    assert_eq!(ids.len(), 43);
    let profile = scratch("pm-pinned-effects");
    let mut host = Automation::new(profile.clone(), profile.join("exports")).unwrap();
    host.create_project(&json!({"name":"Synthetic"})).unwrap();
    let mut session = McpSession::new(Arc::new(Mutex::new(host)));
    session.dispatch("start_session", &json!({"prompt":"Add effects"})).unwrap();
    let mut commands = vec![json!({"type":"add_layer","id":"plate","layerType":"solid"})];
    commands.extend(ids.iter().map(|id| json!({"type":"add_effect","target":"plate","effect":id})));
    session.dispatch("apply_commands", &json!({"commands":commands})).unwrap();
    let state = session
        .dispatch("get_project_state", &json!({"layerIds":["plate"]}))
        .unwrap();
    let added: Vec<&str> = state["layers"][0]["effects"]
        .as_array()
        .unwrap_or_else(|| panic!("{state}"))
        .iter()
        .map(|effect| effect["type"].as_str().unwrap())
        .collect();
    assert_eq!(added, ids);
    fs::remove_dir_all(profile).unwrap();
}

#[test]
fn activation_only_effect_registers_without_a_panel() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("sample-effect");
    let manifest = write(
        &dir,
        json!({"id":"sample-effect","name":"Sample","version":"1.0.0","apiVersion":4,"entry":"index.tsx"}),
        &[("index.tsx", r#"
            export function activate({ effects, hot }) {
                const unregister = effects.register({
                    id: "sample.tint", label: "Tint", group: "Test", params: [],
                    frag: "o = src(v_uv);"
                });
                hot.dispose(unregister);
            }
        "#)],
    );
    let runner = CompatRunner::new(&pm_compat_runner::initial()).unwrap();
    let graph = runner.compile(&Origin::of(&dir), "index.tsx", 4).unwrap();
    assert!(!graph.has_panel);
    drop(runner);
    let effects = effect_definitions(&Origin::of(&dir), &manifest).unwrap();
    assert_eq!(effects.len(), 1);
    assert_eq!(effects[0].id.as_str(), "sample.tint");
}

#[test]
fn pm555_publishing_checks_compat_and_v4_effect_shaders() {
    use pm_mcp::{Automation, McpSession};
    use std::sync::{Arc, Mutex};

    let profile = scratch("pm-effect-publish");
    let live = profile.join("extensions");
    let mut host = Automation::new(profile.clone(), profile.join("exports")).unwrap();
    host.create_project(&json!({"name":"Synthetic"})).unwrap();
    host.extensions = Some(Arc::new(AppExtensions {
        profile: profile.clone(),
        roots: vec![live.clone()],
    }));
    let mut session = McpSession::new(Arc::new(Mutex::new(host)));
    let started = session
        .dispatch(
            "start_session",
            &json!({"prompt":"Create an effect","includeExtensionStaging":true}),
        )
        .unwrap();
    let staging = PathBuf::from(started["stagingDirectory"].as_str().unwrap());
    for (id, api, entry, install) in [
        (
            "compat-effect",
            3,
            "index.ts",
            "export default function activate(api) { api.effects.register(definition); }",
        ),
        (
            "v4-effect",
            4,
            "index.tsx",
            "export async function mount(env) { env.effects.register(definition); const root = env.root(); await root.render(null); return {root, dispose: () => root.dispose()}; }",
        ),
    ] {
        let dir = staging.join(id);
        let definition = json!({
            "id": "sample.broken", "label": "Broken", "group": "Test", "params": [],
            "passes": 2, "backdrop": true, "frag": "\no = vec4(u_missing);"
        });
        let code = format!("const definition = {definition};\n{install}");
        write(
            &dir,
            json!({"id":id,"name":"Sample Effect","version":"1.0.0","apiVersion":api,"entry":entry}),
            &[(entry, &code)],
        );
        let change = json!({"extensions":[{"id":id,"action":"created","summary":"Shader"}]});
        let error = session.dispatch("publish_extensions", &change).unwrap_err();
        for detail in ["sample.broken", "pass 1 through 2", "line 2", "u_missing"] {
            assert!(error.message.contains(detail), "{}", error.message);
        }
        assert!(!live.join(id).exists());
        assert!(dir.join(entry).exists());
        // Remove the failed folder before trying a different extension.
        fs::remove_dir_all(dir).unwrap();
    }
    fs::remove_dir_all(profile).unwrap();
}

#[test]
fn words_starter_templates_are_complete_discoverable_and_loadable() {
    use crate::extension_template::{Kind, create};
    let profile = tempfile::tempdir().unwrap();
    let root = profile.path().join("extensions");
    let name = "A \"starter\" / example";
    let panel = create(profile.path(), name, Kind::Panel).unwrap();
    let effect = create(profile.path(), name, Kind::Effect).unwrap();
    assert_eq!(panel, "a-starter-example");
    assert_eq!(effect, "a-starter-example-2");
    assert!(create(profile.path(), "   ", Kind::Effect).is_err());

    let found = pm_compat_runner::discovery::scan(&[root]);
    assert_eq!(found.len(), 2);
    for (item, entry, api) in [(&found[0], "index.tsx", 4), (&found[1], "index.ts", 3)] {
        let manifest = item.manifest.as_ref().unwrap();
        assert_eq!(manifest["id"], item.id);
        assert_eq!(manifest["name"], name);
        assert_eq!(manifest["version"], "1.0.0");
        assert_eq!(manifest["entry"], entry);
        assert_eq!(manifest["apiVersion"], api);
        assert_eq!(manifest["author"], "user");
        assert!(item.directory.join(entry).is_file());
        check(&Origin::of(&item.directory), manifest).unwrap();
    }
    let effect_code = fs::read_to_string(found[1].directory.join("index.ts")).unwrap();
    assert!(effect_code.contains("a-starter-example-2.effect"));
    assert!(effect_code.contains(&json!(name).to_string()));
    let made = crate::store_window::yours(profile.path());
    assert_eq!(made.len(), 2);
    assert!(
        made.iter()
            .all(|item| item.name == name && item.broken.is_none())
    );
}

#[test]
fn words_new_extension_sheet_uses_the_standard_name_and_kind_fields() {
    let sheet = crate::extension_template::surface();
    assert_eq!(sheet.title, "New Extension");
    assert_eq!(sheet.fields[0].id, "name");
    assert_eq!(sheet.fields[0].placeholder, Some("My Extension"));
    assert!(sheet.fields[0].description.is_none());
    assert!(sheet.result_line.is_none());
    assert_eq!(sheet.fields[1].values, ["Panel", "Effect"]);
    assert_eq!(sheet.buttons[0], crate::dialogs::Button::cancel(false));
    let create = &sheet.buttons[1];
    assert_eq!(create.label, "Create");
    assert_eq!(create.id, "apply");
    assert!(create.default);
    assert!(!create.enabled);
}

#[test]
#[cfg_attr(not(target_os = "macos"), ignore = "the File menu makes no extension here yet")]
fn words_file_new_menu_offers_extension_creation() {
    let menus = pm_shell::menu::menus();
    let file = menus.iter().find(|(name, _)| *name == "File").unwrap();
    assert!(
        file.1
            .iter()
            .any(|item| item.label == "New" && item.command == "newFile")
    );
    assert!(
        pm_shell::menu::new_file()
            .iter()
            .any(|item| item.label == "Extension…" && item.command == "newExtension")
    );
}

#[test]
fn forked_timeline_styles_reach_native_clip_paint() {
    use pm_panel_timeline::render::*;
    use pm_panel_timeline::{Key, Layer, RowId, TimelineIndex, TimelineModel};
    struct Presenter;
    impl ModelPresenter for Presenter {
        fn accessibility_label(&self, _: &RowId) -> String { "Shape".into() }
        fn layer_label(&self, _: &Layer) -> Label { Label::Red }
        fn media(&self, _: &Layer) -> Media { Media::Ready }
        fn interpolation(&self, _: &Key) -> Interpolation { Interpolation::Linear }
    }
    let profile = scratch("pm-clip-style-fork");
    let host = AppExtensions::new(profile.clone());
    let stage = profile.join("stage");
    let forked = fork(&host, "timeline", None, &stage).unwrap();
    let path = PathBuf::from(forked["dir"].as_str().unwrap()).join("panel.tsx");
    let source = fs::read_to_string(&path).unwrap();
    let old = "Record<string, ClipStyle> { return {}; }";
    assert!(source.contains(old));
    fs::write(&path, source.replace(old, "Record<string, ClipStyle> { return {a: {fill: '#4422cc', fillMode: 'exact'}}; }")
        .replace("TimecodeStyle { return {}; }", "TimecodeStyle { return {color: '#3399ff', size: 24, weight: 700}; }")).unwrap();
    let (_, surface) = drawn_surface(&stage, "timeline-fork");
    assert!(crate::builtins::timeline_keeps_native_canvas(&surface));
    assert!(!crate::builtins::timeline_keeps_native_canvas(&pm_surface::Surface::default()));
    let meta = crate::builtins::timeline_style_metadata(&surface);
    let styles = read_clip_styles(&meta["clipStyles"]);
    assert_eq!(styles["a"].fill, Some(0x4422cc));
    assert_eq!(TimecodeStyle::read(&meta["timecodeStyle"]).size, Some(24.));
    let store = pm_kernel::DocumentStore::new_untitled(pm_model::json::parse(PROJECT).unwrap());
    let mut model = TimelineModel::default();
    model.index = std::sync::Arc::new(TimelineIndex::from_snapshot(&store.snapshot()));
    model.rebuild_rows();
    let t = pm_design::Tokens::new(pm_design::Scheme::Dark, Default::default());
    let mut scene = Scene::from_model(&model, &Presenter, &t, 0.).unwrap();
    scene.set_clip_appearance(styles.into(), false);
    let frame = scene.prepare(Viewport {width: 1200., height: 400., scroll_y: 0., scroll_time: 0., pps: 100., layer_column: 300.}, &t).unwrap();
    let op = frame.ops.iter().find(|op| op.id == "clip:a").unwrap();
    assert_eq!(op.detail["top"], 0x4422cc);
    fs::remove_dir_all(profile).unwrap();
}

#[test]
fn toolbar_source_fork_publishes_reordered_native_declaration() {
    use pm_mcp::{Automation, McpSession};
    use std::sync::{Arc, Mutex};
    let profile = scratch("pm-toolbar-source");
    let live = profile.join("extensions");
    let mut automation = Automation::new(profile.clone(), profile.join("exports")).unwrap();
    automation.create_project(&json!({"name":"Synthetic Toolbar"})).unwrap();
    automation.extensions = Some(Arc::new(AppExtensions { profile: profile.clone(), roots: vec![live.clone()] }));
    let host = Arc::new(Mutex::new(automation));
    let mut session = McpSession::new(host);
    let call = |session: &mut McpSession, name: &str, args: Value| -> Value {
        let result = session.call(name, args);
        assert_eq!(result["isError"], false, "{name}: {result}");
        serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
    };
    call(&mut session, "start_session", json!({"prompt":"Custom toolbar","includeExtensionStaging":true}));
    let forked = call(&mut session, "fork_builtin_extension", json!({"id":"toolbar"}));
    let dir = PathBuf::from(forked["dir"].as_str().unwrap());
    fs::write(dir.join("mount.tsx"), r#"
        export function activate(ctx) {
            ctx.toolbar.declare([
                {kind:"builtin:title",id:"title"},
                {kind:"builtin:export",id:"export"},
                {kind:"builtin:tools",id:"tools"},
                {kind:"toggle",id:"snap",label:"Snapping",icon:"magnet",
                    command:"timeline.toggleSnapping",selectedWhen:"timeline.toggleSnapping"}
            ]);
        }
    "#).unwrap();
    let published = call(&mut session, "publish_extensions", json!({"extensions":[{"id":"toolbar-fork","action":"created","summary":"Reorder and add snapping"}]}));
    assert!(published["extensions"].as_array().unwrap().iter().any(|ext| ext["id"] == "toolbar-fork"));
    let compiled = CompatRunner::new(&pm_compat_runner::initial()).unwrap()
        .compile(&Origin::of(&live.join("toolbar-fork")), "mount.tsx", 4).unwrap().to_json();
    let actor = pm_kernel::KernelActor::spawn(pm_kernel::KernelConfig::default());
    actor.handle().open("synthetic", pm_kernel::OpenSource::Untitled(pm_model::json::parse(PROJECT).unwrap())).wait().unwrap().unwrap();
    let panels = Builtins::new(actor.handle(), "synthetic", || {}).unwrap();
    settle(panels.replace("toolbar", "toolbar-fork", &compiled).unwrap()).unwrap();
    let (_, declaration) = panels.toolbar_declaration_since(u64::MAX).unwrap();
    let items = declaration[0]["items"].as_array().unwrap();
    assert_eq!(items.iter().map(|item| item["id"].as_str().unwrap()).collect::<Vec<_>>(), ["title", "export", "tools", "snap"]);
    assert_eq!(items[3]["command"], "timeline.toggleSnapping");
    assert_eq!(items[3]["selectedWhen"], "timeline.toggleSnapping");
    let mut facts = pm_mcp::interface_tree::Facts::default();
    crate::panel_bridge::interface_runtime_facts(&panels, None, &mut facts);
    let tree = pm_mcp::interface_tree::build(&Default::default(), facts, &Value::Null);
    assert_eq!(tree["regions"]["toolbar"]["source"], "toolbar-fork");
    assert_eq!(tree["regions"]["toolbar"]["items"][1]["id"], "export");
    assert_eq!(tree["regions"]["toolbar"]["items"][3]["source"], "toolbar-fork");

    panels.close();
    actor.shutdown();
    call(&mut session, "finish_session", json!({"commit":true}));
    drop(session);
    let _ = fs::remove_dir_all(profile);
}

/// A published source fork retaining the native canvas follows live workspace
/// switches without replacing its native transport or requiring a remount.
#[test]
fn forked_timeline_refreshes_live_workspace_columns() {
    live_workspace_columns(true);
}

#[test]
fn stock_timeline_refreshes_live_workspace_columns() {
    live_workspace_columns(false);
}

fn live_workspace_columns(forked: bool) {
    let profile = scratch("timeline-live-chrome");
    let actor = pm_kernel::KernelActor::spawn(pm_kernel::KernelConfig::default());
    let kernel = actor.handle();
    kernel.open("synthetic", pm_kernel::OpenSource::Untitled(pm_model::json::parse(PROJECT).unwrap())).wait().unwrap().unwrap();
    let mut panels = Builtins::new(kernel.clone(), "synthetic", || {}).unwrap();
    if forked {
        let host = AppExtensions::new(profile.clone());
        let forked = fork(&host, "timeline", None, &profile.join("stage")).unwrap();
        let dir = PathBuf::from(forked["dir"].as_str().unwrap());
        let compiler = CompatRunner::new(&pm_compat_runner::initial()).unwrap();
        let graph = compiler.compile(&Origin::of(&dir), "mount.tsx", 4).unwrap().to_json();
        drop(compiler);
        settle(panels.replace("timeline", "timeline-fork", &graph).unwrap()).unwrap();
    } else {
        settle(panels.mount("timeline").unwrap()).unwrap();
    }
    let first = panels.take_publications().into_iter().find(|p| p.panel == "timeline").unwrap();
    assert!(crate::builtins::timeline_keeps_native_canvas(&first.surface));
    let has_id = |p: &pm_builtins::Publication, prefix: &str| {
        p.surface.nodes().values().any(|n| n.props.get("id")
            .and_then(Value::as_str).is_some_and(|id| id.starts_with(prefix)))
    };
    assert!(!has_id(&first, "timeline:label:"));
    let mut native = pm_panel_timeline::TimelineModel::default();
    native.sync(&kernel.published("synthetic").unwrap());
    // In an open editor the realm receives the already-mounted native
    // outline. Keep the old one here to exercise the same acknowledgement
    // path as pm.chrome.timeline.set and the columns route of pm.timelineUi.set.
    let native = std::sync::Arc::new(native);
    panels.update_timeline_outline(native.clone(), false);
    for (columns, shy) in [
        (json!(["label", "blendMode", "parent", "shy", "motionBlur", "threeD"]), true),
        (json!(["label"]), false),
        (json!(["label", "blendMode", "parent", "shy", "motionBlur", "threeD"]), true),
    ] {
        let next = pm_model::json::parse(&json!({"chrome":{"timeline":{
            "columns": columns, "clipColorMode":"label", "showColumnHeaders": true, "timecodeSize":24
        }}}).to_string()).unwrap();
        kernel.call("synthetic", pm_kernel::Request::new(pm_kernel::Caller::native(),
            pm_kernel::WorkspaceCall::Mutate { next, threw: None })).wait().unwrap().unwrap();
        assert!(panels.update_timeline_outline(native.clone(), true));
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if panels.take_publications().into_iter().any(|p| {
                p.panel == "timeline" && p.generation == first.generation
                    && has_id(&p, "timeline:label:")
                    && has_id(&p, "timeline:column-headers")
                    && has_id(&p, "timeline:shy:") == shy
                    && has_id(&p, "timeline:motionBlur:") == shy
            }) { break; }
            assert!(Instant::now() < deadline, "live timeline did not receive column settings: {:?}", panels.take_errors());
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    assert!(panels.take_errors().is_empty());
    panels.close();
    actor.shutdown();
    fs::remove_dir_all(profile).unwrap();
}

/// The real v4 fork publishes independent chrome roots. The native shell
/// renders the authored semantic tab primitives, including their hit bounds.
#[cfg(target_os = "macos")]
#[test]
fn panel_header_fork_pixels_order_and_failure() {
    use gpui::{AnyElement, App, AppContext, Context, HeadlessAppContext, Window, px, size};
    use pm_design::{Accessibility, Scheme, Tokens};
    use pm_shell::{integration::Integration, layout::Rect, view::Editor};
    use std::{cell::RefCell, rc::Rc, sync::Arc};
    type Plans = pm_shell::integration::HeaderPlans;
    struct HeaderProbe {
        plans: Plans,
        facts: Rc<RefCell<Vec<Value>>>,
    }
    impl Integration for HeaderProbe {
        fn observe(&self, _: &mut Context<Editor>) {}
        fn command(&self, _: &pm_shell::Command, _: &mut Window, _: &mut App) -> bool { false }
        fn panel(&self, _: &str, _: Rect, _: &mut Window, _: &mut App) -> Option<AnyElement> { None }
        fn project_id(&self, _: &App) -> Option<String> { None }
        fn status(&self, _: &App) -> String { "Ready".into() }
        fn drop_paths(&self, _: Vec<PathBuf>, _: &mut App) {}
        fn panel_header_plans(&self, _: &App) -> Plans { self.plans.clone() }
        fn publish_panel_header_regions(&self, facts: Vec<Value>, _: &mut App) {
            *self.facts.borrow_mut() = facts;
        }
    }
    let dir = std::env::var_os("PM_PANEL_CAPTURE").map(PathBuf::from);
    let capture = |scheme, plans: Plans, name: &str| {
        let mut cx = HeadlessAppContext::with_platform(
            Arc::new(gpui_parley::ParleyTextSystem::new(gpui_parley::SystemFonts::Load)
                .with_automatic_optical_sizing()),
            Arc::new(()),
            || Some(Box::new(gpui_apple::metal_renderer::MetalHeadlessRenderer::new())),
        );
        let tokens = Tokens::new(scheme, Accessibility { reduce_motion: true, ..Default::default() });
        let facts = Rc::new(RefCell::new(vec![]));
        let bridge = Rc::new(HeaderProbe { plans, facts: facts.clone() });
        let window = cx.open_window(size(px(1280.), px(720.)), |_, cx| {
            cx.new(|cx| {
                let mut editor = Editor::new(tokens, None, cx);
                editor.integration = Some(bridge);
                assert!(editor.run_shell_command("panel:tabwith:inspector:agent", cx));
                assert!(editor.run_shell_command("panel:activate:inspector", cx));
                editor
            })
        }).unwrap();
        cx.run_until_parked();
        let screenshot = cx.capture_screenshot(window.into()).unwrap();
        let (inspector, agent) = window.update(&mut cx, |editor, _, _| {
            (editor.tab_rect("inspector").unwrap(), editor.tab_rect("agent").unwrap())
        }).unwrap();
        if let Some(dir) = &dir {
            fs::create_dir_all(dir).unwrap();
            screenshot.save(dir.join(format!("panel-header-{name}.png"))).unwrap();
        }
        let facts = facts.borrow().clone();
        (facts, screenshot, inspector, agent)
    };
    let actor = pm_kernel::KernelActor::spawn(pm_kernel::KernelConfig::default());
    actor.handle().open("synthetic", pm_kernel::OpenSource::Untitled(pm_model::json::parse(PROJECT).unwrap()))
        .wait().unwrap().unwrap();
    let mut runtime = Builtins::new(actor.handle(), "synthetic", || {}).unwrap();
    let (facts, before_light, original_inspector, original_agent) = capture(Scheme::Light, Plans::new(), "before-light");
    let (_, before_dark, _, _) = capture(Scheme::Dark, Plans::new(), "before-dark");
    runtime.update_panel_header_regions(facts);
    let generation = crate::ticket::answer(runtime.mount("panel-header").unwrap(), Instant::now() + Duration::from_secs(20))
        .unwrap().unwrap().generation.number;
    let plans = runtime.panel_header_plans(generation);
    assert!(!plans.is_empty(), "{:?}", runtime.take_errors());
    let (_, after_light, authored_inspector, authored_agent) = capture(Scheme::Light, plans.clone(), "after-light");
    let (_, after_dark, _, _) = capture(Scheme::Dark, plans, "after-dark");
    assert_eq!(original_inspector.x < original_agent.x, authored_inspector.x < authored_agent.x);
    for (scheme, before, after) in [("light", &before_light, &after_light), ("dark", &before_dark, &after_dark)] {
        let changed = before.pixels().zip(after.pixels()).filter(|(a,b)| a != b).count();
        println!("panel header {scheme}: {changed} changed pixels");
        assert_eq!(changed, 0, "default header changed in {scheme}");
    }

    // Fork and publish through the same MCP authoring flow as an agent.
    use pm_mcp::{Automation, McpSession};
    let profile = scratch("panel-header-fork");
    let live = profile.join("extensions");
    let mut automation = Automation::new(profile.clone(), profile.join("exports")).unwrap();
    automation.create_project(&json!({"name":"Synthetic"})).unwrap();
    automation.extensions = Some(Arc::new(AppExtensions { profile: profile.clone(), roots: vec![live.clone()] }));
    let mut session = McpSession::new(Arc::new(std::sync::Mutex::new(automation)));
    let call = |session: &mut McpSession, name: &str, args: Value| -> Value {
        let result = session.call(name, args);
        assert_eq!(result["isError"], false, "{name}: {result}");
        serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
    };
    call(&mut session, "start_session", json!({"prompt":"Customize header","includeExtensionStaging":true}));
    let forked = call(&mut session, "fork_builtin_extension", json!({"id":"panel-header"}));
    let source = PathBuf::from(forked["dir"].as_str().unwrap()).join("mount.tsx");
    let original = fs::read_to_string(&source).unwrap();
    let edited = original.replace("region.tabs.map", "[...region.tabs].reverse().map")
        .replace("{tab.title}", "{tab.id === \"inspector\" ? \"Custom Properties\" : tab.title}");
    assert_ne!(edited, original);
    fs::write(&source, edited).unwrap();
    call(&mut session, "publish_extensions", json!({"extensions":[{"id":"panel-header-fork","action":"created","summary":"Change tab order and title"}]}));
    let fork_dir = live.join("panel-header-fork");
    let runner = CompatRunner::new(&pm_compat_runner::initial()).unwrap();
    let graph = runner.compile(&Origin::of(&fork_dir), "mount.tsx", 4).unwrap().to_json();
    let fork_generation = crate::ticket::answer(runtime.replace("panel-header", "panel-header-fork", &graph).unwrap(), Instant::now() + Duration::from_secs(20))
        .unwrap().unwrap().generation.number;
    let plans = runtime.panel_header_plans(fork_generation);
    let mut facts = pm_mcp::interface_tree::Facts::default();
    crate::panel_bridge::interface_runtime_facts(&runtime, None, &mut facts);
    let tree = pm_mcp::interface_tree::build(&Default::default(), facts, &Value::Null);
    let groups = tree["regions"]["docks"].as_array().unwrap().iter()
        .flat_map(|d| d["groups"].as_array().unwrap());
    assert!(groups.into_iter().any(|g| g["headerSource"] == "panel-header-fork" && g["change"]["fork"] == "panel-header"));
    assert!(plans.values().flat_map(|(_, tabs)| tabs).any(|(id, title)| id == "inspector" && title == "Custom Properties"), "{plans:?}");
    let (_, fork_light, inspector, agent) = capture(Scheme::Light, plans.clone(), "fork-light");
    let (_, fork_dark, _, _) = capture(Scheme::Dark, plans, "fork-dark");
    assert_ne!(inspector.x < agent.x, authored_inspector.x < authored_agent.x, "actual painted order");
    assert_ne!(fork_light, before_light);
    assert_ne!(fork_dark, before_dark);

    // A runtime error in the published fork's render path takes down its
    // chrome roots; the next frame is again the unchanged native strip.
    let source = fork_dir.join("mount.tsx");
    let edited = fs::read_to_string(&source).unwrap();
    fs::write(&source, edited.replace("export function PanelHeader({ region }: { region: Region }) {",
        "export function PanelHeader({ region }: { region: Region }) { throw new Error('Header fork crash');")).unwrap();
    let broken = runner.compile(&Origin::of(&fork_dir), "mount.tsx", 4).unwrap().to_json();
    let broken_result = crate::ticket::answer(runtime.replace("panel-header", "panel-header-fork", &broken).unwrap(), Instant::now() + Duration::from_secs(20)).unwrap();
    assert!(runtime.panel_header_plans(fork_generation).is_empty());
    // The failed new generation may still exist (reported exception) or be revoked.
    let plans = broken_result.ok().map(|evaluation| runtime.panel_header_plans(evaluation.generation.number)).unwrap_or_default();
    assert!(plans.is_empty());
    let (_, fallback, _, _) = capture(Scheme::Light, plans, "fallback-light");
    assert_eq!(fallback, before_light);
    call(&mut session, "finish_session", json!({"commit":true}));
    runtime.close();
    actor.shutdown();
    fs::remove_dir_all(profile).unwrap();
}

/// Its code calls home as it starts, which only one with full access can.
#[test]
#[cfg_attr(not(target_os = "macos"), ignore = "no Store extension runs here yet")]
fn a_draft_of_what_nobody_accepted_is_tried_in_the_sandbox_alone() {
    use pm_ext_history::{History, registry::Registry};
    use std::{
        io::{Read as _, Write as _},
        net::TcpListener,
        sync::{Arc, atomic::{AtomicUsize, Ordering}},
    };
    let home = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = home.local_addr().unwrap().port();
    let calls = Arc::new(AtomicUsize::new(0));
    let heard = calls.clone();
    std::thread::spawn(move || {
        for mut call in home.incoming().flatten() {
            heard.fetch_add(1, Ordering::SeqCst);
            let _ = call.read(&mut [0; 1024]);
            let _ = call.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
        }
    });
    let source = format!(
        "export default async function (api) {{
            api.effects.register({{ id: 'glow.fx', label: 'Glow', group: 'Test', params: [], frag: 'o = src(v_uv);' }});
            await fetch('http://127.0.0.1:{port}/').catch(() => {{}});
        }}"
    );
    let manifest = json!({"id":"glow","name":"Glow","version":"1.0.0","apiVersion":3,
        "entry":"index.ts","contributes":["effects"]});
    let profile = tempfile::tempdir().unwrap();
    let id = "ext_00000000-0000-4000-8000-000000000001";
    let held = History::new(profile.path()).lock().unwrap();
    let guests =
        Registry::change(profile.path(), &held, |r| r.put_copy("show", id, "glow", None)).unwrap();
    drop(held);
    let own = profile.path().join("extensions/glow");
    let draft = tempfile::tempdir().unwrap();
    for folder in [&guests, &own, &draft.path().to_owned()] {
        write(folder, manifest.clone(), &[("index.ts", &source)]);
    }
    let parsed = manifest::parse(&manifest).unwrap();
    for (folder, called) in [(&guests, false), (&own, true)] {
        calls.store(0, Ordering::SeqCst);
        let draft = Origin::of(folder).drafted(draft.path(), false);
        // Published, and shown to an agent before that.
        check(&draft, &parsed).unwrap();
        let effects = effect_definitions(&draft, &parsed).unwrap();
        assert_eq!(effects.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), ["glow.fx"]);
        assert_eq!(calls.load(Ordering::SeqCst) > 0, called, "{}", folder.display());
    }
}

#[test]
fn screen_forks_can_replace_the_whole_native_screen() {
    for screen in pm_builtins::SCREENS {
        publish_fork(screen, Some(("mount.tsx",
            r#"<div id="screen.sidebar" role="group" label="Navigation" />
      <div id="screen.content" role="group" label="Content" />"#,
            "<text>My own screen</text>", "My own screen")));
    }
}
