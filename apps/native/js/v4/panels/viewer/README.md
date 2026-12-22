# Viewer built-in v4 panel

The picture and its controls: composition path, zoom, quality, channels and transport (panel `viewer`). The host draws the picture, the gizmos, the comments and the overlays in the surface the panel places.

- `contract.ts`: `ViewerSnapshot`, what the host publishes on the `viewer.chrome` channel. `panel.tsx`: the header, the surface and the transport. `comp-trail.ts`: the path kept when stepping back up through nested compositions.
- `ViewerService` sends each control as the `viewer.chrome.drive` command with the element's id, its argument and the ticket of the snapshot it was drawn from; the host refuses a ticket that is no longer current.
- Play, Loop and the view toggles are the app's own commands, so the menus, the keymap and the timeline header show the same state.
- Keep the `viewer.` ids: the host drives the controls by them.

## Customizing a fork

Call `fork_builtin_extension` with `{"id":"viewer"}` to copy this panel into your extension staging directory. Edit panel.tsx (transport, menus, readouts and overlays); retain the native canvas slots for the live viewer, gizmos and comments.
Use Powermove design tokens for styles, not literal colors or dimensions. Keep `mount.tsx` as the entry and use the shipped `powermove/*` runtime modules; they provide the same exports as the original panel.
Do not edit `.forked-from/` (the rebase baseline). Call `publish_extensions` with `{"extensions":[{"id":"viewer-fork","action":"created","summary":"Customize panel"}]}` to replace the built-in, or action `updated` for later edits. The panel ID and host data remain the same.
