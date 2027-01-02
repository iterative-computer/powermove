//! What the native-window tests read and drive (`harness = false` test
//! binaries, the picker capture example, the `--smoke` launch). Built for
//! development and tests only; a shipped build has none of it.
use super::*;

/// The Tools item's geometry as AppKit lays it out in a unified toolbar
/// (`tests/toolbar_tools.rs` pins it to the stable look).
#[derive(Debug, Clone, PartialEq)]
pub struct ToolsGeometry {
    /// The item's own view is the tool segments (not a container): AppKit
    /// then sizes them, and the selection, to the toolbar's glass pill.
    pub segments_are_item_view: bool,
    pub segment_widths: Vec<f64>,
    pub menu_segments: Vec<bool>,
    pub control_size: (f64, f64),
    pub border_shape_capsule: bool,
    /// The Shape segment's symbol is the same image after choosing each shape.
    pub shape_symbol_fixed: bool,
}

/// Builds the Tools item as a window builds it, in a unified toolbar on an
/// off-screen window (main thread only), and reads its geometry.
pub fn tools_geometry(mtm: MainThreadMarker) -> ToolsGeometry {
    let tokens = crate::scale().clone();
    let target = Target::new(mtm, vec![], None);
    let delegate = ToolbarDelegate::new(mtm, target, tokens);
    let toolbar = NSToolbar::initWithIdentifier(NSToolbar::alloc(mtm), &NSString::from_str("pm.tools.probe"));
    toolbar.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(-20000., -20000.), NSSize::new(1440., 900.)),
            NSWindowStyleMask::Titled | NSWindowStyleMask::FullSizeContentView,
            NSBackingStoreType::Buffered,
            true,
        )
    };
    unsafe { window.setReleasedWhenClosed(false) };
    window.setToolbarStyle(NSWindowToolbarStyle::Unified);
    window.setToolbar(Some(&toolbar));
    window.orderBack(None);
    if let Some(view) = window.contentView() {
        view.layoutSubtreeIfNeeded();
    }
    let (control, _) = delegate.ivars().tool_groups.borrow().clone().expect("Tools item");
    let item = toolbar.items().to_vec().into_iter()
        .find(|i| i.itemIdentifier().to_string() == "tools").expect("Tools item");
    let segments_are_item_view = item.view().is_some_and(|v| std::ptr::eq(&*v, &**control as &NSView));
    let count = control.segmentCount();
    let before = control.imageForSegment(SHAPE_SEGMENT);
    let shape_symbol_fixed = SHAPES.iter().all(|(variant, ..)| {
        show_shape(&control, variant);
        let now = control.imageForSegment(SHAPE_SEGMENT);
        matches!((&before, &now), (Some(a), Some(b)) if std::ptr::eq(&**a, &**b))
    });
    let border_shape_capsule = control.borderShape() == NSControlBorderShape::Capsule;
    let frame = control.frame();
    let geometry = ToolsGeometry {
        segments_are_item_view,
        segment_widths: (0..count).map(|i| control.widthForSegment(i)).collect(),
        menu_segments: (0..count).map(|i| control.showsMenuIndicatorForSegment(i)).collect(),
        control_size: (frame.size.width, frame.size.height),
        border_shape_capsule,
        shape_symbol_fixed,
    };
    window.close();
    geometry
}

/// How far above the glass bar's middle its label's capitals, its symbol
/// buttons and its titled buttons' capitals centre (main thread only); draws
/// the bar's contents to `capture` when given.
pub fn glass_bar_centring(mtm: MainThreadMarker, capture: Option<&std::path::Path>) -> [f64; 3] {
    use crate::glass_bar::{Capsule, Item};
    let target = NSObject::new();
    let jump = Capsule::new(
        &[Item::Symbol("chevron.down", "Scroll to latest")],
        "jump",
        crate::scale(),
        &target,
        sel!(description),
        mtm,
    );
    let (width, height) = jump.set_lines("", "", None, f64::MAX);
    assert_eq!(width, height, "the scroll button must be circular");
    assert!(height < 36., "the scroll button should be smaller than a toolbar pill");
    let button = jump.button(0).expect("scroll button");
    let frame = button.alignmentRectForFrame(button.frame());
    let origin = jump.controls.frame().origin;
    assert!((origin.x + frame.origin.x + frame.size.width / 2. - width / 2.).abs() <= 0.3);
    assert!((origin.y + frame.origin.y + frame.size.height / 2. - height / 2.).abs() <= 0.3);

    let items = [
        Item::Symbol("chevron.left", "Previous Change"),
        Item::Symbol("chevron.right", "Next Change"),
        Item::Text("Keep All"),
        Item::Text("Undo All"),
    ];
    let bar = Capsule::new(&items, "probe", crate::scale(), &target, sel!(description), mtm);
    let (_, height) = bar.set_lines("Agent changed 6 things · 11 s removed", "", None, f64::MAX);
    let row = bar.controls.frame().origin.y;
    let capitals = |view: &NSView, font: &NSFont, y: f64| {
        y + view.alignmentRectInsets().bottom + view.lastBaselineOffsetFromBottom() + font.capHeight() / 2.
            - height / 2.
    };
    let label = &bar.label;
    let symbol = bar.button(0).expect("symbol button");
    let drawn = symbol.alignmentRectForFrame(symbol.frame());
    let title = bar.button(2).expect("titled button");
    if let Some(path) = capture {
        let body = unsafe { bar.controls.superview() }.expect("the capsule's body");
        let rep = body.bitmapImageRepForCachingDisplayInRect(body.bounds()).expect("a bitmap");
        body.cacheDisplayInRect_toBitmapImageRep(body.bounds(), &rep);
        let png = unsafe {
            rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &objc2_foundation::NSDictionary::new())
        };
        std::fs::write(path, png.expect("a PNG").to_vec()).expect("write the capture");
    }
    [
        capitals(label, &label.font().expect("a font"), label.frame().origin.y),
        row + drawn.origin.y + drawn.size.height / 2. - height / 2.,
        capitals(&title, &title.font().expect("a font"), row + title.frame().origin.y),
    ]
}

/// Where the parts of a glass bar stand once its buttons say something else,
/// and where they stand in one made with those words (main thread only).
pub fn glass_bar_retitled(mtm: MainThreadMarker) -> [Vec<[f64; 4]>; 2] {
    use crate::glass_bar::{Capsule, Item};
    let target = NSObject::new();
    let bar = |titles: [&str; 2]| {
        let items = [Item::Symbol("chevron.right", "Next Change"), Item::Text(titles[0]), Item::Text(titles[1])];
        Capsule::new(&items, "probe", crate::scale(), &target, sel!(description), mtm)
    };
    let to = ["Keep All", "Undo on This Mac"];
    let changed = bar(["Done", "Undo Pull"]);
    let wide = changed.width_of(2, to[1]);
    assert_eq!([1, 2].map(|i| changed.set_title(i, to[i - 1])), [true; 2]);
    assert!(!changed.set_title(2, to[1]), "it says that already");
    assert_eq!(changed.button(2).expect("a button").frame().size.width, wide, "as wide as foretold");
    [changed, bar(to)].map(|bar| {
        bar.set_lines("Ana Reyes changed 3 things", "", None, f64::MAX);
        let buttons = (0..3).map(|i| bar.button(i).expect("a button").frame());
        let all = [bar.root.frame(), bar.controls.frame()].into_iter().chain(buttons);
        all.map(|f| [f.origin.x, f.origin.y, f.size.width, f.size.height]).collect()
    })
}

/// Probe snapshot produced by [`probe_toolbar_with_controls`] for verifying
/// flat/square replacement, capsule reset, custom component mounts, and Settings
/// protection on the real unified `NSToolbar`.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolbarControlProbe {
    pub tools_has_glass_view: bool,
    pub tools_is_flat_replacement: bool,
    pub tools_item_bordered: bool,
    pub tools_border_shape_capsule: bool,
    pub tools_corner_radius: f64,
    pub tools_button_count: usize,
    pub tools_has_tooltips_and_ax: bool,
    pub add_is_flat_replacement: bool,
    pub add_menu_item_count: usize,
    pub add_is_menu_only: bool,
    pub add_item_bordered: bool,
    pub export_item_bordered: bool,
    pub settings_item_bordered: bool,
    pub settings_item_hidden: bool,
    pub settings_present: bool,
}

