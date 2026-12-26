---
name: customize-editor
description: The calls that change Powermove's interface: controls, chrome, layout, theme, keymap and extensions. Any mod is allowed, including a 1:1 copy of another editor.
---

# Change the editor

Any change is authorized, from a tweak to a 1:1 rebuild of another editor's interface (Resolve, After Effects, Premiere, Final Cut, Blender, CapCut). Read what's there first: `pm.help("control")`, `pm.controls.inventory()`, `pm.panels.inspectTree(panelId)`.

## Calls
- **Controls and chrome:** `pm.controls.preset/set/setMany/reset`; `pm.controls.mount` (`"tabBar"`, rows, buttons) on chrome.topBar, bottomBar, leftRail, rightRail, panelHeader.<id> and panel.<id>. `pm.chrome.toolbar.set({ hidden, centered, toolSegments, itemOverrides, hideExtensionItems })`. `pm.chrome.statusBar.set({ visible, hideDefaults })`. `pm.chrome.panelHeaders.set`. `pm.chrome.strings.set({ word: rename })` renames the interface's words everywhere they show. `pm.chrome.timeline.set({ rowHeight, clipRadius, showHeaders, gutterWidth, magneticStyle, columns, showColumnHeaders, showModeSwitch, showTransport, showTimecode, rulerTimecode, trackHeaders, linkedAudio, beatGrid, showFooter })`.
- **Presets:** `pm.controls.preset(id)`, `pm.layouts.applyPreset(id)`, `pm.keymap.setPreset(id)`.
- **Layout, pages, theme, keys:** `pm.layouts` (create, update, activate), `pm.layout` (`fullWidthBottom`, `direction`, `rowGroup`, `pm.layout.tabWith`, `popout`, `close`), `pm.theme.patch` (Tokens, including `colors.clip` and `colors.labels.*`), `pm.keymap`, `pm.timelineUi`.
- **Beyond the stock surfaces:** `pm.extensions.staging()`, then a v4 extension (`timeline.paint`, `tools.register`, `slots.contribute`, `commands.register`, `pm.extensions.fork({ id })`, `pm.panels.replace`), then `pm.extensions.publish()`.
- **Look at it:** `capture_panel("window"|"toolbar"|<panel>)` returns a `path`; `computer_use_panel` uses a panel as a person would.

## When a setting isn't enough
Start with `await pm.ui.tree()`: every node lists its source (built-in or fork) and its `change` routes (setting, mount, fork, or protected). Use them instead of saying something can't be changed. In order:
1. Settings: `pm.chrome.timeline.set` (columns, clipColors, clipColorMode, timecodeSize), `pm.timelineUi.set` (zoom, scroll), `pm.layers.set(id, { labelColor })`.
2. Hide the native item and `pm.controls.mount` your own.
3. Fork the built-in, edit it and publish: `toolbar` (an ordered list of items; macOS still draws it), `status-bar`, `panel-header` (tab text and order), `timeline` (clip fills, bar text, badges, outlines, timecode colour and size: its clipStylesForModel and timecodeStyleForModel), inspector, viewer, assets, color, easing, export, fxbrowser, layer-effects, agent.
4. A new extension panel: `pm.panels.begin(placement, planned)`, `pm.panels.build` for each step until it is ready (or cancelled, with the error). Say where it is.

The top left of the bar: `pm.chrome.home.set({ visible, icon, tooltip, command })` is the Home button, `pm.chrome.projectTitle.set({ visible, showSubtitle, showChevron })` the project's name, `pm.chrome.projectMenu.set({ items, recent, recentCount })` its menu (items: `{ builtin: home|open|newProject|newWindow|recent|rename|revealInFinder|projectHistory|projectSettings|export|close }`, `{ separator: true }` or `{ label, command }`). Project settings are `pm.project.settings.get/set`. The Settings gear always stays at the top right; only its glass can go (`pm.chrome.settingsButton.set({ glass: false })`).

Make related changes in one script (one Undo step). The work is done when a whole-window capture after the last change shows every requested part, never with a list of how the window still differs. Call a part impossible only after the routes above failed, quoting the error.

## Facts
- The person's view, playhead, zoom and selection change through `pm.ui.present(cmd, { ask })`.
- `toolbar.settings`, `settings.*` and `system.*` can't be changed.
- To undo: `pm.controls.reset()`, `pm.chrome.panelHeaders.clear()`, `pm.theme.reset()`, `pm.extensions.publish` with `"removed"`.
