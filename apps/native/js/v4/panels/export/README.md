# Export built-in v4 panel

The export window: settings, destination, progress and the render queue (panel `export`).

- `spec.ts`: formats, profiles, choices and their copy. `model.ts`: `ExportModel`, the options being edited, the plan and the current run. `panel.tsx`: the sheet. `settings.tsx`: its settings. `group.tsx`: the cards and rows they are made of: AppKit shows them in Settings' own form (`export_form.rs`), so they carry `metadata.settingsLayout` and no styles. `queue.tsx`: the queue page. `trigger.tsx`: the toolbar button.
- The host publishes the project's facts and the run on the `project` query's `export` channel. Every change asks for a new `export.plan`; the plan says what will be written and what stops it.
- Commands: `export.begin`, `export.cancel`, `export.retry`, `export.without`, `export.reveal`, `export.destination.choose`, `export.preset.save`, `export.reset`, `export.queue.add`, `export.queue.list`, `export.queue.action`, `export.dismiss`.
- In a shared project `ask` says who else could render it and how the last one asked for goes: `export.ask` asks, `export.ask.press` is a button of its line.
- `send` says which review links the composition can go to and what stands in the way: `export.send` freezes the edit and sends it, `export.send.press` is a way out. `link.ts`: what the person set. `link-page.tsx`: its rows; every other setting stays. The video is a job of the queue that starts by itself.
- The engine writes the file. The panel never claims a result the host has not published.

## Customizing a fork

Call `fork_builtin_extension` with `{"id":"export"}` to copy this panel into your extension staging directory. Edit panel.tsx and queue.tsx (export settings, labels, layout and queue presentation); keep the model and host operations for actual export.
Put settings in `Group`, `Row` and `More` with the kit's controls inside `export.options`; elsewhere use Powermove design tokens for styles, not literal colors or dimensions. Keep `mount.tsx` as the entry and use the shipped `powermove/*` runtime modules; they provide the same exports as the original panel.
Do not edit `.forked-from/` (the rebase baseline). Call `publish_extensions` with `{"extensions":[{"id":"export-fork","action":"created","summary":"Customize panel"}]}` to replace the built-in, or action `updated` for later edits. The panel ID and host data remain the same.