fn count_component_buttons(view: &NSView) -> (usize, bool) {
    if view.isHidden() {
        return (0, true);
    }
    if let Some(btn) = view.downcast_ref::<PMFlatToolbarButton>() {
        let ok = btn.toolTip().is_some_and(|t| !t.to_string().is_empty())
            && NSAccessibility::accessibilityLabel(&**btn)
                .is_some_and(|l| !l.to_string().is_empty())
            && NSAccessibility::accessibilityIdentifier(&**btn)
                .is_some_and(|id| !id.to_string().is_empty());
        return (1, ok);
    }
    if let Some(btn) = view.downcast_ref::<NSButton>() {
        let ok = NSAccessibility::accessibilityLabel(btn)
            .is_some_and(|l| !l.to_string().is_empty());
        return (1, ok);
    }
    let mut count = 0;
    let mut all_ok = true;
    for child in view.subviews().to_vec() {
        let (c, ok) = count_component_buttons(&child);
        count += c;
        all_ok &= ok;
    }
    (count, all_ok)
}

fn inspect_toolbar_probe(toolbar: &NSToolbar, delegate: &ToolbarDelegate) -> ToolbarControlProbe {
    let items = toolbar.items().to_vec();
    let find = |id: &str| items.iter().find(|i| i.itemIdentifier().to_string() == id).cloned();

    let tools_item = find("tools").expect("Tools item");
    let tools_view = tools_item.view();
    let flat_tools = tools_view
        .as_ref()
        .and_then(|v| v.downcast_ref::<PMFlatToolsView>());
    let seg_tools = tools_view
        .as_ref()
        .and_then(|v| v.downcast_ref::<SegmentedControl>());

    let tools_is_flat_replacement = flat_tools.is_some();
    let tools_item_bordered = tools_item.isBordered();
    let tools_border_shape_capsule = seg_tools.is_some_and(|c| {
        c.borderShape() == NSControlBorderShape::Capsule
    });
    let tools_corner_radius = if let Some(flat) = flat_tools {
        flat.ivars()
            .normal_buttons
            .borrow()
            .first()
            .and_then(|(_, b)| b.layer())
            .map(|l| l.cornerRadius())
            .or_else(|| flat.layer().map(|l| l.cornerRadius()))
            .unwrap_or(0.0)
    } else if let Some(view) = tools_view.as_ref() {
        view.layer().map(|l| l.cornerRadius()).unwrap_or(0.0)
    } else {
        0.0
    };
    let (tools_button_count, tools_has_tooltips_and_ax) = if let Some(flat) = flat_tools {
        (
            flat.visible_button_count(),
            flat.visible_buttons_have_tooltips_and_ax(),
        )
    } else if let Some(seg) = seg_tools {
        let count = seg.segmentCount().max(0) as usize;
        let ok = count > 0
            && NSAccessibility::accessibilityLabel(&**seg)
                .is_some_and(|l| !l.to_string().is_empty())
            && (0..count).all(|i| {
                seg.toolTipForSegment(i as isize)
                    .is_some_and(|t| !t.to_string().is_empty())
            });
        (count, ok)
    } else if let Some(view) = tools_view.as_ref() {
        let (count, ok) = count_component_buttons(view);
        (count, count > 0 && ok)
    } else {
        (0, false)
    };

    let add_item = find("add").expect("Add item");
    let add_view = add_item.view();
    let add_flat_btn = flat_button_in(add_view.as_deref());
    let add_is_flat_replacement = add_flat_btn.is_some();
    let add_menu_item_count = if let Some(btn) = add_flat_btn {
        let click_menu = btn.ivars().click_menu.borrow();
        let canonical = delegate.ivars().add_menu.borrow();
        match (click_menu.as_ref(), canonical.as_ref()) {
            (Some(cm), Some(am)) if std::ptr::eq(&**cm, &**am) => {
                am.numberOfItems().max(0) as usize
            }
            _ => 0,
        }
    } else if let Some(menu_item) = add_item.downcast_ref::<objc2_app_kit::NSMenuToolbarItem>() {
        menu_item.menu().numberOfItems().max(0) as usize
    } else {
        0
    };
    let export_item = find("export").expect("Export item");
    let settings_item = find("settings");

    ToolbarControlProbe {
        tools_has_glass_view: tools_view.as_ref().is_some_and(|v| v.downcast_ref::<NSGlassEffectView>().is_some()),
        tools_is_flat_replacement,
        tools_item_bordered,
        tools_border_shape_capsule,
        tools_corner_radius,
        tools_button_count,
        tools_has_tooltips_and_ax,
        add_is_flat_replacement,
        add_menu_item_count,
        add_is_menu_only: add_item.downcast_ref::<objc2_app_kit::NSMenuToolbarItem>().is_some()
            && add_item.action().is_none(),
        add_item_bordered: add_item.isBordered(),
        export_item_bordered: export_item.isBordered(),
        settings_item_bordered: settings_item.as_ref().is_some_and(|i| i.isBordered()),
        settings_item_hidden: settings_item.as_ref().is_none_or(|i| i.isHidden()),
        settings_present: settings_item.is_some(),
    }
}

/// Builds a unified toolbar on an offscreen window, applies `registry`, and
/// inspects the resulting native toolbar items (`tests/toolbar_tools.rs`).
pub fn probe_toolbar_with_controls(
    mtm: MainThreadMarker,
    registry: &ControlStyleRegistry,
) -> ToolbarControlProbe {
    let tokens = crate::scale().clone();
    let target = Target::new(
        mtm,
        TOOLBAR.iter().map(|s| (s.to_string(), vec![])).collect(),
        None,
    );
    let delegate = ToolbarDelegate::new(mtm, target.clone(), tokens.clone());
    // As in Host, isolate each window from AppKit's toolbar family updates.
    static PROBES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let id = PROBES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let toolbar = NSToolbar::initWithIdentifier(
        NSToolbar::alloc(mtm),
        &NSString::from_str(&format!("pm.tools.controls.probe.{id}")),
    );
    toolbar.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(-20000., -20000.), NSSize::new(1440., 900.)),
            NSWindowStyleMask::Titled | NSWindowStyleMask::FullSizeContentView,
            NSBackingStoreType::Buffered,
            true,
        )
    };
    unsafe { window.setReleasedWhenClosed(false) };
    window.setToolbarStyle(NSWindowToolbarStyle::Unified);
    window.setToolbar(Some(&toolbar));
    window.orderBack(None);
    apply_toolbar_controls_on_delegate(
        mtm,
        &toolbar,
        &delegate,
        &target,
        &tokens,
        registry,
        false,
        "toolSelect",
        &std::collections::BTreeSet::new(),
        &(TOOLS[0].1, TOOLS[0].2.to_owned()),
        "rect",
        None,
        None,
    );
    if let Some(view) = window.contentView() {
        view.layoutSubtreeIfNeeded();
    }
    let probe = inspect_toolbar_probe(&toolbar, &delegate);
    window.close();
    probe
}

