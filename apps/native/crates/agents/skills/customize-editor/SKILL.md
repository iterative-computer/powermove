---
name: customize-editor
description: Change any part of the Powermove editor safely (workspace, panels, toolbar, menus, keys, looks, a built-in's own code), with a test and a way back.
---

# Customize the editor

Every surface is an extension. Pick the lightest change that does the job, in this order:

1. **Data** (no code, reversible from the app):
   - Workspace: `pm.ui.read("workspace")`, change the docks, write it back with one `pm.ui.place("workspace", layout)`. It saves a new named workspace; the old one stays in Window ▸ Workspace.
   - One panel: `pm.ui.place(id, "open" | "focus" | "close" | { dock, index, size })`.
   - Keys: `pm.ui.bind("shift+b", commandId)`. Find ids with `pm.ui.read("commands")`. The person's other keys stay; a key they had elsewhere moves.
2. **A new extension beside the surface** (preferred for anything visual or new):
   - toolbar button: `toolbar.contribute({ id, label, icon, onClick: () => ctx.workspace.runCommand("split") })`;
   - menu item: `menuBar.contribute` / `menus.contribute`; palette command and key: `commands.register({ id, title, key }, run)`;
   - look: `themes.register({ id, title, tokens })` + `themes.activate(id)`; timeline geometry: `timeline.chrome({ rowHeight: 22–48, clipRadius })`; clip marks: `timeline.paint`;
   - a panel: `pm.panels.begin` → write it → publish → `pm.panels.build({ event: "ready", panelId })`;
   - live UI inside a built-in: `slots.contribute("timeline.toolbar" | "panel:<id>.top" …, Component)`.
   `pm.ui.surfaces()` names the API that reaches each surface (`extend`).
3. **Fork a built-in** only when 1 and 2 can't: `pm.extensions.fork({ id: "timeline" })` copies its source into the stage as `timeline-fork`.

## The loop (every code change)

1. `start_session` with `includeExtensionStaging: true`; write only in `stagingDirectory`, one folder per extension (folder name = manifest id, `apiVersion: 4`). Read `api/EXTENSIONS.md` and `api/v4/builtin.ts` first.
2. Publish: `pm.extensions.publish({ extensions: [{ id, action: "created" | "updated", summary }] })`. It compiles, scans for secrets and runs the extension once in a throwaway runtime; on failure it says what to fix and keeps your files.
3. Test it in the app: `pm.ui.read(id)` / `pm.ui.surfaces()` for the new item, `capture_panel` for a panel, `render_frames` for a look. Say what you could not check.
4. Roll back when it's wrong:
   - the person can use **Undo Extension Change** in the command palette (the result's `changeSetId`);
   - or delete the folder in staging and publish it as `removed` (a removed fork brings the built-in back);
   - a workspace change: switch back in Window ▸ Workspace, or write the earlier layout you read.
5. After an app update, a stale fork: `pm.extensions.rebase({ id: "timeline-fork" })`, resolve `conflicts`, publish as `updated`.

## Rules

- Workspace, panels, keys, looks and extensions are yours to change when they serve the person's request. Say what you changed and where.
- The person's playhead, playback, viewer zoom and selection are theirs. Act on them only when they explicitly ask ("play it from the top", "show me the colour panel", "zoom the timeline to the cut"): `pm.ui.present(command, { ask: "<their words>" })`. It runs only in an in-app run they started and is logged in the run.
- Settings is reserved for Powermove: read it with `pm.ui.read("settings")`; the keymap is the only part you write.
- Never put credentials in extension source; declare `vars`.
