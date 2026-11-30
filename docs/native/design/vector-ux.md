# Vector UX: Pen, SVG import, point editing, vector animation

Status: approved direction (Paper prototype, 2026-11-29). Owner of design calls: Opus design lead.
Visual targets live outside the repo (screenshots are never committed):
`~/Developer/pm-wt/vector-ux-shots/design/1-pen-drawing.png … 7-shape-animators.png`.
The frames show intent. The native look follows `language.md` and `tokens.md`:
use `pm-design` tokens, never the hex values in the frames.

Inspiration: Figma's vector tools for drawing and editing; After Effects / Lottie shape layers for
animation. Lottie export is **out of scope** (decided 2026-11-29).

---

## 1. States and the toolbar

There are three canvas states. Esc always steps one level back toward Move.

| State | Enter | Leave |
|---|---|---|
| Move (V) | default | — |
| Pen (P, G stays an alias) | P, toolbar Pen | Esc with no open path → Move; ⏎ / click first point → Edit points |
| Edit points | ⏎ or double-click a shape layer; inspector "Edit path" | Esc, Done, or click on empty canvas → Move; P → Pen |

While in Pen or Edit points, the title-bar tool group is **replaced** by the vector toolbar:
`Move points · Pen · Bend · Cut | Done`. The active tool uses the accent wash; Done is the one
accent-filled button. Leaving restores the normal tool group. The toolbar is the state indicator.

A **hint bar** floats at the bottom-centre of the viewer while in Pen or Edit points (raised
surface, 30 pt, `--fs-sm`), listing the 4–5 actions that matter in the current state with key caps
(see frames 1, 2, 4, 6). It never shows in Move.

## 2. Pen (frame 1)

- Click: corner point. Click-drag: smooth point with mirrored handles. ⌥ while dragging breaks the
  mirror. ⇧ snaps the segment / handle to 45°. Space while dragging repositions the point being
  placed. ⌘Z removes the last point while drawing.
- Hovering the first point of an open path (≥ 2 points) shows the **close** cursor; click closes.
- Hovering the end point of an open path in a selected shape shows the **continue** cursor; click
  continues drawing from that end.
- Hovering a segment of the selected shape shows the **insert** cursor; click inserts a point
  there without changing the curve's shape (de Casteljau split).
- ⏎ finishes the open path and enters Edit points on it. Esc finishes and keeps the Pen ready for a
  new path; a second Esc returns to Move. An open path is valid; it never has to be closed.
- While dragging, a small chip next to the cursor shows handle length (px) and angle (°).
- Points snap to other layers' points, the composition centre and edges (existing snap system).
- Target layer: nothing selected → new Shape layer named `Path N`, anchor at the path's bounds
  centre (not 0,0). Shape layer selected → adds a path to it. Footage / text / solid / precomp
  selected → draws a mask, and the hint bar says "Drawing a mask on <layer>".
- New paths use the last-used stroke settings (default 6 px, round cap, round join), no fill.
- Each placed point is one undo step; finishing is not an extra step.
- Cursor glyphs: pen, pen + ring (close), pen + plus (insert), pen + slash (continue), all drawn
  in the accent for the modifier mark.

## 3. Edit points (frame 2)

- Everything except the edited layer dims to ~30 % in the viewer overlay (render unchanged).
- Points: small circles. Unselected = surface fill + accent stroke. Selected = accent fill +
  white stroke. Handles show only for selected points and the near handles of their neighbours
  (neighbour handles at ~50 % opacity).
- Click selects a point; ⇧-click toggles; marquee selects; ⌘A selects all points; ⇥ / ⇧⇥ step to
  next / previous point. Arrow keys nudge 1 px, ⇧ + arrow 10 px.
- Drag a point or a handle. ⌥-drag a handle breaks its mirror once (sets that point to None).
- Double-click a point toggles corner ↔ smooth.
- Hovering a segment highlights it and shows a ghost midpoint; click inserts a point there;
  dragging the segment (Bend tool, or ⌘ held with Move points) bends it by moving both
  adjacent handles.
- Cut tool: click a point to split the path there (closed path opens; open path becomes two).
- ⌫ deletes selected points and keeps the path joined (neighbours reconnect).
- Every gesture is exactly one undo step.

## 4. Inspector for shape layers (frames 1, 2, 4, 6, 7)

