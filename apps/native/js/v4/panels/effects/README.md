# Effects built-in v4 panel

The browser of effects, transitions and presets (panel `fxbrowser`).

- `model.ts`: `EffectsModel`, the registry's items and groups, search, scope, recents and collapsed groups. `panel.tsx`: the search field, the scope and the outline. `host.ts`: what the mount supplies.
- The list comes from `effects.registry`, the layer an effect would go on from `effects.target`. Search runs in the worker and the outline draws only the rows on screen.
- Adding sends `effect.add`, `transition.add` or `preset.apply`; `effect.reveal` shows an effect the layer already has. Rows drag onto the timeline and into Effect Controls.
- Recents and collapsed groups are app settings (`pm.fx.recent`, `pm.fx.collapsed`), never part of the project.

## Customizing a fork

Call `fork_builtin_extension` with `{"id":"fxbrowser"}` to copy this panel into your extension staging directory. Edit panel.tsx (browser, search, filter, rows and presets); wire changes through the model and existing commands.
Use Powermove design tokens for styles, not literal colors or dimensions. Keep `mount.tsx` as the entry and use the shipped `powermove/*` runtime modules; they provide the same exports as the original panel.
Do not edit `.forked-from/` (the rebase baseline). Call `publish_extensions` with `{"extensions":[{"id":"fxbrowser-fork","action":"created","summary":"Customize panel"}]}` to replace the built-in, or action `updated` for later edits. The panel ID and host data remain the same.
