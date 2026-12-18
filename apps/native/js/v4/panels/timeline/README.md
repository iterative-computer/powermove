# Timeline built-in v4 panel

The layer outline, the header and the tabs of the timeline (panel `timeline`). The lanes, clips, keyframes, ruler and playhead are drawn by the native surface the panel places as `timeline:surface`; pointer, wheel and drop gestures over it run there.

- `model.ts`: `TimelineFrame`, what one read of the model gives the view, and `Intent`, everything the view can ask for. `actions.ts`: the native surface's own drags and field edits. `panel.tsx`: the view.
- `TimelineSession` reads `timeline.frame` for the rows on screen and reads it again when the host publishes a change. The view keeps no copy of the project.
- Intents go to the `panel.timeline` command. Menus (graph options, tab, parent) take their rows from `panel.timeline.menu` and open with `contextMenu`.
- `clipStylesForModel` and `timecodeStyleForModel` in `panel.tsx` are for forks: return exact clip fills, bar text, badges and outlines by layer id, and the timecode's colour and size; the native surface draws them.
- Keep the `timeline:` ids: the host finds the header, the outline and the surface by them.

## Customizing a fork

Call `fork_builtin_extension` with `{"id":"timeline"}` to copy this panel into your extension staging directory. Edit panel.tsx (header, layer rows, columns, and clip/graph controls); keep the native timeline surface and host commands for actual editing.
Use Powermove design tokens for styles, not literal colors or dimensions. Keep `mount.tsx` as the entry and use the shipped `powermove/*` runtime modules; they provide the same exports as the original panel.
Do not edit `.forked-from/` (the rebase baseline). Call `publish_extensions` with `{"extensions":[{"id":"timeline-fork","action":"created","summary":"Customize panel"}]}` to replace the built-in, or action `updated` for later edits. The panel ID and host data remain the same.
