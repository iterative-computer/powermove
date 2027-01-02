//! The toolbar's Tools pill keeps its stable look: the tool segments are the
//! toolbar item's own view, so AppKit sizes them and the selection to the
//! toolbar's glass pill (nested in a stack, the selection shrank to the
//! control's intrinsic height and stretched). Segment widths, the two chevron
//! segments (Select, Shape) and the laid-out size are pinned; the Shape
//! segment keeps one symbol whichever shape is chosen. Runs on the main
//! thread; the window stands far off screen.
#[cfg(target_os = "macos")]
fn main() {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};

    let mtm = MainThreadMarker::new().expect("runs on the main thread (harness = false)");
    NSApplication::sharedApplication(mtm).setActivationPolicy(NSApplicationActivationPolicy::Prohibited);
    let g = pm_shell::tools_geometry(mtm);
    println!("toolbar_tools: {g:?}");
    assert!(g.segments_are_item_view, "the tool segments must be the Tools item's own view");
    // Select and Shape: 34 pt and a 12 pt chevron; Anchor, Pen, Text: 34 pt.
    assert_eq!(g.segment_widths, [46., 34., 46., 34., 34.]);
    assert_eq!(g.menu_segments, [true, false, true, false, false]);
    assert!(g.border_shape_capsule);
    assert!(g.shape_symbol_fixed, "the Shape segment's symbol changed with the shape");
    assert_eq!(g.control_size, PINNED_SIZE, "the Tools pill's laid-out size changed");
    verify_after_effects_flat_toolbar(mtm);
    verify_reset_restores_capsule(mtm);
    verify_shared_project_is_the_persons(mtm);
    verify_custom_component_mount_and_unmount(mtm);
    verify_glass_mount_and_item_isolation(mtm);
    let capture_dir = std::env::var_os("PM_PANEL_CAPTURE").map(std::path::PathBuf::from);
    let capture = capture_dir.as_ref().map(|d| d.join("glass-bar.png"));
    let offsets = pm_shell::glass_bar_centring(mtm, capture.as_deref());
    assert!(
        offsets.iter().all(|o| o.abs() <= 0.3),
        "the glass bar's label, symbols and titles must centre in it: {offsets:?}"
    );
    println!("glass bar centring: {offsets:?}");
    let [changed, made] = pm_shell::glass_bar_retitled(mtm);
    assert_eq!(changed, made, "a button that says something else stands as if it always had");
    pm_shell::probe_toolbar_source(mtm, capture_dir.as_deref());
    println!("toolbar_tools: ok");
}
#[cfg(target_os = "macos")]
fn verify_after_effects_flat_toolbar(mtm: objc2::MainThreadMarker) {
    let mut registry = pm_design::ControlStyleRegistry::default();
    registry
        .apply_preset("after-effects")
        .expect("after-effects preset must validate");
    let probe = pm_shell::probe_toolbar_with_controls(mtm, &registry);
    assert!(
        probe.tools_is_flat_replacement,
        "after-effects must replace toolbar.tools with PMFlatToolsView: {probe:?}"
    );
    assert!(!probe.tools_item_bordered, "toolbar.tools must be unbordered to remove glass capsule");
    assert!(!probe.tools_border_shape_capsule, "flat tools must not keep Capsule borderShape");
    assert!(
        (probe.tools_corner_radius - 2.0).abs() < 1e-6,
        "after-effects tools corner radius must be 2.0, got {}",
        probe.tools_corner_radius
    );
    assert_eq!(probe.tools_button_count, 5);
    assert!(probe.tools_has_tooltips_and_ax);
    assert!(
        probe.add_is_flat_replacement,
        "after-effects must replace toolbar.add with PMFlatToolbarButton: {probe:?}"
    );
    assert!(
        probe.add_menu_item_count > 0,
        "after-effects flat toolbar.add must keep live add_menu items: {probe:?}"
    );
    assert!(!probe.add_item_bordered, "toolbar.add must be flattened");
    assert!(!probe.export_item_bordered, "toolbar.export must be flattened");
    assert!(probe.settings_present, "settings must remain present in toolbar");
    assert!(probe.settings_item_bordered, "settings must stay bordered/untouched");
    assert!(!probe.settings_item_hidden, "settings must never be hidden");
}

