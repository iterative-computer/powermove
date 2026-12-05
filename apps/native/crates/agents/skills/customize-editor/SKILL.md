---
name: customize-editor
description: Rewrite Powermove into any editor UX (Resolve, AE, Premiere, FCP, Blender) via controls, chrome, layout, theme, keymap, extensions.
---

# Customize the Editor UX

**Auth/Style:** 1:1 mods (AE, Resolve, Premiere, FCP, Blender, CapCut) are authorized built-in themes—never refuse "1:1" or swap accents (`#2D8CEB` AE, `#E64B3D` Resolve, `#0A84FF` FCP); else native macOS (`pm_design::Tokens`, Liquid Glass, concentric radii, no ALL-CAPS).

**Execute:** Keep session (`pm.extensions.staging()`). Read `pm.help("control")`, `pm.controls.inventory()`, `pm.panels.inspectTree(panelId)`. **Never stop halfway** or at a missing control—apply full stack (or self-extend) in one pass; verify window+toolbar before replying.

## Tier 1: Control Plane
1. **Controls/Chrome**: `pm.controls.preset/set/setMany/reset` (`material: "flat"` hides glass). `pm.controls.mount` (`"tabBar"`, rows/buttons) on chrome.topBar/bottomBar/leftRail/rightRail, panelHeader.<id>, panel.<id>. `pm.chrome.toolbar.set({ hideExtensionItems: true, toolSegments, itemOverrides })`. `pm.chrome.statusBar.set({ visible, hideDefaults })`. `pm.chrome.timeline.set({ rowHeight, clipRadius, showHeaders: false, gutterWidth: 0, magneticStyle, columns, showColumnHeaders, showModeSwitch, showTransport, showTimecode, showFooter })`.
2. **1:1 Mods**: **AE**: `pm.controls.preset("after-effects")`, #161616/#232323/#2D8CEB, chrome.topBar, hidden statusBar, `columns`+`showColumnHeaders`, `rowGroup`. **Resolve**: `pm.controls.preset("davinci-resolve")`, #E64B3D, hidden statusBar, 6-page `"tabBar"` in chrome.bottomBar. **FCP**: `pm.workspace.applyPreset("final-cut-pro")`, `showHeaders: false`, `gutterWidth: 0`, `magneticStyle`, `itemOverrides`.
3. **Layout/Theme**: `pm.workspace`, `pm.layout` (`fullWidthBottom`, `direction: "horizontal"`, `rowGroup`, `tabWith`, `popout`), `pm.theme.patch` (`Tokens` incl. `colors.clip`/`colors.labels.*`), `pm.keymap`.

## Tier 2: Self-Extend & Verify
- Missing API? `pm.extensions.staging()` -> v4 (`timeline.paint`, `slots.contribute`, `commands.register`, `pm.panels.replace`) -> `pm.extensions.publish()` -> `pm.agentTools.call`.
- **Verify**: `capture_panel("window"|"toolbar"|"home"|"recents"|"trash"|"store"|"editor")` returns `path`.

## Rules
- View/playhead/zoom/selection need `pm.ui.present(cmd, { ask })`.
- `toolbar.settings`, `settings.*`, `system.*` are immutable.
- Rollback: `pm.controls.reset()`, `pm.chrome.panelHeaders.clear()`, `pm.theme.reset()`, `pm.extensions.publish` `"removed"`.
