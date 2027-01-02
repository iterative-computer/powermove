//! The editor's shell: its contracts run headlessly, its view is GPUI's, and
//! the window's chrome is AppKit's on the Mac and drawn elsewhere.
pub mod agent_launcher;
pub mod strings;
#[cfg(target_os = "macos")]
pub mod synthetic_click;
#[cfg(target_os = "macos")]
pub mod synthetic_key;
/// Settings › General › "Open projects in": Separate windows (the default,
/// owner 2026-11-25) or Tabs. The app sets it from the setting at launch and
/// whenever it changes; the next project opened follows it.
static TABS_MODE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Projects open as tabs of the window in use (else each in a window of its own).
pub fn tabs_mode() -> bool {
    TABS_MODE.load(std::sync::atomic::Ordering::Relaxed)
}
/// Sets the mode for the projects opened from now on.
pub fn set_tabs_mode(tabs: bool) {
    TABS_MODE.store(tabs, std::sync::atomic::Ordering::Relaxed);
}
pub mod input;
pub mod drag;
pub mod agent_menu;
#[cfg(target_os = "macos")]
pub mod appkit;
pub mod area;
mod os_window;
pub use os_window::{OsWindow, OsWindowRef, os_window};
pub mod avatar;
pub mod brand;
pub mod control_plane;
pub use control_plane::{
    EditorChromeState, EditorControlPlane, FloatingPanelRect, PanelHeaderOverride,
    StatusBarOverride, ToolbarOverride, UiSnapshot, WorkspaceSummary,
};
pub mod interface_mod;
pub mod interface_tweaks;
pub use interface_mod::{ChromeOverrides, INTERFACE_MOD_VERSION, PersistedInterfaceMod};
pub mod ease;
mod film_marks;
pub mod grade;
pub mod integration;
pub mod keyboard;
pub mod keymap;
pub mod kit;
pub mod layout;
pub mod launch;
/// The tokens that do not change with the appearance (sizes, text steps,
/// ink steps, fixed art colours): readable on any thread, without AppKit.
pub fn scale() -> &'static pm_design::Tokens {
    static SCALE: std::sync::OnceLock<pm_design::Tokens> = std::sync::OnceLock::new();
    SCALE.get_or_init(|| pm_design::Tokens::new(pm_design::Scheme::Dark, Default::default()))
}
pub mod menu;
pub mod menu_input;
pub mod motion;
pub mod pill;
#[cfg(target_os = "macos")]
pub mod slot_stage;
mod native;
pub mod native_control;
pub mod glass_bar;
mod note_says;
mod rolling;
pub mod scopes;
pub mod session;
mod panel_stage;
pub mod window_capture;
pub mod settings_window;
pub mod side_window;
pub mod icons;
pub mod spinner;
pub mod symbol;
pub mod telemetry;
pub mod text;
pub mod theme;
pub mod transient;
pub mod ui_ink;
pub mod typing;
pub mod view;
pub mod welcome;
#[cfg(target_os = "macos")]
pub mod welcome_view;
pub mod workspace;
pub use launch::{
    Finish, Gate, OpenUrls, left_button_held, open_editor, open_editor_tab, run_gated,
    run_integrated, set_synthetic_button_held, tokens,
};
#[cfg(all(target_os = "macos", debug_assertions))]
pub use launch::{capture_app, smoke};
pub use native::{
    ADD, AgentStatus, Command, ExportActivity, ExtensionAddMenuItem, ExtensionMenuItem,
    ExtensionMenuSection, ExtensionToolbarItem, ExtensionToolbarMod, FlowchartRow, Host,
    MenuEntry, PanelSlot, SHAPES, SyncStatus, TaskStatus, agent_menu_windows, apply_tabs_mode,
    bring_forward, check_view3d, document_subtitle, editor_window_tabbing, even_side_panels,
    flush_typing, front_restoring, front_window_id, history_titles, install_menus,
    live_window_ids, motion_reduced, on_menus_installed, opens_in_place, popover_frame,
    project_menu_entries, quit_blocker_window, reduce_interface_motion, request_close,
    resize_from_top, restore_arranging, send_menu_command, set_even_side_panels,
    set_extension_menus, set_front_restoring, set_quit_hook, set_reduce_interface_motion,
    set_viewer_preference, settings_family_chrome, show_in_tab_group, system_accent, versions,
    viewer_preference, window_backdrop, window_shown, zoom_limit,
};
pub use native::chooser_rows::Spec as ChooserSpec;
#[cfg(not(target_os = "macos"))]
pub use native::{
    FilmSides, PopupAt, ViewerPlace, menu_open, menu_overlay, note_card, note_switch, over_window, popout_key_down, popout_key_up, popup, quit,
    show_popup, show_popup_with_icons, window_tabs,
};
#[cfg(target_os = "macos")]
pub use native::{
    accent_color, click_through, click_versions_button, composer_passes, hold_versions_button,
    note_card, note_switch, play_changes, step_through_changes, step_through_versions,
    viewer_slot, viewer_window,
};
#[cfg(target_os = "macos")]
pub use {appkit::haptic, native::agent_chooser::soft_ends};
/// The alignment feedback a trackpad gives on the Mac.
#[cfg(not(target_os = "macos"))]
pub fn haptic() {}
#[cfg(all(target_os = "macos", any(debug_assertions, feature = "test-support")))]
#[doc(hidden)]
pub use native::{
    ToolbarControlProbe, ToolsGeometry, capture_agent_picker, check_palette_typing,
    click_toolbar_item, glass_bar_centring, glass_bar_retitled, probe_toolbar_source, probe_toolbar_with_controls, tools_geometry,
};

/// Runs a measured frame and lets go of what AppKit kept for it.
#[cfg(test)]
fn released<T>(frame: impl FnOnce() -> T) -> T {
    #[cfg(target_os = "macos")]
    return objc2::rc::autoreleasepool(|_| frame());
    #[cfg(not(target_os = "macos"))]
    frame()
}
#[cfg(all(test, target_os = "macos"))]
mod utility_capture_tests;

// Keep pure model and headless dock regressions available under `cargo test --lib`.
// The standalone native-window harnesses are intentionally separate.
#[cfg(test)]
extern crate self as pm_shell;
#[cfg(test)]
#[path = "../tests/models.rs"]
mod regression_models;
#[cfg(test)]
#[path = "../tests/shell2.rs"]
mod regression_shell2;
#[cfg(test)]
#[path = "../tests/shell3.rs"]
mod regression_shell3;
#[cfg(test)]
#[path = "../tests/docking_electron.rs"]
mod regression_docking_electron;
#[cfg(test)]
#[path = "../tests/docking_main.rs"]
mod regression_docking_main;
#[cfg(test)]
#[path = "../tests/docking_feel.rs"]
mod regression_docking_feel;
#[cfg(test)]
#[path = "../tests/dock_scroll.rs"]
mod regression_dock_scroll;
#[cfg(target_os = "macos")]
pub mod stage;
#[cfg(target_os = "macos")]
pub mod wave;

/// What the tests' windows without a screen are drawn with.
#[cfg(test)]
pub(crate) fn headless_renderer() -> Option<Box<dyn gpui::PlatformHeadlessRenderer>> {
    #[cfg(target_os = "macos")]
    return Some(Box::new(gpui_apple::metal_renderer::MetalHeadlessRenderer::new()));
    #[cfg(not(target_os = "macos"))]
    Some(Box::new(gpui_wgpu::WgpuHeadlessRenderer::new().expect("a Vulkan device")))
}
