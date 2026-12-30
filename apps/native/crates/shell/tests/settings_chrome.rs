//! Settings' sidebar is the system's own material, blended with what is
//! behind the window: nothing opaque may sit between it and the window. GPUI
//! makes its windows opaque with an opaque background; framed as Settings,
//! the window is clear and only the detail carries the page's ground (the
//! acceptance run found the sidebar opaque). Runs on the main thread with
//! activation prohibited; the window is never ordered in.
#[cfg(target_os = "macos")]
fn main() {
    use objc2::{MainThreadMarker, MainThreadOnly};
    use objc2_app_kit::{
        NSAppearance, NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSApplication,
        NSApplicationActivationPolicy, NSBackingStoreType, NSBox, NSColorSpace,
        NSSplitViewController, NSSplitViewItemBehavior, NSView, NSWindow, NSWindowStyleMask,
    };
    use objc2_foundation::{NSPoint, NSRect, NSSize};
    use pm_shell::settings_window::{SettingsChrome, form_background};

    let mtm = MainThreadMarker::new().expect("runs on the main thread (harness = false)");
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Prohibited);
    // As GPUI leaves a window: opaque, an opaque background, its view in a
    // host view that is the window's content.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(-20000., -20000.), NSSize::new(820., 640.)),
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            true,
        )
    };
    unsafe { window.setReleasedWhenClosed(false) };
    window.setOpaque(true);
    let host = NSView::new(mtm);
    let gpui = NSView::new(mtm);
    host.addSubview(&gpui);
    window.setContentView(Some(&host));
    let (tx, rx) = async_channel::unbounded();
    let chrome = SettingsChrome::install(gpui.clone(), tx).expect("framed as Settings");

    assert!(!window.isOpaque(), "an opaque window shows nothing behind the sidebar");
    let alpha = |c: &objc2_app_kit::NSColor| {
        c.colorUsingColorSpace(&NSColorSpace::sRGBColorSpace()).map_or(1., |c| c.alphaComponent())
    };
    assert!(alpha(&window.backgroundColor()) < 0.01, "the window's own background is clear");
    let split = window
        .contentViewController()
        .and_then(|c| c.downcast::<NSSplitViewController>().ok())
        .expect("a split view controller");
    let items = split.splitViewItems();
    assert_eq!(items.len(), 2);
    assert_eq!(items.objectAtIndex(0).behavior(), NSSplitViewItemBehavior::Sidebar);
    // The system's own floating sidebar: its glass holds our sidebar view,
    // the detail runs under it, and the page starts beside it.
    window.setFrame_display(NSRect::new(NSPoint::new(-20000., -20000.), NSSize::new(820., 640.)), false);
    if let Some(frame) = window.contentView().and_then(|c| unsafe { c.superview() }) {
        frame.layoutSubtreeIfNeeded();
    }
    if std::env::var_os("PM_DUMP_SIDEBAR").is_some() {
        // Diagnostic: the views the system put around the sidebar.
        fn dump(v: &NSView, depth: usize) {
            let f = v.frame();
            eprintln!(
                "{:indent$}{} ({:.0},{:.0} {:.0}x{:.0})",
                "",
                v.class().name().to_string_lossy(),
                f.origin.x,
                f.origin.y,
                f.size.width,
                f.size.height,
                indent = depth * 2
            );
            if depth < 9 {
                for c in v.subviews().iter() {
                    dump(&c, depth + 1);
                }
            }
        }
        if let Some(frame) = window.contentView().and_then(|c| unsafe { c.superview() }) {
            dump(&frame, 0);
        }
    }
    let sidebar_view = items.objectAtIndex(0).viewController(mtm).view();
    let mut glass = false;
    let mut up = unsafe { sidebar_view.superview() };
    while let Some(v) = up {
        glass |= v.downcast_ref::<objc2_app_kit::NSGlassEffectView>().is_some();
        up = unsafe { v.superview() };
    }
    assert!(items.objectAtIndex(1).automaticallyAdjustsSafeAreaInsets(), "the detail runs under the sidebar");
    assert!(glass, "the sidebar is the system's glass");
    let page = chrome
        .page()
        .convertRect_toView(chrome.page().bounds(), None);
    assert!(
        page.origin.x >= pm_shell::settings_window::sidebar_width() - 1.,
        "the page starts beside the sidebar, at {}",
        page.origin.x
    );

    // The page's ground is beside the sidebar, never under it: nothing under
    // the sidebar's glass is painted (the window, the detail), so it shows
    // what is behind the window. (Acceptance found it a flat fill when the
    // ground was on the detail, which runs under the sidebar.)
    chrome.update_sidebar_appearance();
    assert!(gpui.isHidden(), "settings does not render a GPUI page");
    assert!(alpha(&window.backgroundColor()) < 0.01, "a scheme leaves the window clear");
    let detail = items.objectAtIndex(1).viewController(mtm).view();
    let above = unsafe { host.superview() }.expect("GPUI's host view is mounted");
    assert!(std::ptr::eq(&*detail, &*above), "GPUI's host view is in the detail");
    if let Some(frame) = window.contentView().and_then(|c| unsafe { c.superview() }) {
        frame.layoutSubtreeIfNeeded();
    }
    let painted = |v: &NSView| {
        v.layer()
            .and_then(|l| l.backgroundColor())
            .and_then(|c| objc2_app_kit::NSColor::colorWithCGColor(&c))
            .and_then(|c| c.colorUsingColorSpace(&NSColorSpace::sRGBColorSpace()))
    };
    assert!(
        painted(&detail).is_none_or(|c| c.alphaComponent() < 0.01),
        "the detail, under the sidebar, is unpainted"
    );
    let grounds: Vec<_> = detail
        .subviews()
        .iter()
        .filter_map(|v| v.downcast::<NSBox>().ok())
        .collect();
    assert_eq!(grounds.len(), 1, "one view carries the page's ground");
    let ground = &grounds[0];
    let at = ground.convertRect_toView(ground.bounds(), None);
    let top = window.contentView().map_or(0., |c| c.bounds().size.height);
    assert!(
        at.origin.x >= pm_shell::settings_window::sidebar_width() - 1.,
        "the ground starts beside the sidebar, at {}",
        at.origin.x
    );
    assert!(at.origin.y + at.size.height >= top - 1., "the ground runs up under the toolbar");
    let group = form_background(true);
    let page = ground.fillColor();
    for name in unsafe { [NSAppearanceNameAqua, NSAppearanceNameDarkAqua] } {
        let appearance = NSAppearance::appearanceNamed(name).unwrap();
        appearance.performAsCurrentDrawingAppearance(&block2::RcBlock::new(|| {
            let page = page
                .colorUsingColorSpace(&NSColorSpace::sRGBColorSpace())
                .unwrap();
            let group = group
                .colorUsingColorSpace(&NSColorSpace::sRGBColorSpace())
                .unwrap();
            assert!(
                group.redComponent() > page.redComponent(),
                "the group is lighter than the page in {name}"
            );
        }));
    }
    // A theme that arrives while Settings is open changes none of it: its
    // cards are drawn once and kept, so it would be in two colours.
    let dark = NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua }).unwrap();
    let now = |group: bool| {
        let seen = std::cell::Cell::new([0.; 3]);
        dark.performAsCurrentDrawingAppearance(&block2::StackBlock::new(|| {
            let c = form_background(group).colorUsingColorSpace(&NSColorSpace::sRGBColorSpace()).unwrap();
            seen.set([c.redComponent(), c.greenComponent(), c.blueComponent()]);
        }));
        seen.get()
    };
    let before = [now(true), now(false)];
    let patch = vec![("colors.window".into(), 0x3344aa as f64), ("colors.panel".into(), 0x112266 as f64)];
    let look = pm_shell::theme::Look::new(patch.clone(), patch, Default::default()).unwrap();
    pm_shell::theme::set_app_look(&look);
    assert_eq!([now(true), now(false)], before, "Settings keeps Powermove's own colours");
    pm_shell::theme::set_app_look(&Default::default());
    // The report a release bundle writes (PM_NATIVE_SETTINGS_PROBE) says the same.
    let report = chrome.report();
    assert_eq!(report["opaque"], false, "{report}");
    assert!(report["backgroundAlpha"].as_f64().unwrap() < 0.01, "{report}");
    assert_eq!(report["detailPainted"], false, "{report}");
    assert!(report["groundX"].as_f64().unwrap() >= pm_shell::settings_window::sidebar_width() - 1., "{report}");
    assert_eq!(report["sidebarInGlass"], true, "{report}");
    // The owner's bug (2026-11-25): the selected row's fill sat further from
    // the tile at its sides than above and below. Its inset is now equal on
    // every side of the tile.
    let section = |id: &str, title: &str| pm_shell::settings_window::Section {
        id: id.into(),
        title: title.into(),
        account_name: None,
        account_email: None,
        avatar: None,
        dim: false,
    };
    chrome.show(
        &[section("account", "Account"), section("general", "General"), section("agents", "Agents")],
        "general",
    );
    if let Some(frame) = window.contentView().and_then(|c| unsafe { c.superview() }) {
        frame.layoutSubtreeIfNeeded();
    }
    let report = chrome.report();
    let insets: Vec<f64> = serde_json::from_value(report["selectionInsets"].clone())
        .unwrap_or_else(|_| panic!("the selection has insets: {report}"));
    assert!(
        insets.iter().all(|i| (i - insets[0]).abs() < 0.5 && *i > 0.),
        "equal insets around the selected tile (left, top, bottom): {insets:?}"
    );
    assert_eq!(report["header"], "General", "{report}");
    println!("settings_chrome report: {report}");
    // Press distant rows in quick succession, as well as navigating from the host.
    fn find_table(view: &NSView) -> Option<objc2::rc::Retained<objc2_app_kit::NSTableView>> {
        for child in view.subviews().iter() {
            if let Ok(table) = child.clone().downcast::<objc2_app_kit::NSTableView>() {
                return Some(table);
            }
            if let Some(table) = find_table(&child) {
                return Some(table);
            }
        }
        None
    }
    let table = find_table(&sidebar_view).expect("Settings sidebar");
    let sections = [
        section("account", "Account"),
        section("general", "General"),
        section("project", "Project"),
        section("media", "Media"),
        section("shortcuts", "Shortcuts"),
        section("storage", "Storage"),
    ];
    chrome.show(&sections, "general");
    for (row, id) in [(5, "shortcuts"), (3, "project"), (6, "storage"), (2, "general")] {
        table.selectRowIndexes_byExtendingSelection(
            &objc2_foundation::NSIndexSet::indexSetWithIndex(row),
            false,
        );
        assert_eq!(rx.try_recv().unwrap(), pm_shell::settings_window::Event::Select(id.into()));
        chrome.show(&sections, id);
        let highlight = table.subviews().iter().find(|v| {
            v.class().name().to_bytes() == b"PMSettingsSelection"
                && v.layer().is_some_and(|layer| layer.opacity() == 1.)
        }).expect("selected row highlight");
        let frame = highlight.frame();
        let target = table.rectOfRow(row as isize);
        let center = |r: NSRect| r.origin.y + r.size.height / 2.;
        assert!((center(frame) - center(target)).abs() < 1.);
        let layer = highlight.layer().unwrap();
        assert!(layer.animationKeys().is_none_or(|keys| keys.is_empty()),
            "the selected row must be highlighted in the input frame");
    }
    drop(chrome);
    window.close();
    println!("settings_chrome: ok");
}
#[cfg(not(target_os = "macos"))]
fn main() {}
