# Powermove Storyboard document (pm-storyboard)

`apps/native/crates/storyboard` (package `pm-storyboard`) is the model of a
Powermove Storyboard: the `.pmstoryboard` file format, the ops that change a
storyboard and undo, validation, and the geometry the canvas draws and hit tests
with. It is pure Rust with no platform code (serde, serde_json and kurbo), so the
canvas, the app's storyboard store and the agent tools share one model and one
edit vocabulary.

## The file

A storyboard is one UTF-8 JSON file, `<Name>.pmstoryboard`, meant to be
readable:

- 2-space indent, a newline at the end, and keys in the order documented
  below. Arrays of numbers, strings and booleans (sketch points) stay on one
  line.
- Whole numbers are written as integers (`480`, not `480.0`) and others in the
  shortest form that reads back exactly. Sizes and counts read leniently, so
  `3840.0` is a width too.
- Times are ISO-8601 UTC instants to the second (`2026-12-16T09:00:00Z`). A
  stamp written elsewhere with milliseconds or an offset is kept as it was.
- Fields this version does not know survive a load and save at every level
  (the document, elements, media, strokes, arrow ends, threads, messages,
  authors and the model). They are written after the known keys.
- `Document::save` stamps `modified` and writes atomically: a sibling
  temporary file, flushed, then renamed over the old one. A file a newer
  Powermove wrote (`version` above 1) is neither read nor overwritten.

```json
{
  "format": "powermove.storyboard",
  "version": 1,
  "id": "Sb4k9QzX",
  "name": "ENT",
  "created": "2026-12-16T09:00:00Z",
  "modified": "2026-12-16T09:12:44Z",
  "model": { "provider": "aero", "model": "gpt-6.3-astra", "label": "GPT-6.3 Astra", "effort": "high", "image": "gpt-image-2.6-sunburst" },
  "view": { "x": 640, "y": 360, "zoom": 0.75 },
  "elements": [],
  "comments": []
}
```

- `id` is eight ASCII letters or digits, like a project's. Element, thread and
  message ids are too, and they share one set: each is used once in the
  storyboard.
- `model` is the storyboard's AI, which a project created from it runs on. It is
  left out until one is chosen. `provider` is `aero`, `chatgpt` or `claude`.
  `image` is the image model AI redraw uses: an Aero image catalogue id, or
  `chatgpt` for Codex. `ModelChoice::image_model` answers
  `gpt-image-2.6-sunburst` (`DEFAULT_IMAGE_MODEL`) when it is left out. A
  storyboard that chose only its images has an empty `model` string (and needs
  `image`): its projects run the agent the app's agent setting names.
- `view` is the viewport's centre in canvas units and its zoom when the
  storyboard was last closed.
- `elements` are listed back to front.

### Elements

Canvas units are points at zoom 1, and y grows down. Every element has `id`,
`type`, a box (`x`, `y`, `w`, `h`, with `w` and `h` at least 1), and optionally
`frame` (the id of the frame it sits in), `name` and `locked`. An element
without an id gets a new one, and one without `w` and `h` gets its type's size;
an arrow needs no box at all. The type's fields follow, and one left out takes
its default: the first value listed, or the value in parentheses.

