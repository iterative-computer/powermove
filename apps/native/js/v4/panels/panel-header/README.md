# Panel header
The window publishes one private region for each dock group and floating panel.
Each region has its own op-tree; `PanelHeader` authoring controls native tab
labels and order. Keep every `panel-header.tab.<id>` exactly once in
`panel-header.strip`. The shell renders these native tab primitives, retains
panel tools, overflow, menus, close and drag interactions, and clips the actual
tab geometry. Settings and system chrome are not authored regions.

## Customizing a fork

Edit the presentation in `mount.tsx`, keep the documented native bindings, and publish the fork.