/// Clicks the toolbar's own `name` item as `computer_use_panel` does, then as
/// a person: what the first found, and the commands each sent.
pub fn click_toolbar_item(
    mtm: MainThreadMarker,
    registry: &ControlStyleRegistry,
    name: &str,
) -> (crate::synthetic_click::Clicked, [Vec<String>; 2]) {
    let tokens = crate::scale().clone();
    let (tx, rx) = async_channel::unbounded();
    let commands = TOOLBAR.iter().map(|s| (s.to_string(), vec![])).collect();
    let target = Target::new(mtm, commands, Some(tx));
    let delegate = ToolbarDelegate::new(mtm, target.clone(), tokens.clone());
    // Toolbars of one name mirror each other, so each press has its own.
    static PRESSES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let press = PRESSES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let toolbar = NSToolbar::initWithIdentifier(
        NSToolbar::alloc(mtm),
        &NSString::from_str(&format!("pm.toolbar.click.{press}")),
    );
    toolbar.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    toolbar.setDisplayMode(NSToolbarDisplayMode::IconOnly);
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(-20000., -20000.), NSSize::new(1440., 900.)),
            NSWindowStyleMask::Titled | NSWindowStyleMask::FullSizeContentView,
            NSBackingStoreType::Buffered,
            true,
        )
    };
    unsafe { window.setReleasedWhenClosed(false) };
    window.setToolbarStyle(NSWindowToolbarStyle::Unified);
    window.setToolbar(Some(&toolbar));
    window.orderBack(None);
    let (none, tool) = (Default::default(), (TOOLS[0].1, TOOLS[0].2.to_owned()));
    apply_toolbar_controls_on_delegate(
        mtm, &toolbar, &delegate, &target, &tokens, registry, false, "toolSelect", &none, &tool, "rect", None, None,
    );
    let item = toolbar.items().into_iter().find(|item| item.itemIdentifier().to_string() == name).expect("the item");
    item.setHidden(false);
    let root = window.contentView().and_then(|v| unsafe { v.superview() }).expect("the frame view");
    root.layoutSubtreeIfNeeded();
    let tip = item.toolTip().expect("a tooltip").to_string();
    // The tooltip is on the button, or on what AppKit puts it in.
    fn find(view: &NSView, tip: &str, inside: bool) -> Option<Retained<NSButton>> {
        use objc2::Message as _;
        let inside = inside || view.toolTip().is_some_and(|t| t.to_string() == tip);
        let own = view.downcast_ref::<NSButton>().filter(|b| inside && !b.isHiddenOrHasHiddenAncestor());
        own.map(|b| b.retain()).or_else(|| view.subviews().iter().find_map(|v| find(&v, tip, inside)))
    }
    let button = find(&root, &tip, false).expect("the item's button");
    let at = button.convertRect_toView(button.bounds(), None);
    let (x, y) = (at.origin.x + at.size.width / 2., root.frame().size.height - at.origin.y - at.size.height / 2.);
    let sent = || std::iter::from_fn(|| rx.try_recv().ok()).map(|command| {
        let args = command.args.iter().filter_map(|arg| arg.as_str());
        std::iter::once(command.name.as_str()).chain(args).collect::<Vec<_>>().join(" ")
    }).collect::<Vec<_>>();
    let clicked = crate::synthetic_click::click(&window, x, y);
    let agents = sent();
    unsafe { button.performClick(None) };
    let sent = [agents, sent()];
    window.close();
    (clicked, sent)
}

