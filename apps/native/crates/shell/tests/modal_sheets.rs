//! PM-424: whatever the app shows over a project as a modal, nothing under it
//! can be edited. Every such surface is a sheet on the editor's window, of
//! one of three kinds: a GPUI dialog (Export), an AppKit form sheet
//! (Composition Settings, New Project, the keyframe and caption forms) or an
//! alert (Recovery, every confirmation). With each kind up, the menu bar
//! offers only what acts on the app, never on the project, and ⌘Z typed in
//! the sheet undoes nothing. (Clicks under a sheet are AppKit's to refuse;
//! drops are refused by the GPUI view, `covered_by_sheet`.)
//! Separate process: AppKit owns one application and requires the main thread.
#[cfg(target_os = "macos")]
fn main() {
    use gpui::{
        AnyElement, App, AppContext as _, Bounds, Context, IntoElement, Render, Window,
        WindowBounds, WindowKind, WindowOptions, div, point, px, size,
    };
    use objc2::{MainThreadMarker, MainThreadOnly, msg_send, rc::Retained, sel};
    use objc2_app_kit::{
        NSAlert, NSApplication, NSBackingStoreType, NSEvent, NSEventModifierFlags, NSEventType,
        NSWindow, NSWindowStyleMask,
    };
    use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};
    use pm_shell::{Command, ExportActivity, Host, integration::Integration, layout::Rect};
    use std::{cell::RefCell, collections::BTreeSet, rc::Rc, time::Duration};

    struct Probe(Rc<RefCell<Vec<String>>>);
    impl Integration for Probe {
        fn observe(&self, _: &mut Context<pm_shell::view::Editor>) {}
        fn command(&self, command: &Command, _: &mut Window, _: &mut App) -> bool {
            self.0.borrow_mut().push(command.name.clone());
            true
        }
        fn panel(&self, _: &str, _: Rect, _: &mut Window, _: &mut App) -> Option<AnyElement> {
            None
        }
        fn project_id(&self, _: &App) -> Option<String> {
            None
        }
        fn status(&self, _: &App) -> String {
            String::new()
        }
        fn drop_paths(&self, _: Vec<std::path::PathBuf>, _: &mut App) {}
    }
    struct Empty;
    impl Render for Empty {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }
    fn export_toolbar(host: &mut Host) {
        let toolbar = host.window.toolbar().unwrap();
        let item = toolbar.items().iter().find(|item| item.itemIdentifier().to_string() == "export").unwrap();
        let idle_image = item.image().unwrap();
        let action = item.action();
        assert_eq!(action, Some(sel!(act:)));
        assert_eq!(item.style(), objc2_app_kit::NSToolbarItemStyle::Prominent);

        let preparing = ExportActivity { percent: None, count: 1, sends: false };
        host.set_export_progress(Some(preparing));
        assert_eq!(item.title().to_string(), "Exporting…");
        let ring = item.image().unwrap();
        assert!(ring.isTemplate());
        assert_eq!(ring.size(), NSSize::new(16., 16.));

        let rendering = ExportActivity { percent: Some(42), ..preparing };
        host.set_export_progress(Some(rendering));
        let progress_image = item.image().unwrap();
        assert_ne!(Retained::as_ptr(&ring), Retained::as_ptr(&progress_image));
        assert_eq!(item.title().to_string(), "Exporting 42%");
        assert_eq!(item.toolTip().unwrap().to_string(), "Exporting · 42% — Click to view Export");

        let original = host.tokens.clone();
        let scheme = match original.scheme {
            pm_design::Scheme::Dark => pm_design::Scheme::Light,
            _ => pm_design::Scheme::Dark,
        };
        let mut tokens = pm_design::Tokens::new(scheme, original.accessibility);
        tokens.colors.accent = 0xFF6633;
        let accent = pm_shell::appkit::native_color(tokens.colors.accent);
        host.update_tokens(tokens);
        assert_eq!(item.backgroundTintColor().unwrap(), accent);
        host.set_extension_toolbar_mods(&[]);
        host.set_export_progress(Some(rendering));
        assert_eq!(Retained::as_ptr(&item.image().unwrap()), Retained::as_ptr(&progress_image));
        assert_eq!(item.title().to_string(), "Exporting 42%");
        assert_eq!(item.action(), action);

        host.set_export_progress(None);
        assert_eq!(item.title().to_string(), "Export");
        assert_eq!(item.toolTip().unwrap().to_string(), "Export");
        assert_eq!(Retained::as_ptr(&item.image().unwrap()), Retained::as_ptr(&idle_image));
        host.update_tokens(original);
    }
    /// `toolbar.modify("tools", { segments })` shows any of the eight tools
    /// in its order, Select and Shape keeping their menus and the active
    /// tool staying lit; clearing it brings back the stock five.
    fn tool_segments(host: &mut Host) {
        let toolbar = host.window.toolbar().unwrap();
        let control = || {
            let item = toolbar.items().iter().find(|i| i.itemIdentifier().to_string() == "tools").unwrap();
            item.view().unwrap().downcast::<objc2_app_kit::NSSegmentedControl>().unwrap()
        };
        let tags = |c: &objc2_app_kit::NSSegmentedControl| -> Vec<isize> {
            (0..c.segmentCount()).map(|i| c.tagForSegment(i)).collect()
        };
        let menus = |c: &objc2_app_kit::NSSegmentedControl| -> Vec<bool> {
            (0..c.segmentCount()).map(|i| c.menuForSegment(i).is_some()).collect()
        };
        let stock = control();
        assert_eq!(tags(&stock), [0, 1, 2, 3, 4]);
        assert_eq!(menus(&stock), [true, false, true, false, false]);
        let stock_width = stock.frame().size.width;
        let order = ["toolHand", "toolSelect", "toolZoom", "toolRotate", "toolShape", "toolPen", "toolText", "toolAnchor"];
        host.set_extension_toolbar_mods(&[pm_shell::ExtensionToolbarMod {
            target: "tools".into(),
            segments: Some(order.iter().map(|t| t.to_string()).collect()),
            ..Default::default()
        }]);
        let custom = control();
        assert_eq!(tags(&custom), [5, 0, 6, 7, 2, 3, 4, 1]);
        assert_eq!(menus(&custom), [false, true, false, false, true, false, false, false]);
        assert_eq!(custom.toolTipForSegment(2).unwrap().to_string(), "Zoom (Z)");
        assert!(custom.frame().size.width > stock_width);
        host.select_tool("toolZoom");
        assert_eq!(custom.selectedSegment(), 2);
        host.select_tool("toolAnchor");
        assert_eq!(custom.selectedSegment(), 7);
        host.set_extension_toolbar_mods(&[]);
        let back = control();
        assert_eq!(tags(&back), [0, 1, 2, 3, 4]);
        assert_eq!(menus(&back), [true, false, true, false, false]);
        assert_eq!(back.selectedSegment(), 1, "Anchor stays lit");
        assert_eq!(back.frame().size.width, stock_width);
        host.select_tool("toolSelect");
    }
    /// Home takes Panels out of the toolbar (a hidden member still sized the
    /// Liquid Glass group it shares with Settings, so Settings sat off-centre
    /// in a wider pill); the editor puts the same item back before Settings.
    fn home_toolbar(host: &mut Host) {
        let toolbar = host.window.toolbar().unwrap();
        let ids = || -> Vec<String> {
            toolbar
                .items()
                .iter()
                .map(|item| item.itemIdentifier().to_string())
                .collect()
        };
        let panels = || {
            toolbar
                .items()
                .iter()
                .find(|item| item.itemIdentifier().to_string() == "panelLibrary")
        };
        let editor = ids();
        assert!(
            editor.ends_with(&["panelLibrary".into(), "settings".into()]),
            "{editor:?}"
        );
        let item = panels().unwrap();
        host.set_home(true);
        let home = ids();
        assert!(panels().is_none(), "{home:?}");
        assert_eq!(home.last().map(String::as_str), Some("settings"));
        host.set_home(false);
        assert_eq!(ids(), editor);
        let back = panels().unwrap();
        assert_eq!(Retained::as_ptr(&back), Retained::as_ptr(&item));
        assert!(!back.isHidden());
        // An extension that hides Panels takes it out in the editor too.
        let hide = pm_shell::ExtensionToolbarMod {
            target: "panelLibrary".into(),
            hidden: Some(true),
            ..Default::default()
        };
        host.set_extension_toolbar_mods(&[hide]);
        assert!(panels().is_none());
        host.set_extension_toolbar_mods(&[]);
        assert_eq!(ids(), editor);
    }
    fn home_project_controls(host: &mut Host) {
        use objc2_app_kit::{NSAccessibility, NSButton, NSView};
        fn button(view: &NSView, id: &str) -> Option<Retained<NSButton>> {
            for child in view.subviews().to_vec() {
                if let Some(b) = child.downcast_ref::<NSButton>()
                    && NSAccessibility::accessibilityIdentifier(b)
                        .is_some_and(|value| value.to_string() == id)
                {
                    return child.downcast().ok();
                }
                if let Some(found) = button(&child, id) {
                    return Some(found);
                }
            }
            None
        }
        let strip = host.window.toolbar().unwrap().items().iter()
            .find(|i| i.itemIdentifier().to_string() == "title").unwrap().view().unwrap();
        let back = || button(&strip, "shell.toolbar.backToProject");
        let close = || button(&strip, "shell.toolbar.closeProject");
        let original = pm_shell::tabs_mode();
        for tabs in [false, true] {
            pm_shell::set_tabs_mode(tabs);
            host.set_document_metadata("Solstice", "", true, None);
            assert!(back().is_none() && close().is_none());
            host.set_home(true);
            let b = back().unwrap();
            let c = close().unwrap();
            assert_eq!(NSAccessibility::accessibilityLabel(&*b).unwrap().to_string(), "Back to Solstice");
            assert!(b.title().to_string().contains("Esc"));
            assert!(b.frame().size.width < c.frame().origin.x);
            assert!(c.toolTip().unwrap().to_string().contains("Solstice"));
            assert!(button(&strip, "shell.toolbar.tab").is_none());
            let root = unsafe { host.window.contentView().unwrap().superview() }.unwrap();
            root.layoutSubtreeIfNeeded();
            for control in [&b, &c] {
                let size = control.bounds().size;
                let center = NSPoint::new(size.width / 2., size.height / 2.);
                let point = control.convertPoint_toView(center, None);
                let hit = root.hitTest(point).expect("button is visible");
                assert_eq!(hit.downcast_ref::<NSButton>(), Some(&**control));
            }
            unsafe {
                b.performClick(None);
                c.performClick(None);
            }
            let mut hidden = pm_shell::ToolbarOverride::default();
            hidden.apply_patch(&serde_json::json!({"home": {"visible": false}})).unwrap();
            host.apply_toolbar_override(&hidden);
            assert!(back().is_none() && close().is_none());
            host.apply_toolbar_override(&pm_shell::ToolbarOverride::default());
            assert!(back().is_some() && close().is_some());
            host.set_pages(vec![("settings".into(), "Settings".into())], Some(0));
            assert!(back().is_none() && close().is_none());
            host.set_pages(vec![], None);
            host.set_document_metadata(&"Long name ".repeat(30), "", false, None);
            let limit = pm_design::tab::MAX + host.tokens.metrics.control;
            assert!(back().unwrap().frame().size.width <= f64::from(limit));
            host.set_document_metadata("Untitled", "", false, None);
            assert!(back().unwrap().title().to_string().contains("Untitled"));
            // Close while already browsing, then open a project named Home.
            host.set_home_title();
            assert!(back().is_none() && close().is_none());
            host.set_document_metadata("Home", "", false, None);
            assert!(back().is_some() && close().is_some());
            host.set_home(false);
            assert!(back().is_none() && close().is_none());
        }
        pm_shell::set_tabs_mode(original);
        host.set_document_metadata("Untitled", "", false, None);
    }
    /// The commands the menu bar offers now: every row the shell answers for
    /// (its tag is the row's place in `menu::menus`, separators counted).
    fn offered() -> BTreeSet<String> {
        let rows: Vec<String> = pm_shell::menu::menus()
            .into_iter()
            .flat_map(|(_, items)| items)
            .map(|i| i.command)
            .collect();
        let mtm = MainThreadMarker::new().unwrap();
        let bar = NSApplication::sharedApplication(mtm).mainMenu().unwrap();
        let mut on = BTreeSet::new();
        for top in bar.itemArray() {
            let Some(menu) = top.submenu() else { continue };
            for item in menu.itemArray() {
                if item.action() != Some(sel!(act:)) || item.representedObject().is_some() {
                    continue;
                }
                let Some(target) = item.target() else {
                    continue;
                };
                let enabled: bool = unsafe { msg_send![&*target, validateMenuItem: &*item] };
                if enabled && let Some(command) = rows.get(item.tag() as usize) {
                    on.insert(command.clone());
                }
            }
        }
        on
    }
    /// ⌘Z typed where the person's keys go while the sheet is up.
    fn command_z(sheet: &NSWindow) {
        let mtm = MainThreadMarker::new().unwrap();
        for kind in [NSEventType::KeyDown, NSEventType::KeyUp] {
            let event = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
                    kind,
                    NSPoint::new(0., 0.),
                    NSEventModifierFlags::Command,
                    0.,
                    sheet.windowNumber(),
                    None,
                    &NSString::from_str("z"),
                    &NSString::from_str("z"),
                    false,
                    6,
                )
            .unwrap();
            NSApplication::sharedApplication(mtm).postEvent_atStart(&event, false);
        }
    }

    let scratch = std::env::temp_dir().join(format!(
        "pm-modal-sheets-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&scratch).unwrap();
    // No restored user windows and no writes to the person's shell session.
    unsafe {
        std::env::set_var("PM_NATIVE_SHELL_STATE", scratch.join("session.json"));
    }
    let tabs_mode = pm_shell::tabs_mode();
    pm_shell::set_tabs_mode(false);
    let (_, file) = pm_shell::menu::menus()
        .into_iter()
        .find(|(title, _)| *title == "File")
        .unwrap();
    // Separate Windows names Command-W Close Project; it is still closeTab (w83 P1-3).
    assert!(file.iter().any(|item| item.label == "Close Project" && item.command == "closeTab"));
    assert!(file.iter().any(|item| item.label == "Close Window" && item.command == "closeWindow"));
    pm_shell::set_tabs_mode(tabs_mode);

    let heard = Rc::new(RefCell::new(Vec::<String>::new()));
    let started = Rc::new(std::cell::Cell::new(false));
    let factory = Rc::new(
        move |host: Rc<RefCell<Host>>, window: &mut Window, cx: &mut App| -> Rc<dyn Integration> {
            let probe = Rc::new(Probe(heard.clone()));
            if started.replace(true) {
                return probe;
            }
            let editor: Retained<NSWindow> = host.borrow().window.clone();
            let handle = window.window_handle();
            let heard = heard.clone();
            cx.spawn(async move |cx| {
                let wait = |ms| cx.background_executor().timer(Duration::from_millis(ms));
                wait(800).await;
                export_toolbar(&mut host.borrow_mut());
                home_toolbar(&mut host.borrow_mut());
                home_project_controls(&mut host.borrow_mut());
                wait(200).await;
                let actions: Vec<_> = heard.borrow().iter()
                    .filter(|name| matches!(name.as_str(), "leaveHome" | "closeProject" | "closeTab"))
                    .cloned().collect();
                assert_eq!(actions, ["leaveHome", "closeProject", "leaveHome", "closeProject"]);
                tool_segments(&mut host.borrow_mut());
                // Nothing over the editor: the project's commands are offered
                // (else the checks below would prove nothing).
                let open = offered();
                for command in ["contextUndo", "delete", "save", "import"] {
                    assert!(open.contains(command), "{command} is offered with no sheet up");
                }
                // And ⌘Z typed in the editor reaches the project.
                command_z(&editor);
                wait(400).await;
                assert!(
                    heard.borrow().iter().any(|c| c.contains("ndo")),
                    "⌘Z in the editor reaches the project ({:?})",
                    heard.borrow()
                );
                let mtm = MainThreadMarker::new().unwrap();
                let held = |surface: &str, sheet: &NSWindow| {
                    assert!(
                        editor.attachedSheet().is_some(),
                        "{surface} is a sheet on the editor"
                    );
                    let open = offered();
                    let stray: Vec<_> = open
                        .iter()
                        .filter(|c| !pm_shell::menu::BESIDE_SHEET.contains(&c.as_str()))
                        .collect();
                    assert!(
                        stray.is_empty(),
                        "{surface}: the menu bar still offers {stray:?} for the project under it"
                    );
                    heard.borrow_mut().clear();
                    command_z(sheet);
                };
                let nothing_heard = |surface: &str| {
                    let heard = heard.borrow();
                    assert!(
                        !heard.iter().any(|c| c.contains("ndo") || c == "undo"),
                        "{surface}: ⌘Z in the sheet reached the project ({heard:?})"
                    );
                };
                // Export: a GPUI dialog on the editor.
                let dialog = cx
                    .update(|cx| {
                        let mut options = WindowOptions::new().kind(WindowKind::Dialog);
                        options.parent = Some(handle);
                        options.titlebar = None;
                        options.is_resizable = false;
                        options.is_minimizable = false;
                        options.is_movable = false;
                        options.window_bounds = Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.), px(0.)),
                            size(px(600.), px(260.)),
                        )));
                        cx.open_window(options, |_, cx| cx.new(|_| Empty))
                    })
                    .unwrap();
                wait(400).await;
                let sheet = editor.attachedSheet().expect("the Export dialog is a sheet");
                let width = sheet.contentView().unwrap().bounds().size.width;
                assert!((width - 600.).abs() < 1., "sheet content width: {width}");
                assert!(
                    !sheet.styleMask().intersects(
                        NSWindowStyleMask::Resizable | NSWindowStyleMask::Miniaturizable
                    ),
                    "the attached sheet has fixed chrome"
                );
                let midpoint = |rect: NSRect| rect.origin.x + rect.size.width / 2.;
                assert!(
                    (midpoint(sheet.frame()) - midpoint(editor.frame())).abs() < 2.,
                    "AppKit centers the sheet on its editor"
                );
                held("Export", &sheet);
                wait(400).await;
                nothing_heard("Export");
                cx.update(|cx| dialog.update(cx, |_, w, _| w.remove_window()).unwrap());
                wait(400).await;
                assert!(editor.attachedSheet().is_none(), "closing the dialog ends the sheet");
                // Composition Settings and the other forms: an AppKit sheet.
                let form = unsafe {
                    NSWindow::initWithContentRect_styleMask_backing_defer(
                        NSWindow::alloc(mtm),
                        NSRect::new(NSPoint::new(0., 0.), NSSize::new(420., 260.)),
                        NSWindowStyleMask::Titled,
                        NSBackingStoreType::Buffered,
                        false,
                    )
                };
                unsafe { form.setReleasedWhenClosed(false) };
                let (on, shown) = (editor.clone(), form.clone());
                gpui_macos::child_window::sheet(
                    &editor,
                    &form,
                    move || on.beginSheet_completionHandler(&shown, None),
                    || {},
                );
                wait(400).await;
                held("Composition Settings", &form);
                wait(400).await;
                nothing_heard("Composition Settings");
                editor.endSheet(&form);
                wait(400).await;
                // Recovery and every confirmation: an alert sheet.
                let alert = NSAlert::new(mtm);
                alert.setMessageText(&NSString::from_str("Recover the unsaved changes?"));
                alert.beginSheetModalForWindow_completionHandler(&editor, None);
                wait(400).await;
                let sheet = editor.attachedSheet().expect("the alert is a sheet");
                held("Recovery", &sheet);
                wait(400).await;
                nothing_heard("Recovery");
                editor.endSheet(&sheet);
                wait(300).await;
                // Closing the last editor leaves the app running. Its Dock reopen
                // event opens another editor through the AppKit delegate.
                cx.update(|cx| handle.update(cx, |_, window, _| window.remove_window()).unwrap());
                wait(400).await;
                assert!(cx.update(|cx| cx.windows().is_empty()));
                let app = NSApplication::sharedApplication(mtm);
                let delegate = app.delegate().unwrap();
                let handled: bool = unsafe {
                    msg_send![&*delegate, applicationShouldHandleReopen: &*app, hasVisibleWindows: false]
                };
                assert!(handled);
                wait(400).await;
                let reopened = cx.update(|cx| cx.windows());
                assert_eq!(reopened.len(), 1);
                assert!(reopened[0].downcast::<pm_shell::view::Editor>().is_some());
                assert_ne!(reopened[0], handle);
                println!(
                    "modal_sheets: sheets hold project commands and Dock reopen opens an editor"
                );
                std::process::exit(0);
            })
            .detach();
            probe
        },
    );
    pm_shell::run_integrated(metal::Device::system_default().expect("Metal"), factory).unwrap();
}
#[cfg(not(target_os = "macos"))]
fn main() {}