Section order: Layer header · (Edit points only) Point · Path · Fill · Stroke · Animators ·
Transform · Effects. Animatable rows carry the standard keyframe diamond in the trailing slot.

- **Point** (only in Edit points, accent-washed background): "Point 3 of 5" + ⇥ hint; X / Y
  (composition px) **with a keyframe diamond** — point position is keyframable: clicking it keys
  the point's position at the current time (stored as a Path keyframe; the Path row can expand
  into per-point position rows for per-point timing); Mirroring segmented control `None | Angle | Angle & length`; Corner radius
  (per point, rounds that corner). Multi-select shows mixed values.
- **Path**: one row "Path" with diamond, "keyframe n of m", ‹ › to jump between keys. Ghosts
  segmented `Off | Previous | Both` (per layer, view-only). Actions: `Close` (or `Open`),
  `Reverse`, `Outline stroke` (converts stroke to a filled path; one undo step).
- **Fill**: + to add; colour / gradient swatch + opacity; even-odd vs non-zero when relevant.
- **Stroke**: colour (or gradient) + opacity; width; align (Inside / Center / Outside); caps
  segmented (butt / round / square); join (miter / round / bevel) + miter limit when miter;
  "Dashes, arrowheads…" disclosure → dash pattern (dash, gap, offset — offset animatable).
- **Morph** (shown when the selected Path keyframe pair is a morph, frame 6): From → To shape
  thumbnails with point counts; Start point stepper; Direction `Clockwise | Counter`;
  Matching `Auto · added N points | Manual`.
- **Animators** (frame 7): a stack of cards applied top-to-bottom, drag to reorder, each
  collapsible, each removable, each parameter animatable. A "+" (accent wash) opens one menu:
  - Change the shape: Trim path, Offset path, Wiggle path, Round corners, Zig zag,
    Pucker & bloat, Twist
  - Copy and move: Repeater, Follow this path…, Stagger children (groups only)
  Already-added items show "added". Live animators (Wiggle) show a green "live" tag.
- **Source** (groups that came from an SVG, frame 3b): file tile "mark.svg · Linked · watching
  for changes", `Update from file`, `Ungroup`, note "Updating keeps your keyframes. Shapes are
  matched by their SVG id."
- **No Import notes UI** (owner decision 2026-11-29). Elements that don't map are skipped; the
  list is kept in data and returned to agents/MCP, never shown as a panel section or toast count.

## 5. Animating paths (frame 4)

- The whole path is **one animatable property, `Path`**, with one keyframe per moment. It
  replaces the per-vertex x/y/inX/inY/outX/outY channels in all UI. Existing projects migrate
  losslessly (old channels → Path keyframes at the union of their key times).
- Start: click the Path diamond, or press K with points selected. Once Path has keys, any point
  edit at a time without a key adds a Path key there (auto-key for this property).
- Inserting a point while Path is animated inserts it into every keyframe at the same curve
  parameter, so the morph never jumps. Deleting removes it everywhere.
- Ghosts: the previous key's shape draws as a dashed outline; the selected point shows a dotted
  trail to where it was (Previous); Both adds the next key.
- ⌥← / ⌥→ jump between keys while staying in Edit points. ⇧G cycles ghosts.
- Path keys use the same ease menu and curve editor as every other property.

## 6. Shape morph (frame 6)

- A morph is two Path keyframes whose shapes differ. Set a target by: dragging another shape
  layer onto a Path keyframe in the timeline; selecting a key and pressing M (pick a shape layer
  or an SVG file); pasting a copied shape while a key is selected.
- Point counts never block: the side with fewer points gets points added along its curve
  (arc-length resampling). Auto is the default; Manual exposes draggable pairing lines.
- Start point (the ① badge on canvas, draggable to any point) and direction (arrow, click to
  flip) are stored per keyframe pair and preview live while scrubbing.
- Multi-part shapes (holes): parts are matched biggest-area to biggest-area; an unmatched part
  grows from / shrinks into its centroid.
- Canvas overlay while a morph pair is selected: from-shape dashed grey, to-shape dashed accent,
  dotted lines for each point's travel, ① badge, direction arrow, legend chip.
- Timeline: the two keys are joined by an accent-tinted band labelled "morph".

## 7. Animators (frame 7)

Procedural, live, stackable modifiers evaluated in the engine in stack order:

| Animator | Parameters (all animatable) |
|---|---|
| Trim path | Start %, End %, Offset °, Mode `Together / Individually` |
| Offset path | Amount px, Join, Miter limit |
| Wiggle path | Size px, Detail (per 100 px), Speed /s, Correlation %, Seed |
| Round corners | Radius px |
| Zig zag | Size px, Ridges per segment, Smooth / Corner |
| Pucker & bloat | Amount % (−100 … 100) |
| Twist | Angle °, Centre |
| Repeater | Copies, Offset (x, y, rotation, scale), Fade start → end %, Delay (frames per copy) |

Repeater card layout: Fade renders on ONE line as `Fade 100% → 15%` (two scrub values, arrow in
the UI font, never wrapping); Delay sits beside it.

- Wiggle is time-driven and deterministic per seed (same frame → same shape, export-safe).
- Timeline: live animators show a thin green wave line on their row ("live, no keys needed");
  keyed parameters show normal keys.
- **Follow this path…**: pick another layer; it gets a motion path bound to this shape (progress
  0–100 % animatable, Orient to path toggle). Editing the curve changes the motion.
- **Stagger children** (groups / SVG imports): offsets each child's existing keys by N frames
  in Layer order / From centre / Random (seeded). One undo step; re-runnable.

## 8. SVG import (frames 3a, 3b)

- Entry: drop on viewer or timeline, ⌘I, ⌘V of an SVG file, **⌘V of raw SVG markup** (text
  starting with `<svg` or `<?xml … <svg`), Figma/Paper clipboard (existing).
- Default result: a **group** (named after the file) of editable shape layers, preserving the
  SVG's group hierarchy; layer names come from `id` (fallback: element type + index). Placed at
  the playhead, at the drop point (centre of composition for ⌘I / paste), at the SVG's real size.
- ⌥ while dropping (or "Use as image" in the toast) places a flat image layer instead.
- Drop target overlay while dragging over the viewer: dashed accent outline of the composition
  plus a raised card "Drop to add <file> as editable shapes" / "Hold ⌥ to add it as a flat image
  instead".
- Toast after import: "<file> → a group of N editable shapes[, gradient kept]" ·
  `Use as image` (one-click replace, one undo step). No notes count.
- Mapped: path, rect (incl. rx/ry), circle, ellipse, line, polyline, polygon, g, use/defs
  (inlined), transforms (kept on the group/layer, not baked, where representable), fill and
  stroke colour + opacity, linear and radial gradients (fill and stroke), stroke width,
  caps, joins, miter limit, dash array + offset, fill-rule (even-odd), clip-path → mask on the
  layer, `<style>` CSS classes and inline style attributes, opacity, display/visibility.
- Not mapped → recorded in the group's import report (data + agent/MCP result only, no UI): text (note suggests outlining), filters
  (drop shadow → Drop Shadow effect when possible, else note), patterns, masks with luminance,
  embedded images, animations (SMIL).
- The group keeps a **source link** (path + content hash). The app watches the file; when it
  changes, the Source section shows "Changed on disk". `Update from file` re-imports and swaps
  geometry/paint per child matched by SVG id, keeping all keyframes and animators. Unmatched new
  ids are added; removed ids are listed in the import report and kept (hidden) until the user
  deletes them.

## 9. Shortcuts (frame 5)

P Pen (G alias) · ⏎ enter Edit points / finish path · Esc back one level · ⌥ break handle ·
⇧ 45° · Space reposition while placing · ⌘-drag bend · double-click point corner↔smooth ·
⇥ / ⇧⇥ next / previous point · ← / ⇧← nudge · ⌫ delete point (keep joined) · K key the Path ·
⌥← / ⌥→ previous / next key · ⇧G cycle ghosts · M morph selected key to a shape · ⇧A add animator ·
⌘I import · ⌘V paste SVG / Figma / Paper · ⌥ + drop flat image.

Shortcuts are registered through the existing keymap so users can rebind them.

## 10. Agents

Every capability above is reachable through the existing typed command layer (and therefore
MCP / Aero), one undo step per command: draw/edit path points, set mirroring / corner radius,
Path keyframes, morph target / start point / direction / matching, stroke style, gradients,
animators (add / remove / reorder / set), follow path, stagger children, SVG import options
(editable vs image), update from file. No Lottie export.
