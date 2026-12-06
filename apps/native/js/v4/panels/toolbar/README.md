# Window Toolbar

Fork the built-in `toolbar` to edit the ordered array in `mount.tsx`, then publish the extension. The native macOS toolbar draws the controls. Existing native items retain their current behavior, including Home in Title, conditional Tasks and Agent, and protected Settings. Omitted native items disappear; Settings is always restored.

For example, insert `{ id: "snap", kind: "button", label: "Snapping", icon: "magnet", command: "timeline.toggleSnapping", placement: "trailing" }`. Command arguments are an array of JSON values. Toggle/segmented/menu selections and enabled states can be supplied as booleans when publishing, or follow native command availability/checked menu command or current tool using `enabledWhen`/`selectedWhen`. Use `items` for menu rows, grouped buttons or segments. Placement "center" centers an item unless `centered: false`; array order is authoritative. Republish using `env.native("toolbar.declare", items)` (or `ctx.toolbar.declare(items)` in an activate-style fork).

## Customizing a fork

Edit the presentation in `mount.tsx`, keep the documented native bindings, and publish the fork.
