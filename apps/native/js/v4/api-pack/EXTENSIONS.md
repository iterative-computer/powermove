# Extending Powermove

Make new panels adaptive by default. Use native controls and live theme tokens for colors, spacing and typography. Preserve artwork and user-selected colors. When changing the interface, inspect the workspace and installed extensions first. Keep open user panels accessible and reuse their existing IDs. If a whole-window interface replaces the docks, provide access to those panels within the new interface.


You can add a panel or replace a built-in panel by writing and publishing an
extension. Powermove loads the extension while it runs.

Writing a panel? [PANEL-API.md](PANEL-API.md) is all of it on two pages (also
`types: ["panel-api"]` in `run_script`). This guide is the reference behind
it: search it for what you need instead of reading it through.

For composition work, see [Leave the project ready for hand editing](HANDOFF.md).

## Start a new panel in its workspace slot

Before writing a new panel, read `pm.layout.get()` (or `pm.panels.layout()`) inside `run_script`, choose a sensible location,
and call `pm.panels.begin` with `title`, `placement` and optional `planned` controls
(`{kind, label}`). Placement is `{dock: "left" | "right" | "bottom"}`,
`{beside: "panel-id"}` or `{tab_in: "panel-id"}`. Unsupported locations, including
`{dock: "floating"}`, fall back to the right dock. Use the returned placement in
your chat explanation and keep the returned `build_id`.

Send `pm.panels.build({ build_id, event: "plan", row, kind, label })` when planning a
control and `event: "commit"` only after committing its code or definition.
These events drive the slot's Light sketch animation. Publish normally, then
send `pm.panels.build({ build_id, event: "ready", panelId: "registered-panel-id" })`.
The slot hands off after the panel's first committed render. Do not separately
open or dock the finished panel: the reserved slot becomes that panel. On failure
or cancellation send `event: "error"` or `event: "cancel"` to close the slot.
This applies to both native generated panels and extension/webview panels.

## The loop

1. Call `pm.extensions.staging()` in `run_script` to get
   `stagingDirectory`, a private copy of the user's extensions, and
   `apiPackDirectory`, the authoring guides and types. Nothing in the staging
   folder runs until you publish.
2. Write or edit one folder per extension in `stagingDirectory`, with your own
   file tools or `pm.extensions.write`. The folder name
   is the manifest `id`.
3. Call `pm.extensions.publish` in `run_script` with every folder you changed:
   `{ extensions: [{ id: "hello-panel", action: "created", summary: "..." }] }`.
   `action` is `created`, `updated` or `removed`. Powermove checks your report
   against the files, scans for credentials, compiles each extension and runs
   it once in a throwaway runtime. It also compiles the registered effect shaders.
   If a check fails, Powermove keeps your staged files and reports what to fix.
4. On success the extensions are live in every open window within a second.
   The result's `changeSetId` names this change; the user can undo it with
   **Undo Extension Change** in the command palette. The result also has a fresh
   `stagingDirectory` for the next change.

Verify on screen with `pm.layout.get()`, `pm.panels.state()`, `capture_panel` or `render_frames`
when available, and say honestly what you could not check.

## Customize the editor

`pm.ui.surfaces()` lists every surface (panels, viewer, timeline, toolbar,
status bar, menus, keymap, workspace, themes) with what you can do to it and
the extension API that reaches it (`extend`). Use the lightest change:

1. Data & programmatic control via `run_script` (no code, immediately reversible):
   - **Tools & creation defaults**: `pm.tools.get()`, `pm.tools.set(tool, opts?)`,
     `pm.tools.getDefaults(kind)`, `pm.tools.setDefaults("text" | "shape" | "pen", defaults)`
     for pre-placement settings. Never tell the user tool creation settings are internal or require a native change.
   - **Workspaces**: `pm.workspace` (`list`, `get`, `activate`, `create`,
     `update`, `rename`, `duplicate`, `delete`, `reset`, `exportJson`, `importJson`).
     Build custom interfaces with targeted layout, theme and control edits.
   - **Dock & floating layout**: `pm.layout` (`get`, `set` including `fullWidthBottom`,
     `movePanel`, `tabWith`, `setSizes`, `collapse`, `maximize`, `open`, `close`,
     `popout`, `dockFloating`), or `pm.ui.place("workspace", layout)` / `pm.ui.place(panelId, placement)`.
   - **Theme, chrome & keymap**: `pm.theme` (`get`, `setMode`, `patch`, `applyCss`, `reset`),
     `pm.chrome` (`toolbar`, `panelHeaders`, `statusBar`, `timeline`),
     `pm.keymap` (`get`, `bind`, `unbind`, `conflicts`, `set`) or `pm.ui.bind("shift+b", commandId)`.
   - **Viewport, timeline UI & fonts**: `pm.viewport.get/set`, `pm.timelineUi.get/set`, `pm.fonts.list()`.
   - **Panels & slots**: `pm.panels` (`listRegistered`, `replace`, `restore`, `slots`, `state`, `interact`, `pointer`).