/// The Shared Project button shows what would go to others or come from them,
/// and the panel's button sends the person's work: a click made for an agent
/// looks, whichever style draws it, and never presses that one.
#[cfg(target_os = "macos")]
fn verify_shared_project_is_the_persons(mtm: objc2::MainThreadMarker) {
    use pm_shell::synthetic_click::Clicked;
    let mut flat = pm_design::ControlStyleRegistry::default();
    flat.apply_preset("after-effects").unwrap();
    for (style, registry) in [("stock", Default::default()), ("flat", flat)] {
        let (clicked, [agents, persons]) = pm_shell::click_toolbar_item(mtm, &registry, "sync");
        assert!(matches!(clicked, Clicked::Control { kind: "button", .. }), "{style}: {clicked:?}");
        assert_eq!(agents, ["sync look only"], "{style}");
        assert_eq!(persons, ["sync look"], "{style}: the person's own press");
        let (clicked, [agents, _]) = pm_shell::click_toolbar_item(mtm, &registry, "panelLibrary");
        assert!(matches!(clicked, Clicked::Control { kind: "button", .. }), "{style}: {clicked:?}");
        assert_eq!(agents, ["panelLibrary"], "{style}");
    }
    let clicked = pm_shell::click_versions_button(mtm);
    assert_eq!(clicked, ["Pull", "Merge into Main"].map(|title| (Clicked::Persons(title.into()), [0, 1])));
    // Let go early it does nothing, and pressed without being held it asks.
    let held = pm_shell::hold_versions_button(mtm).map(|asked| asked.map(|asked| asked.join(" ")));
    assert_eq!(held, [["", "other", "merge"], ["", "delete", "remove"]]);
    // Each arrow goes on from the last, before that is shown; the changes are
    // there with nothing moving, and the one it got to is scrolled to.
    let (asked, seen, high) = pm_shell::step_through_changes(mtm);
    assert_eq!(asked, [0, 1, 2, 1]);
    assert!(seen, "the picked change is out of sight");
    assert!(high > 40. * 20., "the opened changes are {high} high");
    // A long history makes the rows that are looked at, and what is found out
    // of one comes into its row.
    let (made, seen, same) = pm_shell::step_through_versions(mtm);
    assert!((12..30).contains(&made), "{made} rows for one press");
    assert!(seen, "the row that was gone to is out of sight");
    assert!(same, "the list was made again");
    // A mark picks its change, and pressed again the next that is there;
    // anywhere else the playhead goes along.
    let (asked, says) = pm_shell::play_changes(mtm);
    let wanted = serde_json::json!([
        ["play", [2.0, true]], ["pause", 0],
        ["scrub", [5.0, true]], ["scrub", [6.0, true]], ["let-go", 0],
        ["mark", 1], ["mark", 2], ["turn", false],
    ]);
    assert_eq!(serde_json::Value::from(asked), wanted);
    assert_eq!(says, "0:08 of 0:10");
}
#[cfg(target_os = "macos")]
fn verify_reset_restores_capsule(mtm: objc2::MainThreadMarker) {
    let mut registry = pm_design::ControlStyleRegistry::default();
    registry.apply_preset("after-effects").unwrap();
    registry.reset(None).unwrap();
    let probe = pm_shell::probe_toolbar_with_controls(mtm, &registry);
    assert!(!probe.tools_is_flat_replacement);
    assert!(probe.tools_border_shape_capsule);
    assert_eq!(probe.tools_button_count, 5);
    assert!(!probe.add_is_flat_replacement);
    assert!(probe.add_item_bordered);
    assert!(probe.add_menu_item_count > 0);
    assert!(probe.add_is_menu_only, "the reset Add item must not become a split button");
    assert!(probe.export_item_bordered);
    assert!(probe.settings_present);
    assert!(probe.settings_item_bordered);
    assert!(!probe.settings_item_hidden);
}

