# Panels in one page (enough to write one; don't open the API files first)

A folder per extension: `manifest.json` {"id":"my-panel","name":"My Panel","version":"1.0.0","apiVersion":4,"entry":"index.tsx","author":"agent"} and `index.tsx` exporting `view()` (the panel; Preact JSX) and/or `activate(ctx)` (runs once on load). Files import each other: `./shared`. `"replaces":["timeline"]` in the manifest draws it in place of a built-in.

## powermove/live: real values, no wiring
Everything here follows the selection, the playhead and edits by itself. Never write your own polling, bindings or subscriptions for these.
- `<Field row="opacity" />` the live control of one property (drags, takes arithmetic, keys, one Undo per gesture). `axis={0|1|2}` one axis; `style` for its size and colours. Draws nothing when the selection has no such property.
- `<KeyButton row="position" symbols={["stopwatch","stopwatch.fill"]} />` keyframe at the playhead. `<PropertyRow row="scale" label="Scale" />` name, field and diamond. `<PropertySection id="transform" title="Transform" />` a whole group.
- `useFields()` → {layer, count, sections, get(row)}; a row is {id,label,control,locked,animation}. `setField(row, value)`, `toggleKey(row, all?)`.
- `useProject()` → {composition:{id,name,fps,duration,width,height,background,workArea:[in,out]}, layers (top first), compositions:[{id,name,active,…}], media, tool}; `useSelection()` → layers; `usePlayhead()` → {time, playing}; `useTool()` → the tool in hand ("select", "hand", "pen"…; `run("toolPen")`). A layer: {id,index,name,type,start,end,duration,visible,locked,solo,shy,muted,threeD,motionBlur,parent,blendMode,labelColor,content,effects:[{id,type,name,enabled,params}]}.
- `useValues(ids, ["opacity"])` → `.layers[id].opacity` = {value, keyframes:[{time,value}]}, for many layers at once (a timeline's rows and keyframes). All properties without the second argument.
- `openMenu([{label,command:"split"}, "-", {label,checked,disabled,run}, {label,items:[…]}])` the system's menu at the pointer, from onClick or onContextMenu. Never draw your own.
- `const g = gesture("Move")` in onPointerDown, `g.step(…commands)` in onPointerMove (from where the drag began), `g.commit()` in onPointerUp: live, and one Undo step.
- `run("play")` any editor command: play, gotoStart, gotoEnd, prevFrame, nextFrame, toggleLoop, undo, redo, split … (`pm.commands.list()`), and in a panel the ones that open a window too: projects (Home), newProject, open, save, saveAs, import, export, newComposition, compositionSettings, projectSettings, settings. The viewer: fitComposition, zoomIn, zoomOut, viewer.zoom (percent), viewer.quality ("auto","1","0.5","0.25"), viewer.showRGB / showRed / showGreen / showBlue / showAlpha, viewer.grid, viewer.rulers, viewer.guides, viewer.safeAreas. `edit("Rename", {type:"set_layer", target:id, patch:{name}})` any pm.edit command as one Undo step: set_layer (patch visible, solo, locked, blendMode…), set_property {target,path,value,time,mode:"auto"|"keyframe"|"static"}, replace_keyframes {target,path,keyframes,replace:true} (none: removes them), edit_timing {targets,action:"move",delta} or {target,action:"trimIn"|"trimOut",time}, set_effect {target,effect,patch}, reorder_layer {target,index}, open_composition {target}. `run("transport.seek", seconds)` scrubs. `select(id, …)`. `timecode(seconds, fps)`.

- `startExport({ path: "~/Desktop/Loop.gif", layers: [id], start: 1, end: 3, alpha: true })` renders to a file in the background, no sheet: format mp4 | prores | webm | gif | png-sequence | png | jpeg | wav | m4a | srt | vtt | pmv (from path's ending, or `format`), plus composition, at, range:"work", scale, fps, quality, stems…. `useExports()` → every export of the project, newest first: {id,name,format,by,status:"queued"|"running"|"done"|"failed"|"cancelled",progress:{fraction,secondsRemaining},path,error}; `cancelExport(id)`. `run("export")` opens the standard sheet. ctx.exports.run(options, onProgress) answers with the finished file.
- `const [asset] = await importMedia()` the system's file picker, then the new media once it is in the project: {id,name,kind,duration,width,height}; `importMedia(paths, {addToTimeline})` for dropped files. Use `asset.id` at once: never poll for it.

Rows: content.{text,font,weight,size,tracking,leading,align,color,stroke,strokeColor} on text; content.{shape,w,h,radius,color,stroke,strokeColor} on shapes; position, scale, rotation, skew, anchor, opacity; layer.{blend,mblur,parent,matteSource,matteMode,threeD,visible,color}; m.<maskId>.{on,mode,x,y,w,h,rotation,feather}. Sections: content, type, transform, effects, masks, layer, animators, 3d.extrude, vector-path, dof.

## Elements
`div text button input textarea scroll virtual-list img canvas`. Words go in `<text>`. Layout is flexbox (`display:"flex"`, flexDirection, gap, flexGrow, flexShrink, flexBasis, alignItems, justifyContent, padding*, margin*, width, height, min*, max*, position absolute with top/left/right/bottom), numbers in points. Looks: background, color, borderWidth, borderColor, borderRadius, fontSize, fontWeight, opacity, overflow, whiteSpace, textOverflow, symbolSize.
- An icon is an SF Symbol: `<button label="Play" title="Play" attr={{symbol:"play.fill"}} style={{symbolSize:13}} onClick={…} />`. Every control has a `label`. Symbols such as ▸ ⌄ ◆ are not in the font: use SF Symbols, or a canvas path.
- Events: onClick, onDoubleClick, onChange (`event.value`), onInput, onKeyDown, onPointerDown/Move/Up, onWheel.
- `<canvas onResize ops={[{t:"rect",x,y,w,h,fill,radius},{t:"line",x1,y1,x2,y2,color,width},{t:"path",points,fill,stroke,closed},{t:"text",x,y,text,color,size,align},{t:"strip",x,y,w,h,asset,from,to}]} />` draws anything (timelines, graphs, rulers) in one element; its pointer events carry `value:{x,y,width,height}` (a button's click has no place). Prefer one canvas to hundreds of divs.
- Hooks: `import { useState, useEffect, useMemo, useRef } from "powermove/hooks"`.

## Style
`{token:"colors.panel"}` follows light and dark. colors: window panel field fill hover selected_fill separator hairline text secondary muted faint accent accent_text danger warning floating. metrics: gap inset row field control header control_radius inner_radius panel_radius border. space: hair xs sm md lg xl. typography: minimum label body title medium_weight semibold_weight. The host draws the panel's frame, header and scrolling.

## Components (`powermove/components`)
Viewer {fit "contain"|"cover", inset, tools} the live composition; Panel {id, header=true} in a whole-window interface, Powermove's own panel (timeline, inspector, assets, fxbrowser, mixer, scopes, agent … or another extension's) with its keys, menus and drags, in a box you size (the timeline wants 700 points or more across); SegmentedControl {label,value,options:[{id,label,symbol}],onChange(id)}; DisclosureGroup {label,open,onChange,accessory}; List, ListItem {label,selected,onSelect}; TreeItem {expanded,onExpand}; ToolbarItem {label,active,attr:{symbol}}; PushButton {label,role}; EmptyState {label,explanation,action}; InspectorRow {label,leading,trailing}; Columns, Column.

## ctx, in activate(ctx)
commands.register({id,title,key},run) · workspace.runCommand(name,args) · workspace.notify(text) · events.on("selection"|"document"|"time"|"playback",fn) → stop() · storage.get/set · menus, dialogs, fs, net, clipboard, media · exports · toolbar / statusBar / panelHeader / menuBar.contribute · timeline.paint, overlays.viewer. Its host: query("project"|"selection"|"time"), values([ids],{paths}), apply(label,commands), beginGesture(label) → g, stepGesture(g,commands), commitGesture(g).

## A panel
```tsx
import { Field, KeyButton, run, usePlayhead, useProject, timecode } from "powermove/live";
const c = (name: string) => ({ token: "colors." + name });
export function view() {
  const { composition } = useProject(), { time, playing } = usePlayhead();
  return (
    <div style={{ display: "flex", flexDirection: "column", gap: 6, padding: 8 }}>
      <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
        <button label="Play" attr={{ symbol: playing ? "pause.fill" : "play.fill" }} onClick={() => run("play")} />
        <text style={{ color: c("accent_text"), fontSize: 11 }}>{timecode(time, composition.fps)}</text>
      </div>
      <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
        <KeyButton row="opacity" /><text style={{ color: c("secondary"), fontSize: 11 }}>Opacity</text><Field row="opacity" />
      </div>
    </div>
  );
}
```

## The work, in few steps
1. One script: `pm.extensions.write({ "my-panel/manifest.json": …, "my-panel/index.tsx": … }); return await pm.extensions.publish()`. Write every file in it, a whole interface too (it may hold 256 KB). Use String.raw or arrays of lines when the code holds backticks.
2. In the same script place it: `pm.chrome.window.set({ panel })` for an interface (one extension, `"contributes": ["window"]`, a file per area), `pm.panels.replace("inspector","my-panel")` or `pm.layout.*` for a panel, `pm.chrome.name.set("After Effects")`.
3. One `capture_panel("window")` (like another editor: as many as it takes until nothing differs from the real one). Then mend with `pm.extensions.edit(path, [{ find, replace }])`, never by writing the file again. What already runs updates when the script ends (`live` in its result), so the person sees each change: no second publish.
- Changing a built-in: `pm.extensions.fork({ id })`, `pm.extensions.outline(path)` (its parts by name), `pm.extensions.read(path, ["Header"])`, `pm.extensions.edit(path, [{ part: "Header", replace }])`. Never read a whole built-in file: they are 1,000 to 6,000 lines.
- `pm.ui.act(panel, "click", { control })` answers when the panel has settled: no sleeps, no loops, no second read.