/// Offscreen AppKit verification for locked-console runs. Uses the same
/// delegate/item factory and reconciler as a real window. No drawing impostor.
pub fn probe_toolbar_source(mtm: MainThreadMarker, capture_dir: Option<&Path>) {
    use super::toolbar_source::{centered, custom, native_id, order};
    use serde_json::{Value, json};
    let default = json!([
        {"id":"title","kind":"builtin:title","placement":"leading"},
        {"id":"gap-before-tools","kind":"flexibleSpace"},
        {"id":"tools","kind":"builtin:tools","placement":"center"},
        {"id":"add","kind":"builtin:add","placement":"center","centered":false},
        {"id":"gap-after-tools","kind":"flexibleSpace"},
        {"id":"tasks","kind":"builtin:tasks"},
        {"id":"task-spacing","kind":"space"},
        {"id":"sync","kind":"builtin:sync"},
        {"id":"sync-spacing","kind":"space"},
        {"id":"agent","kind":"builtin:agent"},
        {"id":"export","kind":"builtin:export"},
        {"id":"panel-spacing","kind":"space"},
        {"id":"panelLibrary","kind":"builtin:panelLibrary"},
        {"id":"settings","kind":"builtin:settings"}
    ]);
    let fork = json!([
        {"id":"title","kind":"builtin:title"},
        {"id":"tools","kind":"builtin:tools"},
        {"id":"export","kind":"builtin:export"},
        {"id":"snap","kind":"button","label":"Snapping","icon":"magnet","command":"timeline.toggleSnapping","args":[true]},
        {"id":"switch","kind":"toggle","label":"Switch","command":"timeline.toggleSnapping","selected":true},
        {"id":"segments","kind":"segmented","label":"Segments","items":[{"id":"s","label":"Select","command":"toolSelect"},{"id":"p","label":"Pen","command":"toolPen"}]},
        {"id":"menu","kind":"menu","label":"Actions","items":[{"id":"r","label":"Run","command":"timeline.toggleSnapping"}]},
        {"id":"label","kind":"label","label":"Custom"},
        {"id":"group","kind":"group","label":"Group","items":[{"id":"s","label":"Select","command":"toolSelect"},{"id":"p","label":"Pen","command":"toolPen"}]},
        {"id":"space","kind":"space"}
    ]);
    for (name, scheme, appearance_name) in [
        ("light", Scheme::Light, unsafe { NSAppearanceNameAqua }),
        ("dark", Scheme::Dark, unsafe { NSAppearanceNameDarkAqua }),
    ] {
        let tokens = Tokens::new(scheme, Default::default());
        let (tx, rx) = async_channel::unbounded();
        let target = Target::new(
            mtm,
            TOOLBAR.iter().map(|s| (s.to_string(), vec![])).collect(),
            Some(tx),
        );
        let delegate = ToolbarDelegate::new(mtm, target.clone(), tokens.clone());
        let toolbar = NSToolbar::initWithIdentifier(
            NSToolbar::alloc(mtm),
            &NSString::from_str(&format!("pm.toolbar-source.{name}")),
        );
        toolbar.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        toolbar.setDisplayMode(NSToolbarDisplayMode::IconOnly);
        toolbar.setCenteredItemIdentifiers(&objc2_foundation::NSSet::from_retained_slice(&[
            NSString::from_str("tools"),
        ]));
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                NSRect::new(NSPoint::new(-20000., -20000.), NSSize::new(1440., 900.)),
                NSWindowStyleMask::Titled | NSWindowStyleMask::FullSizeContentView,
                NSBackingStoreType::Buffered,
                true,
            )
        };
        unsafe { window.setReleasedWhenClosed(false) };
        window.setAppearance(NSAppearance::appearanceNamed(appearance_name).as_deref());
        window.setToolbarStyle(NSWindowToolbarStyle::Unified);
        window.setTitlebarAppearsTransparent(true);
        window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
        window.setToolbar(Some(&toolbar));
        window.orderBack(None);
        let capture = |stage: &str| {
            let Some(dir) = capture_dir else { return };
            let Some(root) = window.contentView().and_then(|v| unsafe { v.superview() }) else {
                return;
            };
            root.layoutSubtreeIfNeeded();
            let bounds = root.bounds();
            let Some(bitmap) = root.bitmapImageRepForCachingDisplayInRect(bounds) else {
                return;
            };
            root.cacheDisplayInRect_toBitmapImageRep(bounds, &bitmap);
            if let Some(png) = unsafe {
                bitmap.representationUsingType_properties(
                    NSBitmapImageFileType::PNG,
                    &objc2_foundation::NSDictionary::new(),
                )
            } {
                std::fs::write(dir.join(format!("offscreen-{stage}-{name}.png")), unsafe {
                    png.as_bytes_unchecked()
                })
                .unwrap();
            }
        };
        let ids = || {
            toolbar
                .items()
                .iter()
                .map(|i| i.itemIdentifier().to_string())
                .collect::<Vec<_>>()
        };
        let set_centered = |decl: Option<&[Value]>| {
            let center = centered(decl, &Default::default())
                .iter()
                .map(|id| NSString::from_str(id))
                .collect::<Vec<_>>();
            toolbar
                .setCenteredItemIdentifiers(&objc2_foundation::NSSet::from_retained_slice(&center));
        };
        let before = ids();
        capture("before");
        let declared = default.as_array().unwrap().clone();
        *target.ivars().toolbar_declaration.borrow_mut() = Some(declared.clone());
        reconcile_toolbar_order(&toolbar, order(Some(&declared)));
        set_centered(Some(&declared));
        assert_eq!(ids(), before);
        capture("after");
        let apply = |t: &Tokens, registry: &ControlStyleRegistry| apply_toolbar_controls_on_delegate(
            mtm, &toolbar, &delegate, &target, t, registry,
            false, "toolSelect", &Default::default(), &(TOOLS[0].1, TOOLS[0].2.into()),
            "rect", None, None,
        );
        let find = |name: &str| toolbar.items().iter()
            .find(|item| item.itemIdentifier().to_string() == name).unwrap();
        // With an NSButton as its view AppKit reports the button's border
        // through the item. Keep its original state and tint only the bezel.
        let agent_border = find("agent").isBordered();
        let stock = ControlStyleRegistry::default();
        let mut glass = stock.clone();
        glass.set("glass.toolbar", serde_json::from_value(json!({"material":"liquidGlass"})).unwrap()).unwrap();
        glass.set("toolbar.agent", serde_json::from_value(json!({
            "material":"liquidGlass", "glassTint":"#5588FF"
        })).unwrap()).unwrap();
        apply(&tokens, &glass);
        let agent = agent_launcher_button(&toolbar).unwrap();
        assert_eq!(find("agent").isBordered(), agent_border);
        assert!(agent.bezelColor().is_some());
        assert_eq!(agent.bezelStyle(), NSBezelStyle::Glass);
        assert_eq!(find("export").style(), NSToolbarItemStyle::Prominent);
        assert!(find("export").backgroundTintColor().is_some());
        apply(&tokens, &stock);
        assert_eq!(agent.bezelStyle(), NSBezelStyle::AccessoryBarAction);
        assert!(agent.bezelColor().is_none());
        let custom_declaration = fork.as_array().unwrap().clone();
        *target.ivars().toolbar_declaration.borrow_mut() = Some(custom_declaration.clone());
        reconcile_toolbar_order(&toolbar, order(Some(&custom_declaration)));
        set_centered(Some(&custom_declaration));
        let actual = ids();
        assert!(!actual.iter().any(|id| id == "add"));
        assert_eq!(actual.last().map(String::as_str), Some("settings"));
        assert_eq!(&actual[..4], ["title", "tools", "export", "snap"]);
        let snap = toolbar
            .items()
            .iter()
            .find(|i| i.itemIdentifier().to_string() == "snap")
            .unwrap();
        target.declared_toolbar_act(sel!(declaredToolbarAct:), &snap);
        let command = rx.try_recv().unwrap();
        assert_eq!(command.name, "timeline.toggleSnapping");
        assert_eq!(command.args, vec![json!(true)]);
        assert!(
            toolbar
                .items()
                .iter()
                .any(|item| item.itemIdentifier().to_string() == "menu"
                    && item.downcast_ref::<NSMenuToolbarItem>().is_some())
        );
        assert!(
            toolbar
                .items()
                .iter()
                .any(|item| item.itemIdentifier().to_string() == "segments"
                    && item.downcast_ref::<NSToolbarItemGroup>().is_some())
        );
        let menu = toolbar
            .items()
            .iter()
            .find(|item| item.itemIdentifier().to_string() == "menu")
            .unwrap()
            .downcast::<NSMenuToolbarItem>()
            .unwrap();
        let row = menu.menu().itemArray().iter().next().unwrap();
        target.declared_toolbar_menu(sel!(declaredToolbarMenu:), &row);
        assert_eq!(rx.try_recv().unwrap().name, "timeline.toggleSnapping");
        let group = toolbar
            .items()
            .iter()
            .find(|item| item.itemIdentifier().to_string() == "segments")
            .unwrap()
            .downcast::<NSToolbarItemGroup>()
            .unwrap();
        group.setSelectedIndex(1);
        target.declared_toolbar_group(sel!(declaredToolbarGroup:), &group);
        assert_eq!(rx.try_recv().unwrap().name, "toolPen");
        capture("fork");
        // Reapply a fork in the same window, then remove its materials.
        let mut materials = custom_declaration.clone();
        for item in &mut materials {
            match native_id(item) {
                "title" | "label" => item["material"] = json!("liquidGlass"),
                "snap" => item["material"] = json!("flat"),
                _ => {}
            }
        }
        *target.ivars().toolbar_declaration.borrow_mut() = Some(materials);
        apply(&tokens, &stock);
        for id in ["title", "label"] {
            assert!(find(id).view().unwrap().downcast_ref::<NSGlassEffectView>().is_some());
        }
        assert!(!snap.isBordered());
        assert!(snap.image().is_some());
        assert_eq!(snap.title().to_string(), "Snapping");
        assert_eq!(menu.title().to_string(), "Actions");
        assert_eq!(group.selectedIndex(), 1);
        assert!(find("settings").isBordered());
        capture("glass");
        *target.ivars().toolbar_declaration.borrow_mut() = Some(custom_declaration.clone());
        apply(&tokens, &stock);
        assert!(snap.isBordered());
        assert!(find("title").view().unwrap().downcast_ref::<TabStrip>().is_some());
        assert!(find("label").view().unwrap().downcast_ref::<NSTextField>().is_some());
        for (accessibility, patch) in [
            (Accessibility { reduce_transparency: true, ..Default::default() }, json!({"material":"liquidGlass"})),
            (Accessibility { increase_contrast: true, ..Default::default() }, json!({"textColor":"#5588FF"})),
        ] {
            let mut registry = stock.clone();
            registry.set("toolbar.snap", serde_json::from_value(patch).unwrap()).unwrap();
            apply(&Tokens::new(scheme, accessibility), &registry);
            assert!(snap.isBordered());
            assert!(snap.image().is_some());
        }
        apply(&tokens, &stock);
        if let Some(path) = std::env::var_os("PM_TOOLBAR_DECLARATION_JSON") {
            let published: Vec<Value> =
                serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
            // The test fixture already has cached items named snap; retire those
            // items exactly as a live declaration update does before inserting.
            for desc in custom_declaration.iter().filter(|item| custom(item)) {
                let id = native_id(desc);
                if let Some(index) = toolbar
                    .items()
                    .iter()
                    .position(|i| i.itemIdentifier().to_string() == id)
                {
                    toolbar.removeItemAtIndex(index as isize);
                }
                delegate.ivars().items.borrow_mut().remove(id);
                delegate.ivars().baselines.borrow_mut().remove(id);
            }
            *target.ivars().toolbar_declaration.borrow_mut() = Some(published.clone());
            reconcile_toolbar_order(&toolbar, order(Some(&published)));
            set_centered(Some(&published));
            assert!(!ids().iter().any(|id| id == "add"));
            assert_eq!(ids().last().map(String::as_str), Some("settings"));
            let snap = toolbar
                .items()
                .iter()
                .find(|i| i.itemIdentifier().to_string() == "snap")
                .unwrap();
            target.declared_toolbar_act(sel!(declaredToolbarAct:), &snap);
            assert_eq!(rx.try_recv().unwrap().name, "timeline.toggleSnapping");
            capture("published-fork");
        }
        window.close();
    }
}

