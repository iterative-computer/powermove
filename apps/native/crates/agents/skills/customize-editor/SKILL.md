---
name: customize-editor
description: Change any part of the Powermove editor safely (workspace, panels, toolbar, menus, keys, looks, a built-in's own code), with a test and a way back.
---

# Customize the editor

Every surface is an extension. Good: the lightest change that does the job, tested, with a way back.

## Pick the lightest change
1. **Data**, no code:
   - workspace: `pm.ui.read("workspace")`, change the docks, write it back with `pm.ui.place("workspace", layout)` (a new named workspace; the old one stays in Window ▸ Workspace);
   - one panel: `pm.ui.place(id, "open" | "focus" | "close" | { dock, index, size })`;
   - keys: `pm.ui.bind("shift+b", commandId)`, ids from `pm.ui.read("commands")`;
   - a studio: `extensions: [ids]` in the placed layout turns them on while it is active.
2. **A new extension beside the surface** for anything visual or new: a toolbar button, a menu item, a command with a key, a theme, timeline chrome, a panel (`pm.panels.begin`), or live UI in a built-in's slot. `pm.ui.surfaces()` names the API that reaches each surface.
3. **Fork a built-in** only when 1 and 2 can't: `pm.extensions.fork({ id: "timeline" })`.

## The loop for code
1. Start the session with extension staging, write only in the staging folder, one folder per extension (folder name = manifest id). Read `api/EXTENSIONS.md` and `api/v4/builtin.ts` first.
2. Publish: `pm.extensions.publish({ extensions: [{ id, action: "created", summary }] })`. It compiles, scans for secrets and runs the extension once; on failure it says what to fix.
3. Test it: `pm.ui.read(id)`, `pm.ui.surfaces()`, or the capture_panel tool with `"window"` or `"toolbar"` (its `path` is the image). Say what you could not check.
4. Roll back when it's wrong: Undo Extension Change in the command palette, or publish the folder as removed. After an app update, `pm.extensions.rebase({ id })` a stale fork.

## Rules
- Workspace, panels, keys, looks and extensions are yours to change when they serve the request. Say what you changed.
- Restyle the shell or switch studios only when the person asks; otherwise Powermove keeps its own look.
- The person's playhead, playback, zoom and selection are theirs. Act on them only when asked: `pm.ui.present(command, { ask: "<their words>" })`.
- Settings belong to Powermove. Read them with `pm.ui.read("settings")`; the keymap is the only part you write.
- Never put credentials in extension source.