| type | Fields | Size when left out |
| --- | --- | --- |
| `footage` | `media`, `in`?, `out`? and `poster`? (seconds of the clip), `muted`? | 480 wide at the clip's aspect, else 480 × 270 |
| `image` | `media`, `generated`? (`prompt`, `model`, `provider`, `from`? frame id, `at`) | 480 wide at the image's aspect, else 480 × 480 |
| `youtube` | `url`, `video` (the 11-character id, taken from `url` when left out), `title`?, `channel`?, `duration`?, `thumbnail`?, `media`? (the download), `download`: `none`, `downloading`, `ready` or `failed` | 480 × 270 |
| `html` | `media`, `viewport` (`w`, `h`; 1440 × 900 when left out), `snapshot`? | 480 wide at the viewport's aspect |
| `file` | `media` (with `kind`?, Finder's kind, and `size`? in bytes) | 240 × 240 |
| `text` | `text`, `size` (24), `weight`: `regular`, `medium`, `semibold` or `bold`, `color` (`#F2F2F2`), `align`: `left`, `center` or `right`, `hug` (`true` keeps the words on their lines and the box to their width; otherwise they wrap at `w`) | 320 × 40 |
| `note` | `text`, `color`: `gray` (the default), `yellow`, `orange`, `pink`, `violet`, `blue` or `green` | 240 × 240 |
| `shape` | `shape`: `rectangle`, `ellipse` or `diamond`, `fill`? (a colour, or `null` for none; left out, the canvas's fill), `stroke`?, `strokeWidth`?, `text`? | 240 × 160 |
| `frame` | `title`, `fill`? (as a shape's) | 960 × 540 |
| `sketch` | `strokes`: `points` (`[x, y, pressure]` from the element's top left), `color`, `width` | Its strokes' extent |
| `arrow` | `from` and `to` (ends), `style`: `curved` or `straight`, `label`?, `color`? | Its path's box |

`media` is `{ "path", "duration"?, "width"?, "height"?, "fps"?, "audio"?, "kind"?,
"size"? }` with an absolute `path`. Colours are `#RRGGBB`.

Frames hold elements: an element in a frame is drawn in front of it and moves
with it, and frames do not nest. Arrows are the only connection. An end is
attached to an element (`{ "element": id, "side"? }`, at the middle of
`top`, `right`, `bottom` or `left`; `auto` or left out picks the side facing
the other end) or free at a canvas point (`{ "x", "y" }`). An arrow's box is
derived from its path and rewritten whenever either end moves.

### Comments

```json
{ "id": "C0mm3nt1", "on": { "element": "a1B2c3D4", "x": 0.92, "y": 0.08 }, "resolved": false,
  "messages": [ { "id": "M3ss4g31", "author": { "kind": "person", "name": "Jude" }, "text": "…", "at": "2026-12-16T09:10:00Z" } ] }
```

A thread is pinned to an element at fractions of its box (0 to 1 across and
down; its top-right corner when left out), so it moves and scales with it, or
to the canvas at `{ "x", "y" }`. An author is a `person` or an `agent`.

### Validation

`Document::from_json`, `load` and every `apply` check the format's rules beyond
its shape. They report every problem, each as one sentence naming the element
or thread and the field, so an agent can fix them all in one pass
(`validate::problems`). The rules include:

- numbers are finite, boxes are at least 1 × 1, and seconds are 0 or more;
- footage `in` comes before `out`, and neither they nor `poster` lie past
  the clip's end;
- `media.path`, `thumbnail` and `snapshot` are absolute paths;
- `video` is a YouTube id, and `url` is not empty;
- `frame` names a frame behind the element, frames sit in no frame, and
  nothing is its own frame;
- arrow ends name elements that exist and are not arrows, and never the
  arrow itself;
- a thread's element exists, every thread has a message, and every message
  has text and an author name;
- an id is used once, the name is not empty, and the view's zoom is above 0.

## Edits

An `Op` is the one way to change a storyboard, from the canvas, the app or an
agent. Ops are JSON objects tagged by `op` (`Op::list_from_json` reads one op
or an array):

| op | Fields | Does |
| --- | --- | --- |
| `add` | `element`, `index`? | Adds an element in front, or at `index` (0 is the back), with a new id and its type's size when they are left out. |
| `update` | `id`, `set` | Replaces the named fields of an element whole (`null` clears an optional one), or a message's `text`. The id and type stay. |
| `remove` | `id` | Removes an element (a frame with what sits in it), a thread, or a message (the first one removes its thread). Arrows on a removed element keep a free end where it was; threads pinned to it stay where it was. |
| `move` | `ids`, `dx`, `dy` | Moves elements (a frame with what sits in it, an arrow's free ends) and threads pinned to the canvas. |
| `resize` | `id`, `x`, `y`, `w`, `h` | Sets an element's box. A frame's elements stay put; a sketch's strokes scale. |
| `order` | `id`, `to` | `front`, `back`, `forward` or `backward` restack a frame with what sits in it and keep an element in front of its frame; a number moves just that element to that position. |
| `frame` | `ids`, `frame` | Puts elements in a frame (bringing them in front of it), or takes them out with `null`. |
| `comment` | `on`, `text`, `author`, `id`?, `message`?, `at`? | Starts a thread; ids and the time are made up when left out. |
| `reply` | `comment`, `text`, `author`, `id`?, `at`? | Adds a message to a thread. |
| `resolve` | `comment`, `resolved`? | Resolves a thread, or reopens it with `false`. |
| `anchor` | `comment`, `on` | Pins a thread somewhere else. |
| `rename` | `name` | Renames the storyboard. |
| `model` | `model` | Sets the storyboard's AI, or clears it with `null`. |
| `view` | `view` | Sets the saved viewport. It is never an undo step. |
| `put` | `element`, `index`? | Puts an element exactly as given: replaces the element with its id (moving it to `index` when given), or inserts it. |
| `thread` | `comment`, `index`? | Puts a thread exactly as given, like `put`. |

Undo restores whole elements and threads with `put` and `thread`.

`Document::apply(&ops)` applies a list in order, all or none. Each op sees the
document as the ops before it left it, and the result must be valid as a whole.
On an error the document is exactly as it was, and the error names the op and
the problem (`Op 2 of 3 (frame): frame F0rm1d00 does not exist.`). After the
ops, the boxes of arrows on anything touched are rewritten from their paths.
The returned `Change` holds:

- `ops`: the ops as applied, with the ids and times they made up filled in;
- `inverse`: ops that, applied to the document as it is now, restore it
  exactly as it was;
- `touched`: the elements and threads it added, changed, moved or removed,
  including arrows that followed a moved element;
- `created` and `removed`: the elements, threads and messages it made and
  deleted;
- `reordered` and `document`: whether the stacking order changed, and whether
  the name, AI or view did.

A list of only `move`, `resize` and `view` ops validates just what it touched,
so a drag stays cheap on a large board.

### History

`History` keeps the undo and redo steps of one open storyboard. A step holds
the ops that undo one change; undoing applies them and keeps the ops that redo
it.

- `record(&change, coalesce)` adds a step, or grows the top step when the
  change before it was recorded with the same `coalesce` key (one drag, one
  burst of typing). When every op of a step restores a whole value, only the
  oldest value of each target is kept, so a long drag stays one small step.
  Restores that put a target back at a position all stay, since moving one
  target shifts the others. Changes to the saved view alone are not steps.
- `seal()` ends the open step, so the next change starts a new one whatever its
  key.
- `undo` and `redo` apply a step to the document and return its `Change`.
  `History::new(limit)` keeps at most `limit` steps.
- `mark_saved()` and `is_dirty()` track whether the file holds the document as
  it is, through undo and redo.

## Geometry

`geometry` works in canvas units.

- **Arrows.** An attached end sits at the midpoint of a side of its element's
  box; `auto` picks the side a ray from the box's centre toward the other end
  leaves through (`facing`). A straight arrow is the segment between its ends.
  A curved arrow is a cubic Bézier whose handles leave each attached end
  perpendicular to its side, as long as half the distance between the ends and
  at most `MAX_REACH` (280), so short arrows stay nearly straight and never
  loop. `arrow_path` returns the path, the shaft to stroke (the path without
  the part under the head), the head's triangle and the label's point halfway
  along. `resolve_ports` and `arrow_path_between` draw an arrow that is not in
  the document yet. The head grows gently with the stroke width.
- **Boxes.** `bounds` is what an element covers, `union` the box round some
  ids, `content_bounds` the box round everything (zoom to fit), and `path_box`
  the box an arrow's path and head cover.
- **Hit testing.** `hit_test(document, point, &HitTest::new(zoom))` returns the
  front-most `Hit { id, part }`. `part` is the `Body`, a frame's `Title` strip
  above its top edge, a selected element's resize handle at a `Corner`, or a
  selected arrow's `End`, so the canvas can pick a cursor. Handles of the
  elements given to `with_selection` win, front-most first, then elements
  front to back. An element in a frame wins over the frame, and a frame's empty
  area hits the frame. Distances are screen points divided by the zoom
  (tolerance 4, handle radius 7, title strip 24), so targets keep their size on
  screen at any zoom. Arrows hit along their path and head, and sketches along
  their strokes. `hits` lists everything under a point, front to back,
  without handles, and `corner_at` finds the resize handle under a point.
- **Marquee.** `elements_in(document, rect)` returns the elements the
  rectangle fully contains, back to front, as Figma selects: a frame stands for
  its elements, and locked elements are left out.
- **Snapping.** `snap(moving, &others, threshold)` shifts a moving box so its
  edges or centre line up with another box's within `threshold` canvas units
  (the screen threshold divided by the zoom), each axis on its own, and returns
  the guides to draw. `snap_resize` does the same for the dragged corner of a
  box being resized while the opposite corner stays. `snap_targets` gives the
  boxes to snap to: every other element but arrows and the elements of moving
  frames.

## Sketches

`freehand::outline(points, &options)` is a Rust port of perfect-freehand 1.2.3
(MIT, by Steve Ruiz). It turns a stroke's `[x, y, pressure]` points into the
polygon that outlines it, thinning with pressure and capping its ends.
`Options` mirrors perfect-freehand's `StrokeOptions`, and `stroke_points` and
`outline_points` are its two halves.

- While a stroke is drawn, `Options::live(width, points)` outlines it, with
  pressure simulated from speed when the input has none.
- When it ends, `bake` writes the stroke as perfect-freehand saw it
  (steadied, with the pressure its outline used), and `compact(points, width)`
  stores it small. `simplify` drops the points its outline does not need:
  Ramer–Douglas–Peucker at a quarter unit, where a point's error is its
  distance from the line through its neighbours plus how far its radius is
  from the one between theirs, so pressure that changes the width stays.
  Positions are rounded to hundredths and pressure to thousandths, and a
  stroke left with two points gets a third midway between them, since
  perfect-freehand draws two points at its default pressure past the first.
- A stored stroke is outlined with `Options::stored(width)` and looks as it did
  live.

## For agents

`flow::flow(document)` is the order a reader follows. Frames are its units: an
arrow touching an element in a frame leads from or to that frame, and arrows
between the elements of one frame order its contents. Arrows define the order
where they exist (a cycle is broken at its first element in reading order),
and a reader follows one branch to its end before the next. Everything no arrow
reaches comes after, in reading order: rows of boxes that overlap vertically,
left to right. `Flow::order` lists every element but arrows, a frame's
elements after it, and `Flow::steps` lists the frames and the elements in no
frame with the arrows leading on from each.

`flow::describe(document)` is the concise outline an agent reads first: the
AI, counts, the flow, each frame and its contents in order, the elements in no
frame, arrows with a free end, and the open threads. Element lines use the
`type` names ops take, and media lines carry the absolute path. From the test
fixture:

```text
Powermove Storyboard “ENT” (Sb4k9QzX)
AI: GPT-6.3 Astra (aero gpt-6.3-astra, effort high); images: gpt-image-2.6-sunburst
13 elements: 2 frames, 1 footage, 1 note, 1 sketch, 1 YouTube video, 1 image, 1 HTML page, 1 file, 1 text, 1 shape, 2 arrows. 1 open comment thread, 1 resolved.

Flow:
- “Scene 1 — Arrival” —“the knock”→ “Scene 2 — Kitchen”

Frames:
1. frame F0rm1d00 “Scene 1 — Arrival” at 0, 0, 1200 × 700
   - footage a1B2c3D4 “Arrival, wide”: arrival.mov, 12.48 s, 3840 × 2160, 23.976 fps, audio; in 2 s, out 8.5 s (/Volumes/Shoot/ENT/arrival.mov)
```

## Tests

`cargo +1.96.1 test -p pm-storyboard --locked --no-fail-fast` from
`apps/native`:

- `tests/format.rs`: the fixture `tests/fixtures/ent.pmstoryboard` (every
  element type, threads and unknown fields at every level) reads and writes
  back byte for byte; newer versions, broken rules and atomic saves.
- `tests/ops.rs`: every op applies, undoes exactly and redoes; failed lists
  leave the document untouched; coalescing and the saved marker.
- `tests/geometry.rs`: arrow sides and curves, hit test parts at different
  zooms, marquee selection and snapping.
- `tests/freehand.rs`: outlines match perfect-freehand's own output for the
  same input (`tests/fixtures/freehand.json`, produced with the npm package),
  and baked, compacted strokes outline as they did live, with the width their
  pressure gave them.
- `tests/flow.rs`: flow order through frames, branches, cycles and
  unconnected elements, and the outline of the fixture. After an intended
  change to the outline, `PM_UPDATE_STORYBOARD_SNAPSHOT=1` rewrites
  `tests/fixtures/ent.describe.txt`.
