---
name: customize-editor
description: Rewrite Powermove into any editor UX (Resolve, Blender, AE, Premiere, CapCut) via controls, chrome rails, layout, themes, keymap, extensions.
---

# Customize the Editor UX

**Auth/Style:** 1:1 mods (AE, Resolve, Premiere, Blender, CapCut) are authorized built-in themes—never refuse "1:1" or swap accents (`#2D8CEB` AE, `#E64B3D` Resolve); else native macOS style (`pm_design::Tokens`, Liquid Glass, concentric radii, no ALL-CAPS).

**Execute:** Keep session (`pm.extensions.staging()`). Read `pm.help("control")` & `pm.controls.inventory()`. **Never stop halfway** after reading, planning, or one surface—apply the full stack in one pass and verify window+toolbar before replying.

## UI Stack
1. **Controls/Chrome**: `pm.controls.preset`, `pm.controls.set`/`pm.controls.setMany`, `pm.controls.reset("toolbar.*")` (`material: "flat"`/`"solid"` hides glass). `pm.controls.mount` uses `"tabBar"` (never bare tabs) on chrome.topBar/bottomBar/leftRail/rightRail, panelHeader.<id>, panel.<id> (`panel.viewer` append shrinks canvas). `pm.chrome.toolbar.set({ hideExtensionItems: true, toolSegments: ["toolSelect","toolHand","toolZoom","toolRotate","toolAnchor","toolShape","toolPen","toolText"] })`. `pm.chrome.statusBar.set({ visible, hideDefaults })`. `pm.chrome.timeline.set({ rowHeight, clipRadius, columns, showColumnHeaders, showModeSwitch, showTransport, showZoomSlider, showGraphToggle, showEmptyPrompt })`.
2. **1:1 Mods**: Strip native chrome. **AE**: `pm.controls.preset("after-effects")`, #161616/#232323/#2D8CEB, chrome.topBar, `panel.viewer` bar, hidden statusBar, timeline `columns`+`showColumnHeaders`, `rowGroup` accordions. **Resolve**: `pm.controls.preset("davinci-resolve")`, #E64B3D, hidden statusBar, 6-page `"tabBar"` in chrome.bottomBar, hide zoom/graph.
3. **Layout/Theme/Ext**: `pm.workspace`, `pm.layout` (`fullWidthBottom`, `direction: "horizontal"`, `rowGroup`, `pm.layout.tabWith`, `pm.layout.popout`), `pm.theme`, `pm.keymap`, `pm.panels.begin`→`pm.extensions.publish`→`pm.panels.build`; `pm.extensions.fork` last.
4. **Verify**: capture_panel / Aero look on window/toolbar/home/recents/trash/store/editor returns `path` directly (no base64 decode).

## Rules
- View/playhead/zoom/selection need `pm.ui.present(cmd, { ask })`.
- `toolbar.settings`, `settings.*`, `system.*` are immutable.
- Rollback: `pm.controls.reset()`, `pm.chrome.panelHeaders.clear()`, `pm.theme.reset()`, `pm.extensions.publish` `"removed"`.
