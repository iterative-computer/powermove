# Window Toolbar

Fork the built-in `toolbar` to edit the ordered array in `mount.tsx`, then publish the extension. The native macOS toolbar draws the controls. Existing native items retain their current behavior, including Home in Title, conditional Tasks and Agent, and protected Settings. Omitted native items disappear; Settings is always restored.

For example, insert `{ id: "snap", kind: "button", label: "Snapping", icon: "magnet", command: "timeline.toggleSnapping", placement: "trailing" }`. Command arguments are an array of JSON values. Toggle/segmented/menu selections and enabled states can be supplied as booleans when publishing, or follow native command availability/checked menu command or current tool using `enabledWhen`/`selectedWhen`. Use `items` for menu rows, grouped buttons or segments. Placement "center" centers an item unless `centered: false`; array order is authoritative. Republish using `env.native("toolbar.declare", items)` (or `ctx.toolbar.declare(items)` in an activate-style fork).

Set `material: "liquidGlass"` or `material: "flat"` on a native or custom item to add or remove its glass. Omit the field to follow the system default. Settings and spacers do not accept materials. A workspace can override an item with `pm.controls.set("toolbar.snap", { material: "flat" })`.

To add a group without replacing native items, use a named mount in the leading, center, afterAdd or trailing zone. The same component tree works in panels, headers, screen mounts, status slots and custom chrome.

```ts
await pm.controls.mount("toolbar.trailing.review", {
  id: "reviewGroup", kind: "glass", style: { shape: "capsule" },
  children: [{ id: "reviewSnap", kind: "button", variant: "quiet",
    label: "Snap", command: "timeline.toggleSnapping" }]
}, "append");
```

Use `pm.controls.set("reviewGroup", { material: "flat" })` to keep the button without glass, `pm.controls.reset("reviewGroup")` to restore the glass, or `pm.controls.unmount("toolbar.trailing.review")` to remove the group.

## Customizing a fork

Edit the presentation in `mount.tsx`, keep the documented native bindings, and publish the fork.