/// Runs the native palette regression on the AppKit main thread.
pub fn check_palette_typing() {
    let mtm = MainThreadMarker::new().unwrap();
    let _app = NSApplication::sharedApplication(mtm);
    let parent = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::ZERO, NSSize::new(800., 600.)),
            NSWindowStyleMask::Borderless,
            NSBackingStoreType::Buffered,
            true,
        )
    };
    unsafe { parent.setReleasedWhenClosed(false) };
    let t = Tokens::new(Scheme::Dark, Accessibility::default());
    let mut choices = Vec::new();
    for (kind, names) in [
        ("Layer", [("Delta", 20), ("Desk", 80), ("Door", 200)]),
        ("Effect", [("Delta", 10), ("Desk", 20), ("Door", 70)]),
        ("Command", [("Delete", 10), ("Detach", 20), ("Dock", 120)]),
    ] {
        for (name, count) in names {
            for i in 0..count {
                let prefix = if kind == "Effect" { "Effect · " } else { "" };
                let command = if name == "Delete" {
                    menu::palette_command("delete", &[serde_json::json!(i)])
                } else {
                    format!("{kind}:{name}:{i}")
                };
                let choice = Choice::new(format!("{prefix}{name} {i}"), command).within(kind);
                choices.push(if kind == "Command" {
                    choice
                } else {
                    choice.on_search()
                });
            }
        }
    }
    assert_eq!(choices.len(), 550);
    let (sender, receiver) = async_channel::unbounded();
    let palette = Popup::new(
        &parent,
        &t,
        Surface::Palette,
        choices.clone(),
        sender.clone(),
    );
    let mut popup = palette.borrow_mut();
    popup.shortcuts.insert(
        menu::palette_command("delete", &[serde_json::json!(0)]),
        "⌘D".into(),
    );
    popup.refresh();
    assert_eq!(
        popup_card_size(popup.window.frame().size, POPUP_SHADOW_PAD).width,
        540.
    );
    assert!(!popup.search.isBezeled());
    assert!(!popup.search.drawsBackground());
    // Concentric with the palette's corner (31652371b).
    assert_eq!(popup.glider.cornerRadius(), f64::from(spotlight::ROW_RADIUS));
    assert_eq!(spotlight::ROW_RADIUS, spotlight::RADIUS - spotlight::ROW_INSET);
    assert_eq!(popup.scroll.frame().origin.y, spotlight::FOOTER);
    assert!(popup.chrome.as_ref().unwrap().clear.isHidden());

    let first_button = popup.rows[0].button.clone();
    let mask = popup.scroll.layer().unwrap().mask().unwrap();
    let shape = popup_shape(&t, Surface::Palette);
    let selected = |button: &NSButton| {
        button
            .accessibilityValue()
            .and_then(|value| value.downcast::<NSString>().ok())
            .is_some_and(|value| value.to_string() == "Selected")
    };
    let edits = [
        ("d", 60, "60 shown · 490 more"),
        ("de", 60, "60 shown · 100 more"),
        ("del", 40, "40 results"),
        ("", 150, "150 results"),
    ];
    for (query, count, footer) in edits {
        popup.search.setStringValue(&NSString::from_str(query));
        let start = std::time::Instant::now();
        popup.searched();
        let elapsed = start.elapsed().as_secs_f64() * 1000.;
        println!("{query:?}: {elapsed:.3} ms, {} rows", popup.rows.len());

        assert_eq!(popup.rows.len(), count, "{query:?}");
        assert_eq!(
            popup.scroll.layer().unwrap().mask().as_deref(),
            Some(&*mask)
        );
        assert_eq!(popup.lit_row_place, (!query.is_empty()).then_some(0));
        assert_eq!(popup.rows[0].button, first_button, "row control is reused");
        assert!(popup.layout_cache.shortcut_widths.is_empty());
        let chrome = popup.chrome.as_ref().unwrap();
        assert_eq!(chrome.count.stringValue().to_string(), footer);
        assert_eq!(chrome.clear.isHidden(), query.is_empty());
        assert_eq!(
            popup.rows[0]
                .button
                .accessibilityHelp()
                .unwrap()
                .to_string(),
            "⌘D"
        );
        let controls = popup.list.subviews().to_vec();
        let labels: Vec<_> = controls
            .iter()
            .filter_map(|view| view.downcast_ref::<NSTextField>())
            .filter(|label| !label.isHidden())
            .collect();
        assert!(labels.iter().all(|label| {
            let text = label.stringValue().to_string();
            text != "⌘D" && !text.ends_with("more · type to narrow")
        }));
        assert_eq!(
            controls
                .iter()
                .filter_map(|view| view.downcast_ref::<NSButton>())
                .filter(|button| !button.isHidden())
                .count(),
            count
        );
        let (rows, _) = popup.model.rows_and_unlisted();
        let mut previous_end = 0.;
        for (place, row) in popup.rows.iter().enumerate() {
            assert_eq!(row.kind, rows[place]);
            let PickerRow::Choice(index) = row.kind else {
                panic!("unexpected provider")
            };
            let choice = &popup.model.choices[index];
            assert_eq!(row.button.tag(), place as isize);
            assert_eq!(row.button.frame(), row.rect);
            assert_eq!(row.rect.size.height, f64::from(shape.row));
            assert!(row.rect.origin.y >= previous_end);
            previous_end = row.rect.origin.y + row.rect.size.height;
            assert!(!row.button.isHidden());
            assert_eq!(
                NSAccessibility::accessibilityIdentifier(&*row.button)
                    .unwrap()
                    .to_string(),
                format!("shell.palette.{}", choice.command)
            );
            assert_eq!(
                NSAccessibility::accessibilityLabel(&*row.button)
                    .unwrap()
                    .to_string(),
                choice.label
            );
            assert_eq!(selected(&row.button), place == 0 && !query.is_empty());
            let title = labels.iter().find(|label| {
                label.stringValue().to_string() == choice.label
                    && label.frame().origin.y >= row.rect.origin.y
                    && label.frame().origin.y + label.frame().size.height <= previous_end
            });
            assert!(
                title.is_some(),
                "title missing inside the row for {}",
                choice.label
            );
        }
        if query == "de" {
            popup.model.navigate("down");
            popup.light(true);
            assert!(!selected(&popup.rows[0].button));
            assert!(selected(&popup.rows[1].button));
        }
    }
    // Measure edits with the row pools warm, including clearing the query
    // back to the unpaged list. Track each query so a slower path cannot hide
    // behind the other edits.
    let mut samples: [Vec<f64>; 4] = Default::default();
    for _ in 0..30 {
        for (sample, (query, _, _)) in samples.iter_mut().zip(edits) {
            objc2::rc::autoreleasepool(|_| {
                popup.search.setStringValue(&NSString::from_str(query));
                let start = std::time::Instant::now();
                popup.searched();
                sample.push(start.elapsed().as_secs_f64() * 1000.);
            });
        }
    }
    for (sample, (query, _, _)) in samples.iter_mut().zip(edits) {
        sample.sort_by(f64::total_cmp);
        let median = sample[sample.len() / 2];
        let p95 = sample[(sample.len() * 95).div_ceil(100) - 1];
        let max = sample[sample.len() - 1];
        println!("{query:?}: median {median:.3} ms, p95 {p95:.3} ms, max {max:.3} ms");
        if !cfg!(debug_assertions) {
            assert!(p95 < 2., "{query:?} p95 took {p95:.3} ms");
        }
    }

    popup.tokens = Tokens::new(Scheme::Light, Accessibility::default());
    popup.restyle();
    assert!(
        unsafe { first_button.superview() }.is_none(),
        "restyling discards the previous controls"
    );
    assert_eq!(popup.rows.len(), 150);
    popup.search.setStringValue(&NSString::from_str("de"));
    popup.searched();
    let title = popup
        .list
        .subviews()
        .to_vec()
        .into_iter()
        .filter_map(|view| view.downcast::<NSTextField>().ok())
        .find(|label| !label.isHidden() && label.stringValue().to_string() == "Delete 0")
        .unwrap();
    let attr = title.attributedStringValue();
    let font_at = |at| unsafe {
        attr.attribute_atIndex_effectiveRange(NSFontAttributeName, at, std::ptr::null_mut())
            .unwrap()
            .downcast::<NSFont>()
            .unwrap()
    };
    let color_at = |at| unsafe {
        attr.attribute_atIndex_effectiveRange(
            NSForegroundColorAttributeName,
            at,
            std::ptr::null_mut(),
        )
        .unwrap()
        .downcast::<NSColor>()
        .unwrap()
    };
    assert_eq!(
        font_at(0),
        NSFont::systemFontOfSize_weight(f64::from(t.typography.body), unsafe {
            NSFontWeightSemibold
        },)
    );
    assert_eq!(
        font_at(2),
        NSFont::systemFontOfSize(f64::from(t.typography.body))
    );
    assert_eq!(
        color_at(0),
        native_color(popup.tokens.colors.selected_danger)
    );
    assert!(color_at(2).alphaComponent() < color_at(0).alphaComponent());

    popup.model.open = true;
    let original_frame = popup.window.frame();
    popup.set_cmd_held(true);
    assert_eq!(popup.layout_cache.badges.len(), 9);
    for (place, badge) in popup.layout_cache.badges.iter().enumerate() {
        assert!(!badge.label.isHidden());
        assert_eq!(
            badge.label.stringValue().to_string(),
            (place + 1).to_string()
        );
        assert_eq!(
            badge.label.frame().origin.y,
            popup.rows[place].rect.origin.y + 7.
        );
        assert_eq!(badge.label.frame().size, NSSize::new(20., 20.));
    }
    assert_eq!(
        popup.layout_cache.badges[0].label.textColor().unwrap(),
        native_color(popup.tokens.colors.accent)
    );
    popup.key("down", false);
    assert_eq!(
        popup.layout_cache.badges[1].label.textColor().unwrap(),
        native_color(popup.tokens.colors.accent)
    );
    popup.set_cmd_held(false);
    assert!(
        popup
            .layout_cache
            .badges
            .iter()
            .all(|badge| badge.label.isHidden())
    );
    assert_eq!(popup.window.frame(), original_frame);
    let clear = popup.chrome.as_ref().unwrap().clear.clone();
    drop(popup);
    unsafe { clear.performClick(None) };
    let mut popup = palette.borrow_mut();
    assert!(popup.model.query.is_empty());
    assert!(clear.isHidden());

    let digit_event = |place: usize, flags, window| {
        let digit = NSString::from_str(&(place + 1).to_string());
        NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            NSEventType::KeyDown, NSPoint::ZERO, flags, 0., window, None, &digit, &digit, false,
            [18, 19, 20, 21, 23, 22, 26, 28, 25][place],
        ).unwrap()
    };
    let cmd = NSEventModifierFlags::Command;
    let flags = cmd | NSEventModifierFlags::Option;
    assert!(!spotlight::command_held(flags));
    let modified = digit_event(0, flags, popup.window.windowNumber());
    assert!(!popup.handle_quick_pick(&modified));
    // Save the user's defaults before exercising the real dispatch path.
    let defaults = objc2_foundation::NSUserDefaults::standardUserDefaults();
    let recents_key = NSString::from_str("PowermovePaletteRecents");
    let saved = defaults.objectForKey(&recents_key);
    for place in 0..9 {
        popup.model.open = true;
        popup.search.setStringValue(&NSString::from_str("de"));
        popup.searched();
        popup.set_cmd_held(true);
        let PickerRow::Choice(index) = popup.rows[place].kind else {
            panic!("expected choice")
        };
        let expected = popup.model.choices[index].command.clone();
        let event = digit_event(place, cmd, popup.window.windowNumber());
        assert!(popup.handle_quick_pick(&event));
        let command = receiver.try_recv().unwrap();
        let (name, args) = menu::split_palette_command(&expected);
        assert_eq!((command.name.as_str(), command.args), (name, args));
        assert_eq!(popup.model.recents.first(), Some(&expected));
        assert!(!popup.model.open);
        assert!(!popup.cmd_held);
        assert!(
            popup
                .layout_cache
                .badges
                .iter()
                .all(|badge| badge.label.isHidden())
        );
    }
    if let Some(saved) = saved {
        unsafe { defaults.setObject_forKey(Some(&saved), &recents_key) };
    } else {
        defaults.removeObjectForKey(&recents_key);
    }

    popup.model.open = true;
    popup
        .search
        .setStringValue(&NSString::from_str("no matching command"));
    popup.searched();
    popup.set_cmd_held(true);
    assert_eq!(
        popup
            .chrome
            .as_ref()
            .unwrap()
            .count
            .stringValue()
            .to_string(),
        "0 results"
    );
    assert!(
        popup
            .layout_cache
            .badges
            .iter()
            .all(|badge| badge.label.isHidden())
    );
    let event = digit_event(0, cmd, popup.window.windowNumber());
    assert!(popup.handle_quick_pick(&event));
    assert!(receiver.is_empty());
    assert!(popup.model.open);

    let fields = Popup::new(&parent, &t, Surface::Menu, choices, sender);
    let mut fields = fields.borrow_mut();
    fields.model.page = Some(2);
    fields.search.setStringValue(&NSString::from_str("de"));
    fields.searched();
    assert!(fields.search.downcast_ref::<NSSearchField>().is_some());
    assert!(fields.chrome.is_none());
    assert_eq!(fields.rows.len(), 2);
    assert_eq!(fields.rows[0].rect.origin.x, f64::from(t.space.sm));
    // Hover snaps immediately to the hovered row without sliding or lagging.
    let first = fields.rows[0].rect;
    let second = fields.rows[1].rect;
    fields.point(Some(NSPoint::new(first.origin.x + 10., first.origin.y + 4.)));
    assert_eq!(fields.glider.frame(), first);
    assert_eq!(fields.glider.alphaValue(), 1.);
    fields.point(Some(NSPoint::new(second.origin.x + 10., second.origin.y + 4.)));
    assert_eq!(fields.glider.frame(), second);
    assert_eq!(fields.glider.alphaValue(), 1.);
    fields.point(None);
    // Search query `"de"` still keeps row 0 keyed when the pointer leaves.
    assert_eq!(fields.glider.frame(), first);
    assert_eq!(fields.glider.alphaValue(), 1.);
    fields.model.keyed = None;
    fields.light(false);
    assert_eq!(fields.glider.alphaValue(), 0.);
    // Revealing a row never scrolls the list horizontally off its left inset.
    fields.reveal_checked();
    assert_eq!(fields.scroll.contentView().bounds().origin.x, 0.);
    assert!(fields.list.subviews().to_vec().iter().any(|view| {
        view.downcast_ref::<NSTextField>()
            .is_some_and(|label| label.stringValue().to_string() == "158 more · type to narrow")
    }));
}

