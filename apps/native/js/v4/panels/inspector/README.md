# Properties built-in v4 panel

The properties of the selection, the composition or the active tool, with the layer's effects below them (panel `inspector`).

- `contracts.ts`: `InspectorSnapshot` (the target and its sections of rows) and `Intent`, every action a row can send. `view.tsx`: the sections and each kind of row. `property-menu.ts`: the row's context menu.
- `InspectorSession` follows the `evaluated` publication and leases one host binding per editable row. Fields and scrubs write through their binding; other actions go to the `panel.inspector` command.
- The model decides what applies, what is locked and what a mixed selection shows. The view draws what it is given.
- The effects section is the Effect Controls panel's own view and `EffectsController`.

## Customizing a fork

Call `fork_builtin_extension` with `{"id":"inspector"}` to copy this panel into your extension staging directory. Edit view.tsx (section labels, rows, layout and controls); effect-controls/ contains the embedded effect controls. Keep the host-owned bindings and section identities.
Use Powermove design tokens for styles, not literal colors or dimensions. Keep `mount.tsx` as the entry and use the shipped `powermove/*` runtime modules; they provide the same exports as the original panel.
Do not edit `.forked-from/` (the rebase baseline). Call `publish_extensions` with `{"extensions":[{"id":"inspector-fork","action":"created","summary":"Customize panel"}]}` to replace the built-in, or action `updated` for later edits. The panel ID and host data remain the same.
