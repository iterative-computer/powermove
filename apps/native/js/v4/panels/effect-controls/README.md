# Effect Controls built-in v4 panel

The selected layer's effects and their parameters (panel `layer-effects`; Properties shows the same view in its effects section).

- `contract.ts`: `Projection`, a window of effect and parameter rows, and the operations a row can send. `panel.tsx`: the stack, the parameter controls and the instrument summaries.
- `EffectsController` subscribes to the projection, leases a host binding for each parameter on screen and sends operations (select, disclose, toggle, reset, remove, reorder, drop, add, paste) as the `panel.effect-controls` command.
- A grade's wheels and curves are summed up as one row here and open in the Color panel.
- `effectMenu` opens the Add Effect menu and `contextMenu` a row's menu; `mount.tsx` supplies both, with focus and spoken announcements.

## Customizing a fork

Call `fork_builtin_extension` with `{"id":"layer-effects"}` to copy this panel into your extension staging directory. Edit panel.tsx (effect groups, labels, parameter rows and add/remove controls); retain native parameter bindings.
Use Powermove design tokens for styles, not literal colors or dimensions. Keep `mount.tsx` as the entry and use the shipped `powermove/*` runtime modules; they provide the same exports as the original panel.
Do not edit `.forked-from/` (the rebase baseline). Call `publish_extensions` with `{"extensions":[{"id":"layer-effects-fork","action":"created","summary":"Customize panel"}]}` to replace the built-in, or action `updated` for later edits. The panel ID and host data remain the same.