/// Renders the same AppKit menu views against an opaque fallback material
/// for review. The caller composites the bitmap over the panel capture at
/// the returned screen-point frame. No Cocoa window or input is involved.
pub fn capture_agent_picker(
    t: &Tokens,
    input: &serde_json::Value,
    owner: crate::layout::Rect,
    anchor: crate::layout::Rect,
    query: &str,
) -> Option<(Vec<u8>, crate::layout::Rect, Vec<String>)> {
    use crate::layout::Rect;
    let mtm = MainThreadMarker::new()?;
    let kind = ComposerPicker::named(input["picker"].as_str());
    let searchable = kind.is_none() || input["search"] == true;
    let surface = Surface::Menu;
    let available = if kind.is_some() { composer_picker_interior(owner) } else { owner };
    let width = kind.map_or(t.metrics.field_menu_width, ComposerPicker::width).min(available.w);
    let shape = popup_shape(t, surface);
    let root = NSBox::initWithFrame(NSBox::alloc(mtm), NSRect::ZERO);
    root.setBoxType(NSBoxType::Custom);
    root.setCornerRadius(shape.radius as f64);
    root.setBorderWidth(1.);
    root.setBorderColor(&native_color(t.colors.separator));
    root.setFillColor(&native_color(t.colors.floating));
    root.setContentViewMargins(NSSize::ZERO);
    let appearance = NSAppearance::appearanceNamed(unsafe {
        if t.scheme == Scheme::Dark { NSAppearanceNameDarkAqua } else { NSAppearanceNameAqua }
    })?;
    root.setAppearance(Some(&appearance));
    let body = root.contentView()?;
    let (search, scroll, list) = popup_controls(
        mtm,
        &body,
        t,
        input["placeholder"].as_str().unwrap_or_default(),
        surface,
    );
    if surface != Surface::Palette {
        configure_threads_search_field(&search, t, kind == Some(ComposerPicker::Threads));
    }
    search.setHidden(!searchable);
    search.setStringValue(&NSString::from_str(query));
    let mut model = Picker {
        choices: input["options"].as_array()?.iter().enumerate().map(|(i, o)| {
            let mut c = Choice::new(o["label"].as_str().unwrap_or_default(), i.to_string())
                .within(o["category"].as_str().unwrap_or_default())
                .detail(o["detail"].as_str().unwrap_or_default());
            c.checked = o["checked"].as_bool();
            c.is_default = o["default"] == true;
            c.informational = o["informational"] == true;
            if o["icon"].as_str() == Some("plus") {
                c.menu_icon = Some("plus");
            }
            if o["separatorAfter"] == true {
                c.separator_after = true;
            }
            if o["deleteValue"].is_string() {
                c.delete_command = Some(format!("delete:{i}"));
            }
            c
        }).collect(),
        ..Default::default()
    };
    let providers = kind == Some(ComposerPicker::Model) && input["providerSections"].is_object();
    if providers {
        for (choice, option) in model.choices.iter_mut().zip(input["options"].as_array()?) {
            choice.provider = option["provider"].as_str().map(str::to_owned);
        }
        model.open_providers(serde_json::from_value(input["providerSections"].clone()).ok()?);
        if let Some(id) = input["collapseProvider"].as_str() {
            let index = model.choices.iter().position(|c| c.provider.as_deref() == Some(id))?;
            model.toggle_provider(index, Some(false))?;
        }
    }
    let (chosen, unlisted) = model.search_and_list(query.to_owned());
    let mut cache = PopupLayoutCache::default();
    let mut parts = vec![];
    let mut rows = vec![];
    let height = PopupLayout {
        width: width as f64,
        max_height: if providers {
            model_picker_frame(owner, anchor, (width, t.metrics.field_menu_height)).h
        } else {
            t.metrics.field_menu_height.min(available.h)
        },
        composer: kind,
        searchable,
        tokens: t,
        surface,
        model: &model,
        search: &search,
        scroll: &scroll,
        list: &list,
        parts: &mut parts,
        rows: &mut rows,
        cache: &mut cache,
        target: None,
        shortcuts: &HashMap::new(),
    }
    .rebuild(&chosen, unlisted);
    if input["verifyProviderStyle"] == true {
        verify_provider_layout(t, &model, &rows, &parts);
    }
    root.setFrameSize(NSSize::new(width as f64, height));
    root.layoutSubtreeIfNeeded();
    reveal_popup_check(&model, &rows, &list, &scroll);
    let clipped = model.choices.iter().filter(|row| !row.detail.is_empty()).filter(|row| {
        parts.iter().filter_map(|p| p.downcast_ref::<NSTextField>())
            .find(|f| f.stringValue().to_string() == row.detail)
            .is_some_and(|f| {
                let frame = f.frame();
                let (_, required) = popup_description(&row.detail, t.text(pm_design::Text::Caption).size, t.colors.secondary, frame.size.width, mtm);
                required > frame.size.height + 0.5
            })
    }).map(|row| row.detail.clone()).collect();
    let rect = root.bounds();
    let bitmap = root.bitmapImageRepForCachingDisplayInRect(rect)?;
    appearance.performAsCurrentDrawingAppearance(&block2::StackBlock::new(|| {
        root.cacheDisplayInRect_toBitmapImageRep(rect, &bitmap);
    }));
    let png = unsafe {
        bitmap.representationUsingType_properties(NSBitmapImageFileType::PNG, &objc2_foundation::NSDictionary::new())
    }?;
    let h = height as f32;
    let frame = if providers {
        model_picker_frame(owner, anchor, (width, h))
    } else if kind.is_some() {
        composer_picker_frame(owner, anchor, (width, h), popup_checked_offset(&model, &rows, &scroll, height, shape.row))
    } else {
        // .18's unmeasured composer buttons used the palette's fallback.
        Rect { x: owner.x + (owner.w - width) / 2., y: owner.y + owner.h - h - t.metrics.toolbar, w: width, h }
    };
    Some((unsafe { png.as_bytes_unchecked() }.to_vec(), frame, clipped))
}

