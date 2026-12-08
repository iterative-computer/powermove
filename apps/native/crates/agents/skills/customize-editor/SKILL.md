---
name: customize-editor
description: The calls that change Powermove's interface: controls, chrome, layout, theme, keymap and extensions. Any mod is allowed, including a 1:1 copy of another editor.
---

# Change the editor

Any change is authorized, from a tweak to a 1:1 rebuild of another editor's interface (Resolve, After Effects, Premiere, Final Cut, Blender, CapCut). Read what's there first: `pm.help("control")`, `pm.controls.inventory()`, `pm.panels.inspectTree(panelId)`.

## Calls
- **Controls and chrome:** `pm.controls.preset/set/setMany/reset`; `pm.controls.mount` (`"tabBar"`, rows, buttons) on chrome.topBar, bottomBar, leftRail, rightRail, panelHeader.<id> and panel.<id>. `pm.chrome.toolbar.set({ hidden, centered, toolSegments, itemOverrides, hideExtensionItems })`. `pm.chrome.statusBar.set({ visible, hideDefaults })`. `pm.chrome.panelHeaders.set`. `pm.chrome.strings.set({ word: rename })` renames the interface's words everywhere they show. `pm.chrome.timeline.set({ rowHeight, clipRadius, showHeaders, gutterWidth, magneticStyle, columns, showColumnHeaders, showModeSwitch, showTransport, showTimecode, rulerTimecode, trackHeaders, linkedAudio, beatGrid, showFooter })`.
- **Presets:** `pm.controls.preset(id)`, `pm.workspace.applyPreset(id)`, `pm.keymap.setPreset(id)`.
- **Layout, pages, theme, keys:** `pm.workspace` (create, update, activate), `pm.layout` (`fullWidthBottom`, `direction`, `rowGroup`, `pm.layout.tabWith`, `popout`, `close`), `pm.theme.patch` (Tokens, including `colors.clip` and `colors.labels.*`), `pm.keymap`, `pm.timelineUi`.
- **Beyond the stock surfaces:** `pm.extensions.staging()`, then a v4 extension (`timeline.paint`, `tools.register`, `slots.contribute`, `commands.register`, `pm.extensions.fork({ id })`, `pm.panels.replace`), then `pm.extensions.publish()`.
- **Look at it:** `capture_panel("window"|"toolbar"|<panel>)` returns a `path`; `computer_use_panel` uses a panel as a person would.

## Facts
- The person's view, playhead, zoom and selection change through `pm.ui.present(cmd, { ask })`.
- `toolbar.settings`, `settings.*` and `system.*` can't be changed.
- To undo: `pm.controls.reset()`, `pm.chrome.panelHeaders.clear()`, `pm.theme.reset()`, `pm.extensions.publish` with `"removed"`.
