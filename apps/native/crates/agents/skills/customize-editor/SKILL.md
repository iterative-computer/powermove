---
name: customize-editor
description: The calls that change Powermove's interface: controls, chrome, layout, theme, keymap and extensions.
---

# Change the editor

Build custom interfaces directly with targeted layout, theme and control edits, and preserve what wasn't asked about. For a setting read `types ["chrome"]` (or "layout", "theme", "controls"); for a panel or a whole interface, one like another editor included, go straight to build-extensions; to put a saved interface back on, `pm.chrome.interfaces.use(name)` is the whole job. Look at a panel's tree (`pm.panels.inspectTree(panelId)`) only to match or change it.

Make new panels adaptive by default. Use native controls and live theme tokens for colors, spacing and typography. Preserve artwork and user-selected colors. When changing the interface, inspect the workspace and installed extensions first. Keep open user panels accessible and reuse their existing IDs. If a whole-window interface replaces the docks, provide access to those panels within the new interface.

For a named tweak to stock Powermove, use `await pm.chrome.tweaks.list()` and `await pm.chrome.tweaks.mount(name, target, spec)` with a stable root component id on chrome.leftRail, chrome.rightRail, chrome.topBar or chrome.bottomBar. Keep the same id when updating. Each tweak has its own switch in Settings → Interface. Enabling a replacement turns off competing tweaks on its rail.

## Calls
- **Controls and chrome:** `pm.controls.set/setMany/reset`; `pm.controls.mount` (`"tabBar"`, rows, buttons) on chrome.topBar, bottomBar, leftRail, rightRail, panelHeader.<id> and panel.<id>. `pm.chrome.toolbar.set({ hidden, centered, toolSegments, itemOverrides, hideExtensionItems })`. `pm.chrome.statusBar.set({ visible, hideDefaults })`. `pm.chrome.panelHeaders.set`. `pm.chrome.strings.set({ word: rename })` renames the interface's words everywhere they show. `pm.chrome.timeline.set({ rowHeight, clipRadius, showHeaders, gutterWidth, magneticStyle, columns, showColumnHeaders, showModeSwitch, showTransport, showTimecode, rulerTimecode, trackHeaders, linkedAudio, beatGrid, showFooter })`.
- For Liquid Glass, mount a group such as `{id:"review",kind:"glass",children:[{id:"review.label",kind:"label",label:"Review"}]}`. Use `toolbar.leading`, `toolbar.center`, `toolbar.afterAdd` or `toolbar.trailing` with an optional unique suffix for native top bar additions. Use `chrome.topBar` for a custom bar. Remove the group with `pm.controls.unmount(target)`. To keep controls and change their background, set `material` to `"liquidGlass"` or `"flat"` on the control id, or `glass.toolbar` for the native bar. Reset the style to restore defaults.
- **Layout, pages, theme, keys:** `pm.workspace` (create, update, activate), `pm.layout` (`fullWidthBottom`, `direction`, `rowGroup`, `pm.layout.tabWith`, `popout`, `close`), `pm.theme.patch` (Tokens, including `colors.clip` and `colors.labels.*`), `pm.keymap`, `pm.timelineUi`.
- **Beyond the stock surfaces:** `pm.extensions.staging()`, then a v4 extension (`timeline.paint`, `tools.register`, `slots.contribute`, `commands.register`, `pm.extensions.fork({ id })`, `pm.panels.replace`), then `pm.extensions.publish()`.
- For Home, Recents, Trash and Store, read `(await pm.ui.tree()).regions.screens`. Mount components on `screen.<id>`, `screen.<id>.sidebar` or `screen.<id>.content`. To write a complete screen, fork `home`, `recents`, `trash` or `store`, edit ScreenView in `mount.tsx` and publish. Use live state and actions from the fork README. Section-specific forks override Home. Keep native placeholders for any parts that should stay unchanged. Verify with `capture_panel(<screen id>)`.
- **Look at it:** `capture_panel("window"|"toolbar"|<panel>)` returns a `path`; `computer_use_panel` uses a panel.

## When a setting isn't enough
Start with `await pm.ui.tree()`: every node lists its source (built-in or fork) and its `change` routes (setting, mount, fork, or protected). Use them instead of saying something can't be changed. In order:
1. Settings: `pm.chrome.timeline.set` (columns, clipColors, clipColorMode, timecodeSize), `pm.timelineUi.set` (zoom, scroll), `pm.layers.set(id, { labelColor })`.
2. Hide the native item and `pm.controls.mount` your own.
3. Fork the built-in, edit it and publish: `home`, `recents`, `trash`, `store`, `toolbar` (an ordered list of items; macOS still draws it), `status-bar`, `panel-header` (tab text and order), `timeline` (clip fills, bar text, badges, outlines, timecode colour and size: its clipStylesForModel and timecodeStyleForModel), inspector, viewer, assets, color, easing, export, fxbrowser, layer-effects, agent.
4. A whole interface (another editor's window, a mockup tool, a one-button recorder) is one extension that owns the window (`"contributes": ["window"]`), never parts swapped into Powermove's docks: build it, publish it, `pm.chrome.window.set({ panel: "<extension id>" })`. `<Viewer>` puts the live picture in it, `panel: null` ends it.
5. A new extension panel: `pm.panels.begin(placement, planned)`, `pm.panels.build` for each step until it is ready (or cancelled, with the error).

The top left of the bar: `pm.chrome.home.set({ visible, icon, tooltip, command })` is the Home button, `pm.chrome.projectTitle.set({ visible, showSubtitle, showChevron })` the project's name, `pm.chrome.projectMenu.set({ items, recent, recentCount })` its menu (items: `{ builtin: home|open|newProject|newWindow|recent|rename|revealInFinder|projectSettings|export|close }`, `{ separator: true }` or `{ label, command }`). Project settings are `pm.project.settings.get/set`. The Settings gear always stays at the top right; only its glass can go (`pm.chrome.settingsButton.set({ glass: false })`).

Make related changes in one script (one Undo step). The work is done when a whole-window capture after the last change shows every requested part, never with a list of how the window still differs. Call a part impossible only after the routes above failed, quoting the error.

## Facts
- Name what you made: `pm.chrome.name.set("Edit Desk")`; Settings > Mods & Extensions lists it so.
- What you change belongs to the open project. Switched on there, or with Use in All Projects, it is every project's: say so when they want it everywhere, never claim it is.
- Powermove's own look is the default for anything you make: tokens, type, controls, spacing, light and dark. Named another editor ("like Premiere"), its look wins, everywhere.
- The top bar is for getting around: Home and the project's name with its menu, the main pages, one main action.
- The person's view, playhead, zoom and selection change through `pm.ui.present(cmd, { ask })`.
- `toolbar.settings`, `settings.*` and `system.*` can't be changed.
- To undo: `pm.controls.reset()`, `pm.chrome.panelHeaders.clear()`, `pm.theme.reset()`, `pm.extensions.publish` with `"removed"`.