#[cfg(target_os = "macos")]
fn verify_custom_component_mount_and_unmount(mtm: objc2::MainThreadMarker) {
    use pm_design::{ControlStyleRegistry, UiComponentKind, UiComponentSpec, UiMountMode};

    let mut registry = ControlStyleRegistry::default();
    let spec = UiComponentSpec {
        id: "custom.tools.row".into(),
        kind: UiComponentKind::Row,
        label: Some("Custom Tools".into()),
        icon: None,
        tooltip: None,
        accessibility_label: Some("Custom Tools".into()),
        command: None,
        command_args: None,
        state_key: None,
        value: None,
        options: vec![],
        variant: None,
        style: None,
        children: vec![
            UiComponentSpec {
                id: "custom.tool.one".into(),
                kind: UiComponentKind::Button,
                label: Some("One".into()),
                icon: None,
                tooltip: Some("Custom Tool One".into()),
                accessibility_label: Some("Custom Tool One".into()),
                command: Some("toolSelect".into()),
                command_args: None,
                state_key: None,
                value: None,
                options: vec![],
                variant: None,
                style: None,
                children: vec![],
            },
            UiComponentSpec {
                id: "custom.tool.two".into(),
                kind: UiComponentKind::Button,
                label: Some("Two".into()),
                icon: None,
                tooltip: Some("Custom Tool Two".into()),
                accessibility_label: Some("Custom Tool Two".into()),
                command: Some("toolPen".into()),
                command_args: None,
                state_key: None,
                value: None,
                options: vec![],
                variant: None,
                style: None,
                children: vec![],
            },
        ],
    };
    registry
        .mount("toolbar.tools", UiMountMode::Replace, spec)
        .expect("mount on toolbar.tools must succeed");
    let mounted = pm_shell::probe_toolbar_with_controls(mtm, &registry);
    assert!(!mounted.tools_is_flat_replacement);
    assert!(!mounted.tools_item_bordered);
    assert!(!mounted.tools_border_shape_capsule);
    assert_eq!(mounted.tools_button_count, 2);
    assert!(mounted.tools_has_tooltips_and_ax);
    assert!(mounted.settings_present);
    assert!(mounted.settings_item_bordered);
    assert!(!mounted.settings_item_hidden);

    assert!(registry.unmount("toolbar.tools").expect("unmount"));
    let restored = pm_shell::probe_toolbar_with_controls(mtm, &registry);
    assert!(!restored.tools_is_flat_replacement);
    assert!(restored.tools_border_shape_capsule);
    assert_eq!(restored.tools_button_count, 5);
}
/// The Tools control's laid-out size in a unified toolbar, in points.
#[cfg(target_os = "macos")]
const PINNED_SIZE: (f64, f64) = (222., 36.);
#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn verify_glass_mount_and_item_isolation(mtm: objc2::MainThreadMarker) {
    use pm_design::{ControlStyleRegistry, UiMountMode};
    use serde_json::json;
    let mut styles = ControlStyleRegistry::default();
    styles.mount("toolbar.tools", UiMountMode::Replace, serde_json::from_value(json!({
        "id":"review", "kind":"glass", "style":{"glassTint":"#5588FF","glassOpacity":0.25},
        "children":[{"id":"pen","kind":"button","label":"Pen","command":"toolPen"}]
    })).unwrap()).unwrap();
    let glass = pm_shell::probe_toolbar_with_controls(mtm, &styles);
    assert!(glass.tools_has_glass_view, "{glass:?}");
    assert_eq!(glass.tools_button_count, 1);
    assert!(glass.tools_has_tooltips_and_ax);
    styles.set("review", serde_json::from_value(json!({"material":"flat"})).unwrap()).unwrap();
    let flat = pm_shell::probe_toolbar_with_controls(mtm, &styles);
    assert!(!flat.tools_has_glass_view);
    assert_eq!(flat.tools_button_count, 1);
    assert!(flat.add_item_bordered && flat.export_item_bordered);
    styles.unmount("toolbar.tools").unwrap();
    styles.set("glass.toolbar", serde_json::from_value(json!({"hidden":true})).unwrap()).unwrap();
    styles.set("toolbar.add", serde_json::from_value(json!({"material":"liquidGlass"})).unwrap()).unwrap();
    let mixed = pm_shell::probe_toolbar_with_controls(mtm, &styles);
    assert!(mixed.tools_is_flat_replacement && !mixed.export_item_bordered, "{mixed:?}");
    assert!(mixed.add_item_bordered && mixed.add_menu_item_count > 0);
    assert!(mixed.settings_item_bordered && !mixed.settings_item_hidden);
}
