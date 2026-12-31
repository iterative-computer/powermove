//! Shell contracts run headlessly; AppKit/GPUI presentation is macOS-only.
pub mod agent_launcher;
pub mod strings;
pub mod synthetic_click;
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
#[cfg(target_os = "macos")]
pub mod avatar;
#[cfg(target_os = "macos")]
pub mod brand;
pub mod control_plane;
pub use control_plane::{
    EditorChromeState, EditorControlPlane, FloatingPanelRect, PanelHeaderOverride,
    StatusBarOverride, ToolbarOverride, UiSnapshot, WorkspaceSummary,
};
pub mod interface_mod;
pub mod interface_tweaks;
pub use interface_mod::{ChromeOverrides, INTERFACE_MOD_VERSION, PersistedInterfaceMod};
#[cfg(target_os = "macos")]
pub mod ease;
#[cfg(target_os = "macos")]
pub mod grade;
#[cfg(target_os = "macos")]
pub mod integration;
pub mod keyboard;
pub mod keymap;
#[cfg(target_os = "macos")]
pub mod kit;
pub mod layout;
#[cfg(target_os = "macos")]
mod macos;
/// The tokens that do not change with the appearance (sizes, text steps,
/// ink steps, fixed art colours): readable on any thread, without AppKit.
pub fn scale() -> &'static pm_design::Tokens {
    static SCALE: std::sync::OnceLock<pm_design::Tokens> = std::sync::OnceLock::new();
    SCALE.get_or_init(|| pm_design::Tokens::new(pm_design::Scheme::Dark, Default::default()))
}
pub mod menu;
pub mod menu_input;
#[cfg(target_os = "macos")]
pub mod motion;
pub mod pill;
#[cfg(target_os = "macos")]
pub mod slot_stage;
#[cfg(target_os = "macos")]
mod native;
#[cfg(target_os = "macos")]
pub mod native_control;
#[cfg(target_os = "macos")]
pub mod glass_bar;
#[cfg(target_os = "macos")]
mod rolling;
#[cfg(target_os = "macos")]
pub mod scopes;
pub mod session;
#[cfg(target_os = "macos")]
#[cfg(target_os = "macos")]
mod panel_stage;
#[cfg(target_os = "macos")]
pub mod window_capture;
pub mod settings_window;
#[cfg(target_os = "macos")]
pub mod icons;
pub mod symbol;
pub mod telemetry;
#[cfg(target_os = "macos")]
pub mod text;
pub mod theme;
pub mod transient;
pub mod ui_ink;
pub mod typing;
#[cfg(target_os = "macos")]
pub mod view;
pub mod welcome;
#[cfg(target_os = "macos")]
pub mod welcome_view;
pub mod workspace;
#[cfg(target_os = "macos")]
pub use macos::open_editor_tab;
pub use native::{
    PanelSlot, click_through,
    composer_passes, front_restoring, restore_arranging, set_front_restoring, window_shown,
};
#[cfg(target_os = "macos")]
pub use native::agent_chooser::Spec as ChooserSpec;
pub use native::{note_card, note_switch, click_versions_button, hold_versions_button, play_changes, step_through_changes, step_through_versions, versions};
#[cfg(target_os = "macos")]
pub use native::{
    ExtensionAddMenuItem, ExtensionMenuItem, ExtensionMenuSection, ExtensionToolbarItem,
    ExtensionToolbarMod, bring_forward, install_menus, on_menus_installed,
    quit_blocker_window, set_extension_menus, set_quit_hook, show_in_tab_group,
};
#[cfg(target_os = "macos")]
pub use macos::{
    Finish, Gate, OpenUrls, left_button_held, open_editor, run_gated, run_integrated,
    set_synthetic_button_held, tokens,
};
#[cfg(debug_assertions)]
pub use macos::{capture_app, smoke};
#[cfg(all(target_os = "macos", any(debug_assertions, feature = "test-support")))]
#[doc(hidden)]
pub use native::{
    ToolbarControlProbe, ToolsGeometry, capture_agent_picker, check_palette_typing,
    click_toolbar_item, glass_bar_centring, glass_bar_retitled, probe_toolbar_source, probe_toolbar_with_controls, tools_geometry,
};
#[cfg(target_os = "macos")]
pub use native::{
    AgentStatus, viewer_preference, set_viewer_preference, motion_reduced, reduce_interface_motion, set_reduce_interface_motion, even_side_panels, set_even_side_panels, apply_tabs_mode, editor_window_tabbing, front_window_id,
    live_window_ids, opens_in_place, project_menu_entries,
    ADD, Command, ExportActivity, FlowchartRow, SyncStatus, TaskStatus, Host, MenuEntry, SHAPES, accent_color, agent_menu_windows,
    check_view3d, document_subtitle, flush_typing, history_titles, popover_frame, request_close, resize_from_top,
    send_menu_command, system_accent, viewer_slot, viewer_window, window_backdrop, settings_family_chrome,
    zoom_limit,
};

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