2. A new extension beside the surface: `toolbar.contribute({ id, label, icon,
   onClick: () => ctx.workspace.runCommand("split") })`, `menuBar.contribute`,
   `commands.register({ id, title, key }, run)`, `themes.register` +
   `themes.activate`, `timeline.chrome({ rowHeight })`, `timeline.paint`,
   `slots.contribute`, `slots.inspectorSection` (`inspector.section:*`), a new panel.
3. A fork of a built-in (below), when 1 and 2 can't.

Test what you published (`pm.ui.surfaces()`, `capture_panel`,
`render_frames`) and keep the way back: **Undo Extension Change**, or delete the
folder and publish it as `removed`. The person's playhead, playback, viewer
zoom and selection stay theirs: act on them only on an explicit ask, with
`pm.ui.present(command, { ask })`.

## Built-in effects

The read-only [builtin-effects.json](builtin-effects.json) lists the built-in
effects, with their ids, parameters, passes, and GLSL. See
[v3/EXTENSIONS.md](v3/EXTENSIONS.md#built-in-effect-reference) for examples and
the shader authoring contract. The Effects browser panel's fork id is `fxbrowser`.

## Manifest

```json
{ "id": "hello-panel", "name": "Hello", "version": "1.0.0", "apiVersion": 4,
  "entry": "index.tsx", "author": "agent" }
```

- `id`: 2–64 characters, `a-z`, `0-9`, `-`. `version`: `x.y.z`.
- `apiVersion` 4 is the native API below. Versions 1–3 are the shipped
  extension API, documented in `v3/EXTENSIONS.md` with its types in `v3/`
  (Svelte panels, effects, transitions, layer types, commands, keybindings,
  menus, themes, status items). They load and publish the same way. Use them
  for legacy effects, or register the same EffectDefinition with
  `effects.register(definition)` in v4 `activate({ effects })`. Export `view` or
  `mount` only when the extension also needs a dockable panel. Registration
  returns a disposer and parameters use the native keyframe controls.
  Effect definitions can declare `viewerHandles` for points, lines, angles,
  radii and rectangles. See **Viewer handles** in `v3/EXTENSIONS.md` for
  bindings and shader-layer examples.
- `replaces`: built-in ids this extension draws in place of (forks).
- `contributes`: what it brings, for Settings and the Store. `["window"]` says
  its view is a whole-window interface: see **Take the whole window**.
- Credentials never go in source: declare `vars` and read them at runtime.

## A v4 extension

The entry is TypeScript/TSX and exports one or more of:

- `view()`: a component. It becomes a panel named after the manifest, listed
  in the Window menu. See `samples/hello-panel`.
- `mount(env)`: the full panel entry that built-in panels use. `env` is
  `BuiltinEnv` in `v4/builtin.ts`: the host client (`env.host`: queries,
  subscriptions, undoable `edit`/`command`), `env.native` operations of the
  panel, `env.platform` requests (menus, focus), `env.root()` for a surface,
  and all extension APIs below. Return `{ root, dispose, settle?, show?, publish? }`.
- `activate(ctx)`: runs on load (and works on its own for headless/chrome/tool/effect
  extensions with no `view()` or `mount()`). `ctx` exposes:
  `{ host, id, hot, api, commands, themes, menus, overlays, timeline, effects, transitions, layers, toolbar, statusBar, panelHeader, menuBar, tools, slots, ui, events, workspace, dialogs, fs, storage, net, clipboard, media, shell }`.

### Update-safe API contract

Check `api.version`, `api.capabilities`, or `api.has("fs")` for feature detection.
The v4 API is strictly additive across app releases. Prefer composable hooks
(`slots.contribute`, `panelHeader.contribute`, `toolbar.contribute`, `menuBar.contribute`,
`tools.register`, `menus.contribute`, `commands.register`, `themes.register`) over
forking built-in panels so extensions never need updating when Powermove updates.
Built-in forks (`replaces: [...]`) are also automatically 3-way rebased on app updates
against `.forked-from/` when upstream changes do not overlap your edits; if a true
conflict exists, your working fork is preserved untouched.

### Take the whole window

`pm.chrome.window.set({ panel: "<your extension id>" })` draws one extension
panel as the entire window: no docks, tools or status bar. The person's own
layout waits untouched. In Settings > Mods & Extensions the person turns yours
off, on in every project, or on in this one alone (the one place to roll back;
don't add your own).

Declare it in the manifest with `"contributes": ["window"]`. Wherever the
extension is installed, Settings then offers it beside the person's other
interfaces, under the extension's name and without a script; it takes the window
only when they choose it. An interface that is not declared works as well, but
only the script that made it can show it first.

```tsx
import { Viewer } from "powermove/components";

<div style={{ display: "flex", flexGrow: 1, minHeight: 0, paddingTop: 52 }}>
  <Viewer fit="contain" inset={24} style={{ borderRadius: { token: "metrics.panel_radius" } }} />
  <div style={{ width: 280 }}>{/* controls that run real commands */}</div>
</div>
```

- `Viewer` is the live composition, drawn and played by the engine, with the
  viewer's handles (`tools={false}` for the picture alone). The panel's
  background shows around it and children draw over it. `fit="cover"` fills the
  slot and crops. A window has one picture: the first `Viewer` has it, and in a
  docked panel only while the built-in viewer is closed.
- `<Panel id="timeline" style={{ height: 300 }} />` is one of Powermove's own
  panels (`timeline`, `inspector`, `assets`, `fxbrowser`, `mixer`, `scopes`,
  `agent`…) or another extension's, wherever you put it and as large: the same
  one as in the docks, with its keys, menus and drags. `header={false}` leaves
  its title row out. Each once per window; the timeline wants 700 points or
  more across. Settings keeps its own window.
- What you change in an extension that already runs shows when your script
  ends. A change that does not compile leaves the version before it running.
- Keep Powermove's style: `powermove/ui`, `powermove/components` and tokens.
- The top 52 points are the title bar. The app keeps Home and the project's
  name with its menu at the left, the Agent and Settings at the right. Put
  the interface's own pages and its one main action between them.
  `navigation: false` removes Home and the project's name for an interface that
  draws both itself.

### Build a whole panel of your own: draw, edit, skim

Nothing stops an extension from replacing a built-in panel with one that
looks and behaves like another editor's (`pm.panels.replace("timeline", id)`
puts yours in its place). The pieces:

- **Draw anything.** `<canvas ops={[…]} />` paints a flat list of operations
  in the canvas's own points, in order: `rect` (x, y, w, h, fill, stroke,
  lineWidth, radius), `line` (x1, y1, x2, y2, color, width), `path` (points
  [[x, y]…], fill, stroke, width, closed), `text` (x, y, text, color, size,
  weight, w, align, mono), `image` (x, y, w, h, `asset` (a media id: its
  poster; with `time`, the frame that many seconds into it, a quarter-second
  apart, for skimming a clip) or `resource`), `strip` (x, y, w, h, `asset`, from, to: the media's
  filmstrip tiled across, as a timeline draws a clip) and `group` (x, y, w, h,
  clip, ops: its operations placed from its corner). Colours are `#rrggbb`,
  `#rrggbbaa` or a token name (`colors.accent`); `opacity` on any. Types:
  `DrawOp` in `v4/schemas.ts`.