impl PMFlatToolsView {
    fn visible_button_count(&self) -> usize {
        if self.ivars().vector_mode.get() {
            self.ivars().vector_buttons.borrow().len() + 1
        } else {
            self.ivars().normal_buttons.borrow().len()
        }
    }

    fn visible_buttons_have_tooltips_and_ax(&self) -> bool {
        let check = |btn: &PMFlatToolbarButton| -> bool {
            btn.toolTip().is_some_and(|t| !t.to_string().is_empty())
                && NSAccessibility::accessibilityLabel(&**btn)
                    .is_some_and(|l| !l.to_string().is_empty())
                && NSAccessibility::accessibilityIdentifier(&**btn)
                    .is_some_and(|id| !id.to_string().is_empty())
        };
        if self.ivars().vector_mode.get() {
            self.ivars()
                .vector_buttons
                .borrow()
                .iter()
                .all(|(_, b)| check(b))
                && check(&self.ivars().done_button)
        } else {
            !self.ivars().normal_buttons.borrow().is_empty()
                && self
                    .ivars()
                    .normal_buttons
                    .borrow()
                    .iter()
                    .all(|(_, b)| check(b))
        }
    }
}

impl Host {
    /// Smoke-only proof for chrome.toolbar home / projectTitle / settings on
    /// the real window host (`PM_TITLE_CHROME_CAPTURE=<dir>` also writes PNGs
    /// of the title bar per stage). Ends back on the default settings.
    pub fn smoke_title_chrome(&mut self) {
        use crate::control_plane::ToolbarOverride;
        let Some(dir) = std::env::var_os("PM_TITLE_CHROME_CAPTURE").map(std::path::PathBuf::from)
        else {
            return;
        };
        let _ = std::fs::create_dir_all(&dir);
        self.window.setSubtitle(objc2_foundation::ns_string!("Edited"));
        *self.tabs_shown.borrow_mut() = Default::default();
        self.sync_tabs();
        let capture = |host: &Self, stage: &str| {
            let Some(root) = host.window.contentView().and_then(|v| unsafe { v.superview() }) else {
                return;
            };
            root.layoutSubtreeIfNeeded();
            let b = root.bounds();
            // The title bar strip only.
            let strip = NSRect::new(
                NSPoint::new(0., if root.isFlipped() { 0. } else { b.size.height - 60. }),
                NSSize::new(b.size.width, 60.),
            );
            let Some(bitmap) = root.bitmapImageRepForCachingDisplayInRect(strip) else {
                return;
            };
            root.cacheDisplayInRect_toBitmapImageRep(strip, &bitmap);
            if let Some(png) = unsafe {
                bitmap.representationUsingType_properties(
                    NSBitmapImageFileType::PNG,
                    &objc2_foundation::NSDictionary::new(),
                )
            } {
                let _ = std::fs::write(dir.join(format!("title-{stage}.png")), unsafe {
                    png.as_bytes_unchecked()
                });
            }
        };
        let home_button = |host: &Self| {
            host._delegate
                .ivars()
                .home
                .ivars()
                .label
                .clone()
                .downcast::<NSButton>()
                .expect("Home is a button")
        };
        let settings = |host: &Self| {
            host._delegate
                .make_cached(objc2_foundation::ns_string!("settings"))
                .expect("Settings item")
        };
        let base = ToolbarOverride::default();
        self.apply_toolbar_override(&base);
        capture(self, "default");
        assert!(settings(self).isBordered(), "the gear starts in its glass");

        let mut custom = base.clone();
        custom
            .apply_patch(&serde_json::json!({
                "home": {"icon": "star", "tooltip": "Library", "command": "timeline.toggleSnapping"},
                "projectTitle": {"showSubtitle": false, "showChevron": false},
                "settings": {"glass": false}
            }))
            .unwrap();
        self.apply_toolbar_override(&custom);
        let home = home_button(self);
        assert_eq!(home.toolTip().map(|t| t.to_string()).as_deref(), Some("Library"));
        assert_eq!(
            home.identifier().map(|i| i.to_string()).as_deref(),
            Some("timeline.toggleSnapping"),
            "Home runs the agent's command"
        );
        assert_eq!(home.action(), Some(sel!(extToolbarAct:)));
        let gear = settings(self);
        assert!(!gear.isBordered(), "the gear's glass is off");
        assert!(!gear.isHidden(), "the gear itself stays");
        assert!(gear.view().is_some(), "the glassless gear is a plain button at the bar's icon size");
        capture(self, "custom");

        custom.apply_patch(&serde_json::json!({"home": {"visible": false}})).unwrap();
        self.apply_toolbar_override(&custom);
        assert!(
            !self._delegate.ivars().home.isDescendantOf(&self.tabs),
            "a hidden Home leaves the strip"
        );
        capture(self, "no-home");

        custom.apply_patch(&serde_json::json!({"visible": false})).unwrap();
        self.apply_toolbar_override(&custom);
        {
            let accessory = self.settings_accessory.borrow();
            let controller = accessory.as_ref().expect("the gear moves into the title bar");
            let view = controller.view();
            assert!(
                view.subviews().iter().any(|v| {
                    let id: Retained<NSString> = unsafe { msg_send![&*v, accessibilityIdentifier] };
                    id.to_string() == "shell.titlebar.settings"
                }),
                "the title-bar gear is a Settings button"
            );
        }
        capture(self, "toolbar-hidden");

        self.apply_toolbar_override(&base);
        assert!(self.settings_accessory.borrow().is_none(), "the title-bar gear leaves with the toolbar back");
        assert!(settings(self).isBordered(), "the gear's glass returns");
        assert!(settings(self).view().is_none(), "the stock gear item again");
        let home = home_button(self);
        assert_eq!(home.action(), Some(sel!(act:)));
        assert!(self._delegate.ivars().home.isDescendantOf(&self.tabs));
        capture(self, "reset");
        println!("PASS title chrome: home, project title, settings gear glass and title-bar fallback");

        // Mod Off resets the control registry before the stock toolbar
        // declaration returns. The omitted items are still cached, so both
        // the menu item and the agent button must recover their glass.
        let original = self._target.ivars().toolbar_declaration.borrow().clone();
        let stock_styles = self.control_styles.clone();
        let mut flat = stock_styles.clone();
        flat.apply_preset("after-effects").unwrap();
        self.apply_control_styles(&flat);
        let add = |host: &Self| host._toolbar.items().iter()
            .find(|i| i.itemIdentifier().to_string() == "add").expect("Add item");
        assert!(!add(self).isBordered(), "preset flattens Add");
        assert!(!agent_launcher_button(&self._toolbar).unwrap().isBordered(),
            "preset flattens Agent");
        self.set_toolbar_declaration(Some(vec![
            serde_json::json!({"id":"title","kind":"builtin:title"}),
            serde_json::json!({"id":"tools","kind":"builtin:tools"}),
            serde_json::json!({"id":"export","kind":"builtin:export"}),
        ]));
        assert!(self._toolbar.items().iter().all(|i| i.itemIdentifier().to_string() != "add"));
        assert!(agent_launcher_item(&self._toolbar).is_none());
        self.apply_control_styles(&stock_styles);
        self.set_toolbar_declaration(original);
        let restored = add(self);
        assert!(restored.isBordered() && restored.action().is_none()
            && restored.downcast_ref::<objc2_app_kit::NSMenuToolbarItem>().is_some(),
            "restored Add must be the stock glass menu, not the cached flat button");
        assert!(agent_launcher_button(&self._toolbar).unwrap().isBordered(),
            "restored Agent must wear stock glass");
        capture(self, "source-reset");
        println!("PASS toolbar source reset: omitted Add and Agent regain native glass");
    }

