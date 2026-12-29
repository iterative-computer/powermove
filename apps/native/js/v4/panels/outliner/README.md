# Outliner built-in v4 panel

## Customizing a fork

Call `fork_builtin_extension` with `{"id":"outliner"}` to copy this panel into your extension staging directory. Edit panel.tsx (rows, marks, labels and layout) and model.ts (which rows show); keep the `outliner.state` reads and the `panel.outliner` actions.
Use Powermove design tokens for styles, not literal colors or dimensions. Keep `mount.tsx` as the entry and use the shipped `powermove/*` runtime modules; they provide the same exports as the original panel.
Do not edit `.forked-from/` (the rebase baseline). Call `publish_extensions` with `{"extensions":[{"id":"outliner-fork","action":"created","summary":"Customize panel"}]}` to replace the built-in, or action `updated` for later edits. The panel ID and host data remain the same.