- **Size.** A canvas with `onResize` is told its size (`value: { width,
  height }`) when first laid out and whenever it changes: lay out to it.
- **Hit-test it yourself.** The canvas's `onPointerDown`, `onPointerMove`
  (while pressed, and while hovered with `onPointerEnter`), `onPointerUp`,
  `onDoubleClick`, `onWheel` and `onContextMenu` events carry
  `value: { x, y, width, height }`: where in the canvas, in its points.
  A press captures the pointer until its release.
- **Edit with everything agents can.** `host.apply(label, commands)` runs
  pm.edit's typed commands (`set_layer`, `edit_timing`, `add_layer`,
  `delete_layers`, `reorder_layer`, `set_content`, `set_property`, …: the
  `Command` union in the agent's script types) as one undoable transaction.
  `edit_timing` makes a timeline's clip edits: `move` (delta), `moveTo` and
  `moveEndTo` (time), `trimIn` and `trimOut` (time; the source follows),
  `slip` (sourceIn), `rippleTrim` (edge, time), `split` (time, newId),
  `removeRange` (start, end, close), `track` (`lanes: { id: n }` or `track`
  for `targets`; 0 is the first video track), `roll`, `slide`, `speed`;
  `targets` acts on several clips at once.
- **Live edits.** A drag is a gesture: `const g = await host.beginGesture(label)`,
  then `host.stepGesture(g, commands)` as the pointer moves (each step
  replaces the last, so give the whole edit from where the drag began, in
  absolute times), then `host.commitGesture(g)` (one Undo step) or
  `host.cancelGesture(g)`. The viewer shows each step. Pointer moves can
  arrive after a fast release: step to the release's own position before
  committing.
- **Your own data on clips.** `set_content` with `patch: { ext: { "<your id>":
  {…} } }` keeps data on a layer (storylines, connections, roles, ratings)
  through undo, save, split and copy; `null` removes it. Powermove ignores it,
  so the project plays the same without your extension. On media, the same
  with `{ type: "set_media_ext", asset, ext: { "<your id>": {…} } }`
  (ratings, keywords, favourites: undoable, saved with the project).
  `host.query("project")`
  returns each layer's `ext`, `start`, `end`, `track`, `sourceIn`, `speed`,
  `content.asset` and `effects` (each with `params`: its settings as stored,
  each a value `v` and keyframes `kf`).
- **Read any value.** `host.values([id, …], { paths?, time? })` gives layers'
  properties as they are at the playhead, by the paths `set_property` writes,
  3D ones included (`camera.fov`, `light.intensity`, `position.z`):
  `{ layers: { id: { path: { value, keyframes? } } } }`. Read again on
  `events.on("document" | "time", …)` so your sliders show what is true.