    pub fn smoke_validate(&self) {
        assert!(!self.window.isVisible(), "Smoke window became visible");
        assert!(!self.palette.borrow().window.isVisible());
        assert!(!self.fields.borrow().window.isVisible());
        self.sync_tabs();
        let ids: Vec<_> = self
            ._toolbar
            .items()
            .to_vec()
            .iter()
            .map(|i| i.itemIdentifier().to_string())
            .collect();
        for id in TOOLBAR {
            if id == "home" {
                // Home is the project strip's first cell, not a toolbar item.
                let home = &self._delegate.ivars().home;
                assert!(
                    home.isDescendantOf(&self.tabs),
                    "Home is missing from the project strip"
                );
                assert!(!home.isHidden(), "Home is hidden");
                let button: &NSView = &home.ivars().label;
                let is_button: bool =
                    unsafe { msg_send![button, isKindOfClass: NSButton::class()] };
                assert!(is_button, "Home is not a button");
                assert!(!button.isHidden(), "Home button is hidden");
                let tag: isize = unsafe { msg_send![button, tag] };
                assert_eq!(
                    tag,
                    TOOLBAR.iter().position(|name| *name == id).unwrap() as isize
                );
                continue;
            }
            assert!(
                ids.iter().any(|item| item == id),
                "Missing toolbar item: {id}"
            );
        }
        let tool_item = self._toolbar.items().to_vec().into_iter()
            .find(|item| item.itemIdentifier().to_string() == "tools").expect("Tools");
        let (normal, vector) = self.tool_groups().expect("both tool groups");
        let shows = |view: &NSView| tool_item.view().is_some_and(|v| std::ptr::eq(&*v, view));
        assert!(shows(&normal), "the tool segments are the Tools item's own view");
        for (command, index) in [("toolPen", 1), ("toolCut", 3), ("toolEditPoints", 0)] {
            self.select_tool(command);
            assert!(shows(&vector));
            assert_eq!(vector_segments(&vector).unwrap().selectedSegment(), index);
        }
        self.select_tool("toolSelect");
        assert!(shows(&normal));
        // The Select segment holds the timeline's tools as Shape holds its
        // variants: the same chevron and width, its symbol and check follow.
        assert_eq!(
            normal.widthForSegment(SELECT_SEGMENT),
            normal.widthForSegment(SHAPE_SEGMENT)
        );
        assert!(normal.showsMenuIndicatorForSegment(SELECT_SEGMENT));
        for (tool, title) in [
            ("split", "Select: Blade (C)"),
            ("roll", "Select: Roll"),
            ("selection", "Select (V)"),
        ] {
            self.select_timeline_tool(tool);
            let image = normal
                .imageForSegment(SELECT_SEGMENT)
                .expect("Select symbol");
            assert_eq!(
                image
                    .accessibilityDescription()
                    .map(|d| d.to_string())
                    .as_deref(),
                Some(title)
            );
            let checked: Vec<String> = normal
                .menuForSegment(SELECT_SEGMENT)
                .expect("timeline tools menu")
                .itemArray()
                .to_vec()
                .into_iter()
                .filter(|i| i.state() == NSControlStateValueOn)
                .filter_map(|i| i.representedObject()?.downcast::<NSString>().ok())
                .map(|c| c.to_string())
                .collect();
            assert_eq!(checked, [format!("timeline.tool:{tool}")], "{tool}");
        }
        assert_eq!(
            self.layer.pixel_format(),
            metal::MTLPixelFormat::RGBA16Float
        );
        eprintln!(
            "PASS hidden AppKit initialization: toolbar, pooled search windows, edited state, viewer layer"
        );
    }
}
