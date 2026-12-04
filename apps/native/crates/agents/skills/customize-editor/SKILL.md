---
name: customize-editor
description: Rewrite Powermove into any editor UX (DaVinci Resolve, Blender, After Effects, Premiere Pro, CapCut, or bespoke workflows) using controls, custom chrome rails, layout, themes, keymap, extensions, and full-window visual verification.
---

# Customize the Editor UX

**Default Aesthetic:** New UI MUST follow Powermove's native macOS design (`pm_design::Tokens`, Liquid Glass, concentric radii, semantic tokens, AppKit controls, no ALL-CAPS subheadings) unless another editor is requested.

**Session & Docs:** Never restart start_session (`pm.extensions.staging()`). Read `pm.help("control")` and `pm.controls.inventory()` for API & IDs.

## UI Stack
1. **Controls & Glass**: `pm.controls.preset`, `pm.controls.set`/`pm.controls.setMany` (`toolbar.*`, `timeline:*`, `viewer.*`, `class:*`, `glass.*`; `material: "flat"`/`"solid"` hides Liquid Glass). `pm.controls.mount` targets chrome.topBar/bottomBar/leftRail/rightRail, statusBar.*, panelHeader.<id>, panel.<id> (panel.viewer append shrinks canvas).
2. **Chrome**: `pm.chrome.toolbar.set`, `pm.chrome.panelHeaders.set`, `pm.chrome.statusBar.set({ visible, hideDefaults })`, `pm.chrome.timeline.set` (`rowHeight`, `clipRadius`, `columns`, `showColumnHeaders`, `showModeSwitch`, `showTransport`, `showZoomSlider`, `showGraphToggle`, `showEmptyPrompt`).
3. **1:1 Mods**: Strip Powermove chrome, don't just recolor. **AE**: `pm.controls.preset("after-effects")`, #161616/#232323/#2D8CEB, chrome.topBar, panel.viewer bar, hidden statusBar, timeline `columns`+`showColumnHeaders`, `rowGroup` accordions. **Resolve**: `pm.controls.preset("davinci-resolve")`, #E64B3D, hidden statusBar, 6-page chrome.bottomBar, hide zoom/graph.
4. **Layout/Theme/Extensions**: `pm.workspace`, `pm.layout` (`fullWidthBottom`, `direction: "horizontal"`, `rowGroup`, `pm.layout.tabWith`, `pm.layout.popout`), `pm.theme`, `pm.keymap`. Extensions: `slots.contribute`, `slots.inspectorSection`, `pm.panels.begin`→`pm.extensions.publish`→`pm.panels.build`; `pm.extensions.fork` last.
5. **Verify**: capture window/toolbar/home/recents/trash/store/editor or panels via capture_panel / Aero look.

## Rules
- Playhead/playback/zoom/selection require `pm.ui.present(cmd, { ask })`.
- toolbar.settings, settings.*, system.menuBar, system.trafficLights, auth/consent/recovery are immutable.
- Rollback: `pm.controls.reset()`, `pm.chrome.panelHeaders.clear()`, `pm.theme.reset()`, Window ▸ Workspace, Undo Extension Change, or `pm.extensions.publish` `"removed"`. Keep secrets in host vars.