- **Waveforms.** `host.waveform(asset, from, to, count)` gives an asset's
  sound as `count` peaks (0–1) across media seconds `from`–`to` (a clip's
  `sourceIn` to `sourceIn + duration × speed`): draw them as a `path`. It
  answers `{ pending: true }` while the audio is read: ask again shortly.
- **Drag between panels.** An item lifts after the drag threshold from a
  node with `onDragStart` and `metadata={{ item: "<what>", dragLabel: "<name>" }}`
  (a browser's clip card). A node with `data-pm-drop="items"` and `onDragOver`
  / `onDrop` (your timeline's canvas) takes items from any panel: each
  event's `value` is `{ x, y, item, label, panel }`, `x` and `y` in its own
  points. Draw the insertion point on `dragover`; edit on `drop`.
- **Select.** `host.select(ids, add?)` selects clips by id, as clicking
  them does; `host.query("selection")` reads it.
- **Talk to your other extensions.** `messages.send(channel, data)` reaches
  every extension listening with `messages.on(channel, (data, from) => …)`,
  at once: a browser telling a timeline to append, a key extension telling a
  panel to act. Never poll files or timers for this.
- **The playhead.** `events.on("time", ({ time, playing }) => …)` is told
  where the playhead is about thirty times a second while it moves, and
  wherever it lands when stopped; `events.on("playback", …)` when playback
  starts and stops. Never poll for them.
- **Skim.** `viewer.skim(time)` shows the frame at a time without moving the
  playhead, as a skimmer does; `viewer.skim(null)` lets go. Skimming is the
  person's choice, shared with View ▸ Skimming: `viewer.skimming()` reads
  `{ skimming, audioSkimming }`, `viewer.setSkimming({ skimming })` changes it
  (bind your skimming key to it), and `events.on("skimming", …)` hears every
  change, the menu's included. Draw your skimmer only while it is on.
- **Keys.** `commands.register({ id, title, key }, run)` binds your own
  commands; `pm.keymap` and `pm.ui.bind` rebind the built-in ones.

### Chrome & UI integration (Layers 1–3)

Settings is reserved for Powermove. Extensions cannot replace the Settings
panel, modify its toolbar or header, contribute to its slots, or add items
to its context menus. Header actions targeting `"*"` apply to eligible panels.

`ui.surfaces()` returns the supported toolbar targets and zones, status bar
targets and sides, slot names, context menu locations, replaceable panel IDs,
and excluded surfaces. Registration and modification methods below return a
disposer. Calling it removes that registration or patch. Powermove also removes
the extension's contributions when its realm closes.

- **Commands**. `commands.register({ id, title, key }, run)` adds a command
  to the palette and optionally binds a key.
- **Window toolbar**. `toolbar.contribute({ id, label?, icon?, tooltip?, active?, badge?, zone?, order?, variant?, disabled?, menu?, group?, stateKey?, onClick? })`
  adds a button. Leave `label` out for an icon-only button (the `tooltip`
  names it). Items with the same `group` draw together as one capsule of
  segments, as Final Cut and Resolve cluster theirs. `stateKey:
  "panels.<id>"` lights the button while that panel is in the window. Supply `onClick`, `menu`, or both. The default zone is
  `"after-add"` and the default order is `0`. Other zones are `"leading"`,
  `"center"`, and `"trailing"`. Variants are `"default"`, `"accent"`, and
  `"subtle"`. Use SF Symbol names for icons.
  - Dropdown entries use `{ id?, label, icon?, key?, checked?, disabled?, separator?, submenu?, run? }`.
    Nested menus use the same descriptor. `run` handles selection.
  - `toolbar.modify(target, { hidden?, label?, icon?, tooltip?, badge?, order? })`
    patches `"title"`, `"tools"`, `"add"`, `"tasks"`, `"sync"`, `"agent"`, `"export"`, or `"panelLibrary"`.
    `"tools"` also takes `segments`: one to eight of `"toolSelect"`, `"toolAnchor"`,
    `"toolShape"`, `"toolPen"`, `"toolText"`, `"toolHand"`, `"toolZoom"`, `"toolRotate"`,
    in order (stock shows the first five).
  - `toolbar.contributeAddItem({ id, label, icon?, section?, tooltip?, onClick })`
    adds an item to the `+` menu.
  - To change the toolbar itself, fork built-in `toolbar`, edit its ordered
    `ToolbarDeclarationItem[]` in `mount.tsx`, and publish. Only that realm
    can call `toolbar.declare(items)` (or `env.native("toolbar.declare", items)`).
    Native items use `kind: "builtin:<id>"`; other kinds are `button`,
    `toggle`, `segmented`, `menu`, `label`, `space`, `flexibleSpace`,
    and `group`. Button actions use `command` and optional JSON `args`.
    Supply `items` for group/menu actions, `enabled`/`selected` booleans
    or `enabledWhen`/`selectedWhen` command IDs for native state bindings.
    AppKit draws the toolbar and Settings is always preserved.
- **Status bar**. `statusBar.contribute({ id, side, text, order?, icon?, tooltip?, tone?, clickable?, onClick? })`
  adds an item on the `"left"`, `"center"`, or `"right"`. Tones are
  `"default"`, `"accent"`, `"warning"`, and `"danger"`. An `onClick` callback
  makes the item clickable unless `clickable` is false.
  `statusBar.modify(target, { hidden?, text? })` patches `"state"`, `"offline"`,
  `"dimensions"`, or `"workspace"`.
- **Panel headers and tabs**. `panelHeader.contribute(panelId, { id, label?, icon?, tooltip?, active?, onClick })`
  adds a trailing header action. `panelHeader.modify(panelId, { title?, icon?, badge?, hidden? })`
  patches the header and tab presentation.
- **macOS menu bar**. `menuBar.contribute(menuName, items)` appends items to an
  existing menu such as `"File"` or creates a new top-level menu. Use `"-"`
  for separators, or `{ label, key?, checked?, disabled?, submenu?, run? }`
  for entries.
- **Live UI slots**. `slots.contribute(slot, Component)` publishes a live
  Preact component. The named slots are below. Use `panel:<panelId>.top` or
  `panel:<panelId>.bottom` for a specific panel. Generic panel IDs can contain
  ASCII letters, digits, hyphens, underscores, and dot-separated segments.

| Surface | Slots |
| --- | --- |
| Toolbar | `toolbar.leading`, `toolbar.center`, `toolbar.trailing` |
| Status bar | `statusBar.left`, `statusBar.center`, `statusBar.right` |
| Viewer | `viewer.hud`, `viewer.top`, `viewer.bottom`, `viewer.controls.left`, `viewer.controls.right` |
| Timeline | `timeline.toolbar`, `timeline.footer`, `timeline.header`, `timeline.top`, `timeline.bottom` |
| Properties | `inspector.header`, `inspector.top`, `inspector.bottom`, `inspector.section:<id>` (non-destructive inline section via `slots.inspectorSection`) |
| Project and effects | `assets.toolbar`, `assets.top`, `assets.bottom`, `effects.top`, `effects.bottom`, `layerEffects.top`, `layerEffects.bottom` |
| Agent, easing, outliner, color, export | `agent.toolbar`, `agent.top`, `agent.bottom`, `easing.top`, `easing.bottom`, `outliner.top`, `outliner.bottom`, `color.top`, `color.bottom`, `export.top`, `export.bottom` |
| Windows | `home.header`, `home.top`, `home.bottom`, `panelLibrary.top`, `panelLibrary.bottom`, `welcome.top`, `welcome.bottom`, `store.top`, `store.bottom` |

- **Context menus**. `menus.contribute(location, (ctx) => items)` accepts
  `"panel:context"`, `"layer:context"`, `"timeline:context"`, `"viewer:context"`,
  `"assets:context"`, `"inspector:context"`, `"effects:context"`, `"home:context"`,
  `"toolbar:context"`, `"statusBar:context"`, and the existing `"titlebar:right"`.
  Use `"-"` for a separator, `{ header }` for a section heading, or
  `{ label, kb?, on?, disabled?, submenu?, run? }` for an entry. The provider can
  return an array or a promise resolving to one.
- **Viewer tools**. `tools.register({ id, title, icon?, shortcut?, cursor?, showInToolbar?, overlay?, onActivate?, onDeactivate?, onPointerDown?, onPointerMove?, onPointerUp?, onWheel?, onKeyDown? })`
  registers a tool. Set `showInToolbar` to request a toolbar button. Pointer
  events include viewer and composition coordinates. Use `tools.activate(id)`
  to activate a tool or `tools.activate(null)` to switch to Select.
- **Viewer overlays**. `overlays.viewer(({ frame }) => …, { interactive?: true })`
  draws over the composition. `frame` contains `x`, `y`, `width`, `height`,
  and `scale`. Set `interactive` to receive pointer events.
- **Themes and timeline**. Use `themes.register({ id, title, tokens })` to
  register a theme and `themes.activate(id | null)` to select it. Token keys
  are pm-design field names (`"colors.accent"`, `"metrics.gap"`), values
  `"#rrggbb"` or numbers. `controls` restyles control families, the same
  in the GPUI kit and V4's drawn kit: `checkbox: { ink, on: { ink } }` (the
  checked box and the unchecked outline), `progress: { track, fill }`,
  `disclosure: { ink }` (the chevron) and `row: { selected: { fill } }`;
  each paint is `"#rrggbb"` or a colour token. A native control takes only
  its public knobs, under `native`: `slider: { native: { fill } }` (the
  system slider's track fill). `scopes` restyles a
  surface (`timeline`, `viewer`, `inspector`, `agentPanel`, `panel`: every
  other docked panel) or one panel (`"panel:<id>"`, the id it docks under: a
  fork keeps the built-in's id). A panel draws with the window's recipe, then
  its surface's, then its own, state by state. An invalid recipe throws and
  the publish is refused. A paint under its floor draws the stock paint: 3:1
  against the panel for a control, 4.5:1 for the text on a selected row, none
  for a progress track; an unset or refused native knob is the system's own.
  AppKit checkboxes keep the system's mark. `materials` sets drawn
  surfaces, window-wide or in a scope: `playhead: { color, width, head }`
  (the timeline's line and pin, paused and playing; the pin is also what a
  press in the ruler grabs; a colour under 3:1 draws the stock one),
  `strip: { radius }` (clip and layer strip corners) and
  `guides: { color, safe }` (thirds and safe areas in both viewers).
  `themes.activate(id)` is a request: it shows the theme unless the person
  has chosen a look (the palette's Theme: …, View ▸ Reset Look to
  Powermove), and it acts once per published source, so asking again on
  every load changes nothing. The choice is saved and survives a restart.
  `themes.activate(null)` withdraws only your own request. A v1–3 theme
  shows only while nothing is selected. `pm.ui.read("themes")` returns the
  selection, what the window shows, the effective values per scope and
  diagnostics.
  Use `timeline.chrome({ rowHeight, gutterWidth, rulerHeight, keyframeSize, clipRadius, surfaceOrder })`
  to adjust timeline appearance (it lasts while your extension runs and is
  never saved into the workspace; the workspace's own values show again
  when it stops) and `timeline.paint((clips) => shapes)` to
  draw clip decorations. `timeline.chrome({ beatGrid: { beats, downbeats } })`
  draws beat and bar lines (seconds, at most 4000 of each) through the
  tracks; `beatGrid: null` withdraws your grid, so any grid under it (the
  workspace's own, or another extension's) shows again.

The v4 broker accepts and discovers these contributions. A contribution
appears when the native renderer for its surface supports it.

### Custom GPU shaders (Layer 4)

- `effects.register(definition)`: register a custom GLSL `EffectDefinition` (returns disposer).
- `transitions.register(definition)`: register a custom GLSL `TransitionDefinition` (returns disposer).
- `layers.register(definition)`: register a custom GLSL/procedural `LayerTypeDefinition` (returns disposer).

### Events, workspace, dialogs & native OS capabilities (Layers 5–6)

- **Events**: `events.on(event, handler)` for `"selection"`, `"document"`, `"playback"`, `"layout"`, `"tool"`, `"command"`, `"time"`, `"export"` (with `"exportStart"` and `"exportComplete"`). Returns disposer.
- **Workspace**. Use `workspace.openPanel(id)`, `workspace.closePanel(id)`,
  `workspace.focusPanel(id)`, or `workspace.togglePanel(id)` to control panels.
  `workspace.getLayout()` reports open and visible panels, contributed panels,
  and the selected tool. `workspace.setLayout(layout)` sends the JSON layout
  to the shell's `workspaceSetLayout` command, which needs native support.
  Also available are `workspace.setTool(id)`, `workspace.notify(message)`, and
  `workspace.runCommand(name, args?)`. `workspace.runCommand("agent.ask", [prompt])`
  hands the Agent a request in one press: the Agent panel shows and a new thread
  sends it (or holds it in the composer while the model can't run). Use it for
  buttons that ask the Agent to do something ("Auto captions", "Find the best take").
- **Native macOS dialogs**: `dialogs.openFolder(opts?)`, `dialogs.openFiles(opts?)`, `dialogs.saveFile(opts?)`, `dialogs.confirm(opts)`, `dialogs.alert(opts)`.
- **Filesystem**: `fs.homeDir()`, `fs.listDir(path, { includeHidden? })`, `fs.stat(path)`, `fs.exists(path)`, `fs.readText(path)`, `fs.readBytes(path)`, `fs.writeText(path, text)`, `fs.writeBytes(path, base64)`, `fs.mkdir(path)`, `fs.rename(from, to)`, `fs.trash(path)`.
- **Persistent per-extension KV storage**: `storage.get(key)`, `storage.set(key, value)`, `storage.delete(key)`, `storage.keys()`, `storage.clear()` (persists across reloads & app restarts).
- **Networking, clipboard, media, shell**:
  - `net.fetch(url, { method?, headers?, body?, timeoutMs? })`
  - `clipboard.readText()`, `clipboard.writeText(text)`
  - `media.importFiles(paths, { folder?, addToTimeline? })` brings local files into the
    project and answers once they are in: `{ assets: [{ id, name, kind, duration, width, height }], failed: [{ name, error }] }`.
    Use `assets[0].id` straight away; never poll the media list for it. It rejects with the
    reason when nothing came in, so show that. It waits for an agent's running call and
    for an open drag by itself.
  - `shell.revealInFinder(path)`, `shell.openPath(path)`, `shell.openUrl(url)`, `shell.exec(program, args?, { cwd?, timeoutMs? })`

Example — native File Browser panel using `fs`, `dialogs`, `storage`, `media`, and `shell`:

```tsx
export function view() {
  return null; // or use mount(env) / activate(ctx) for direct access to ctx.fs / ctx.dialogs / ctx.storage
}
export function mount(env: BuiltinEnv) {
  // env.fs.homeDir(), env.fs.listDir(dir, { includeHidden: true }),
  // env.dialogs.openFolder({ showHidden: true }),
  // env.storage.get("lastDir"), env.storage.set("lastDir", dir),
  // env.media.importFiles([path]), env.shell.revealInFinder(path)
}
```

State survives a hot-reload publish through `hot` (`hot.dispose` / `hot.data`), and
persists across restarts through `storage`.

### Exports

`exports` renders anything the project holds to files, with the engine that
draws the viewer. It is on `ctx` and `env`; in a panel use `useExports()`,
`startExport(options)` and `cancelExport(id)` from `powermove/live`.

```ts
const file = await exports.run(
  { path: "~/Desktop/Teaser.mov", alpha: true, layers: [titleId], start: 2, end: 6 },
  (job) => draw(job.progress?.fraction ?? 0),
);
shell.revealInFinder(file.path);
```

- `exports.start(options)` answers at once with a job; `exports.run` with the
  finished file, and throws if it fails. Several started together line up. The
  project is taken as it is at that moment, so editing can go on.
- **What**: `mp4`, `prores`, `webm`, `gif`, `png-sequence`, `png`, `jpeg`,
  `wav`, `m4a` (`stems: true` for a file per track), `srt`, `vtt`, `pmv`. `path`'s
  ending says it, or `format`. `composition` for another one than the open.
- **Which part**: `range: "work"`, or `start` and `end`; `at` for a still;
  `layers: [ids]` for those alone, with `alpha: true` for no background.
- **How**: `scale` (or `"custom"` with `width`, `height`), `fps`, `quality`,
  `bitrateKbps`, `targetMegabytes`, `codec`, `profile`, `dynamicRange`, `audio`,
  `motionBlur`, `captionsBurn`, `captionsSidecar`: the Export sheet's own.
- **Where**: `path` is a file or a folder; without it, the project's export
  folder. A taken name gets a number unless `replace: true`.
- **Follow**: `exports.on((job) => …)` hears every export of the project, the
  person's and agents' too; `exports.list()`, `status(id)`, `wait(id)`,
  `cancel(id)`. `workspace.runCommand("export")` opens the standard sheet.
- **Any other file**: data (a shot list, an EDL, JSON, SVG) is `host.query` and
  `fs.writeText`. For a format of your own, export a `png-sequence` or a `wav`,
  read it with `fs.readBytes` and write yours with `fs.writeBytes`, or hand it to
  a tool on this Mac with `shell.exec`.

### Permissions, the Store and confinement

An extension you make or copy into your profile runs in the app with full
freedom: every API above, nothing to declare.

An extension installed from the Store runs confined. Its code runs in a
separate sandboxed process, and each call it makes is checked against the
`permissions` in its manifest (`"permissions": ["network"]`), which the person
allows when they install it. When you publish, the Store reads your code and
tells you which permissions to declare. Give each effect, transition and layer
it registers your extension's id, or an id that starts with it and a dot: `tally`
or `tally.glow` for the extension `tally`. Any other id is refused.

- No permission: drawing, `commands`, `themes`, `menus`, `toolbar`,
  `statusBar`, `panelHeader`, `menuBar`, `tools`, `slots`, `overlays`,
  `timeline`, `events`, `effects`, `transitions`, `layers`, `storage`,
  `messages`, `viewer`, the workspace's panel calls (`openPanel`,
  `closePanel`, `focusPanel`, `togglePanel`, `getLayout`, `notify`,
  `setTool` for the app's tools and your own), and `host` queries,
  subscriptions, waveforms and settings.
- `network`: `net.fetch` and the web's `fetch()`, to public HTTPS hosts only:
  never `http:`, this Mac, its local network or a link-local address, checked
  again at every redirect. A response stops at 16 MiB.
- `clipboard`: `clipboard.readText`, `clipboard.writeText`.
- `project:write`: undoable edits (`host.edit`, `host.apply`, gestures,
  `host.select`), `workspace.setLayout`, and `workspace.runCommand` for the
  app's editing commands (undo, redo, split, duplicate, delete, trims,
  nudges, keyframes, new layers, selection, arrange) and your own
  commands. Any other command, another extension's included, needs full
  access.
- `full-access`: `fs`, `shell`, `dialogs`, `exports` and `media.importFiles`. A Store
  extension that declares it does not run confined: it waits until the
  person trusts it, then runs like a local one.

Anything else is refused. A Store extension also makes at most 480 surface
commits and 120 messages a second, and keeps settings values up to 256 KB.

Imports: relative files inside the extension folder, plus `preact`,
`preact/hooks`, `powermove/hooks`, `powermove/ui` (controls: `Row`, `Section`,
`NumField`, `SliderField`, `SelectField`, `ToggleField`, `Segmented`, `Menu`,
`Glass`, …; these draw inside your panel, so `ToolbarItem` does not reach the
window toolbar), `powermove/runtime`, `powermove/protocol`,
`powermove/host-api`, `powermove/components`, `powermove/memo`,
`powermove/renderer` and `powermove/builtin`. There is no DOM, `window`,
`document` or Node; JSX produces native elements.

A panel of values looks like Properties when it is built from
`powermove/components`: ruled `Section`s holding `Values`, each a `Value` on the
panel's grid.

```tsx
import * as UI from "powermove/components";

<UI.Section
  label="Shake"
  open={open}
  onChange={setOpen}
  actions={<UI.SectionEye name="Shake" on={on} onActivate={toggle} />}
>
  <UI.Values>
    <UI.Value label="Amount X" mark="x">
      <UI.NumberField value={x} binding="x" unit="px" onChange={setX} />
    </UI.Value>
    <UI.Value label="Amount Y" mark="y">
      <UI.NumberField value={y} binding="y" unit="px" onChange={setY} />
    </UI.Value>
    <UI.Value label="Smoothing">
      <UI.NumberField value={smooth} binding="smooth" unit="%" onChange={setSmooth} />
    </UI.Value>
  </UI.Values>
</UI.Section>
```

`Values` places them: two or three to a line with marks, two with names, so
never size or space them yourself. Give a `mark` only where people read it
without the name (`UI.MARKS` lists them: axes, width, height, scale, angle,
opacity, fades, volume, speed, duration…); without one the name stands over the
well. `bare` is for a value that says what it is (a font, a blend mode), `check`
for a checkbox, `wide` for one that takes the line. `trailing` holds a
`KeyMark`. A field takes its label from its `Value`. A section with nothing in
it yet is `inert`, with a `SectionAction` plus that adds the first thing.

Media pictures: a media asset's poster key (`thumb/…`, from the Project panel's
data) also names its filmstrip, for browsers that show clips as filmstrips:
`<img resource={`${poster}/strip`} />` is eight frames across in one picture,
and `${poster}/f0` to `${poster}/f7` are those frames one by one (pick one by
where the pointer is to skim). Videos only; until they are made the node
shows its own fill. To skim, give the node both `onPointerEnter` and
`onPointerMove`: while hovered it gets moves with no button down, and the
event's `value` is `{ u, v }`, where across the node the pointer is (0 to 1),
so `Math.min(7, Math.floor(e.value.u * 8))` names the frame.

Elements: `div`, `text`, `img`, `input`, `textarea`, `button`, `scroll`,
`virtual-list`, `anchored`, `path`, `canvas`, `frame`, `markdown`, `code`,
`Glass`, `material`. Text goes in `<text>` as one string. Styles are flex/grid
objects with token references, for example `{ padding: 8, gap: { token:
"metrics.gap" } }`. Unknown properties are reported, never fatal; a render
that throws keeps the last tree.

## Changing a built-in panel

Prefer `slots.contribute`, `slots.inspectorSection` (`inspector.section:*`), or `pm.panels.replace(builtinId, panelId)` / `pm.panels.restore(builtinId)` over a full fork. When you do need a fork, call `pm.extensions.fork({ id: "timeline" })` in `run_script` to copy the shipped source of a
built-in into the stage as `timeline-fork`, with `replaces: ["timeline"]` and a
pristine copy in `.forked-from/` (the merge base; do not edit it). Edit the
fork, then publish it with action `created`. The fork draws the built-in's
panel in its place, with the same data and actions. Built-in ids: `timeline`,
`inspector` (Properties), `layer-effects` (Effect Controls), `viewer`,
`assets` (Project), `fxbrowser` (Effects), `color`, `easing`, `agent` and
`export`. Settings ships its source but is reserved: it can't be replaced.

To remove a fork, delete its folder and publish it as `removed`: the built-in
comes back. Each fork includes a README naming its editable view files and host bindings to preserve. The shared runtime modules provide the same exports the original built-in imports. When the app ships a newer built-in, call `pm.extensions.rebase({ id: "timeline-fork" })` in `run_script` to merge the upstream changes into your fork in the stage and
list `conflicts` to resolve by hand (`baseDir` is the old base, `oursDir` the
new built-in). Then publish it as `updated`.

Prefer, in order: a new extension; a change to an existing user extension; a
fork of a built-in.

Effects may declare `convexQuad: ['tlX','tlY','trX','trY','brX','brY','blX','blY']`
when those eight numeric parameters are percentage corner offsets. The compositor
checks their evaluated values each frame. Concave, crossing, singular or mirrored
manual quadrilaterals report an effect definition error. Viewer frames bypass
that instance; deliveries refuse invalid pins.

## Application screens

Read `(await pm.ui.tree()).regions.screens` for the active source and edit routes. Use `pm.controls.mount` with `screen.home`, `screen.recents`, `screen.trash` or `screen.store` to replace, prepend or append a component. Append `.sidebar` or `.content` to target one region. These mounts are saved with the interface.

For a complete redesign fork `home`, `recents`, `trash` or `store` and edit `ScreenView` in `mount.tsx`. The fork README describes live state and actions. Keep the optional native regions for navigation, lists or forms that should stay as they are. A section-specific fork takes priority over Home. Published forks follow the extension lifecycle. Settings and sign-in stay native.
