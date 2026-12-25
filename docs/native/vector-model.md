# Vector document model

Shape paths live at `layer.d.paths`; mask paths live at `layer.masks[].path`.
Both use the same schema. Paths keep their existing IDs, parent IDs, and
transform channels. Stored key times use seconds in layer time.

| Field | Meaning and defaults |
|---|---|
| `path.p.path` | The Path channel. `v` and every `kf[].v` hold `{contours: [{closed, points}]}`. `g.<pathId>.path` addresses a shape path and `mp.<maskId>.path` addresses a mask path. |
| `points[]` | `id`, `x`, `y`, `inX`, `inY`, `outX`, `outY`, `mirroring`, and `cornerRadius`. Coordinates, relative handles, and radius use path pixels. Omitted handles and radius are zero. Mirroring uses `none` (default), `angle`, or `angleAndLength`. Legacy vertex records can also carry `mirroring` and `cornerRadius`. |
| `path.p.path.kf[].morph` | Settings for the pair starting at this key. `startPoint` is a zero-based destination index. `direction` is `clockwise` or `counter`. `matching` defaults to `auto`. In `manual`, `pairs` contain zero-based `fromContour`, `fromPoint`, `toContour`, and `toPoint`. |
| `fillPaint`, `strokePaint` | Optional paint on the path or layer content. `kind` is `solid`, `linear`, or `radial`. A solid uses `color`. A linear paint uses `x1`, `y1`, `x2`, and `y2`. A radial paint uses `x1` and `y1` as its centre, `radius`, and optional `focalX` and `focalY`. Points and radius are in path pixels. An optional six-number affine `transform` maps the gradient to path space. `stops` contain `position` (0–1), CSS `color`, and `opacity` (0–100, default 100). Paint `opacity` is also a percentage. |
| `strokeStyle` | Optional on the path or layer content. `cap` is `butt`, `round`, or `square`. `join` is `miter`, `round`, or `bevel`. Absent fields use butt, miter, miter limit 10, and centre alignment. `align` is `inside`, `center`, or `outside`. `dashArray` is a list of lengths in path pixels. `dashOffset` is animatable in path pixels. |
| `fillRule` | Layer default or per-path `p.fillRule`. `nonzero` (default) or `evenodd`. |
| `d.shapeAnimators` | Ordered list of animator records. Each has an `id`, a `kind`, and optional `enabled` (default true). A `pathId` scopes a migrated entry to its original path. See parameters below. |
| `followPath` | On a following layer. `layerId` and `pathId` identify the target in the same composition. `progress` is an animatable percentage and `orient` is an animatable switch. |
| `d.svgSource`, `d.svgId`, `d.importNotes` | A linked group stores `svgSource: {path, contentHash}` and an optional import report in `importNotes`. The report stays in project data and agent results. Each imported child stores its matched SVG ID in `svgId`. |

Existing files may omit every new field. Typed records follow the document
codec and preserve absent fields, unknown fields, and unrecognized values.
Numeric, switch, and text animator parameters accept a direct value or a
standard `{v, kf, expr}` channel.

| Kind | Parameters |
|---|---|
| `trim` | `start` and `end` (%), `offset` (degrees), `mode` (`together` or `individually`) |
| `offset` | `amount` (px), `join`, `miterLimit` |
| `wiggle` | `size` (px), `detail` (per 100 px), `speed` (per second), `correlation` (%), `seed` |
| `roundCorners` | `radius` (px) |
| `zigZag` | `size` (px), `ridges` (per segment), `smooth` |
| `puckerBloat` | `amount` (−100 to 100%) |
| `twist` | `angle` (degrees), `centerX`, `centerY` (px) |
| `repeater` | `copies`, `x` and `y` (px), `rotation` (degrees), `scale` (%), `fadeStart` and `fadeEnd` (%), `delayFrames`, `centerX` and `centerY` (px, the point copies turn and scale about) |

## Older projects

On open, legacy vertex channels are sampled at the union of their key
times to make the Path track. The original curves and expressions stay in
the document so older animation plays back exactly until the Path track is
edited. Animator entries migrated from per-path trim and repeater channels
also preserve the original playback until the stack is edited. File and
library opens use the same migration.

A linked SVG group can store its retained media ID in the existing
`d.svgSourceAsset` field.

## Native commands

Use `pm_kernel::commands::vector::VectorCommand` inside the existing transaction
registry. `MaskCommand::AddPath` creates a shape or mask path, then
`VectorCommand::EditPath` edits it. The first click can put both commands in
one transaction. Use `VectorCommand::SetStyle` with `VectorStylePatch` for
new pen settings (round cap and join, width 6, and fill disabled).

`EditPath { layer_id, path_id, time, edit }` takes a shape or mask **path ID**,
and a **composition time** in seconds. Contour and segment indices are
zero-based, and point edits use both a contour index and a point ID. The
public `PathEdit` enum covers Append (also prepend), EditPoints (batch),
Insert, Delete (batch), Bend, Cut, SetClosed, Reverse, OutlineStroke, Key,
SetMorph, SetMorphGeometry, and SetMorphTarget. A morph pair is identified by the time of its
earlier key. SetMorphTarget samples the named source layer and optional path
at the playhead. SetMorphGeometry writes an already parsed shape. The
optional geometry `name` labels the thumbnail. New point and cut endpoint
IDs come from the caller. The Point X / Y diamond calls `PathEdit::Key` at the
playhead. The Path row and Point diamond read the same key. Editing a point’s
coordinates on an animated path adds or updates the whole Path key.

A preset rectangle, ellipse, polygon, or star can enter point editing with
`VectorCommand::ConvertShape { layer_id, path_id, time }`. To draw on an
existing preset, include the conversion and `MaskCommand::AddPath` in the
same transaction with separate path IDs. The converted outline keeps samples
at the union of the preset's geometry key times, including size and radius.
It uses the original preset curves until the first Path edit. Undo restores
the preset with its original controls.

Style, animator, and follow-path fields that can hold keys use these addresses.

| Address | Property |
|---|---|
| `g.<pathId>.path`, `mp.<maskId>.path` | Path |
| `g.<pathId>.strokeStyle.<field>` | Path stroke style |
| `g.<pathId>.fillPaint.<field>`, `g.<pathId>.strokePaint.<field>` | Path paint |
| `c.strokeStyle.<field>`, `c.fillPaint.<field>`, `c.strokePaint.<field>` | Layer style |
| `sa.<animatorId>.<field>` | Shape animator parameter |
| `followPath.progress`, `followPath.orient` | Follow animation and tangent orientation |


## MCP and Aero

Scripts draw and animate shapes with `pm.shapes`: `svg` (markup or a path's
`d`, through the SVG importer, each part anchored on its own middle), `draw`,
`morph` and `animate`. Below it, `add_svg` takes `svg`, `name`, `from`,
`duration`, `position` and `scale`, and point edits go through `edit_vector`.

Send an `edit_vector` operation to `apply_commands` with `target`, `action`,
optional `time` (composition seconds), and the applicable `pathId`,
`animatorId`, or `patch`.

| Actions | Patch |
|---|---|
| `convertShape` | Uses the supplied `pathId` to convert a preset into an editable outline. |
| `addPath` | Optional `maskId`. On a non-shape layer the new path is a mask. |
| `append`, `prepend` | `point` with its ID, position and optional handles, and optional `contour` |
| `editPoints`, `delete` | `points: [{contour, pointId, patch}]`. Delete requires only IDs and contour indices. |
| `insert`, `bend` | `contour`, `segment`, `t` (curve parameter), plus `pointId` for insert or `dx`, `dy` for bend |
| `cut` | `contour`, `pointId`, and the new `duplicateId` |
| `close`, `open`, `reverse`, `outlineStroke`, `key` | Optional `contour` for close and open |
| `setMorph` | Outgoing pair settings, and `ease` for the way to the next key |
| `morphToLayer` | `sourceLayerId`, optional `sourcePathId` |
| `morphToGeometry` | Whole Path geometry, or `geometry` as a path's `d` |
| `setStyle` | `fillPaint`, `strokePaint`, `strokeStyle`, `fillRule`, `fillEnabled`, `strokeWidth` |
| `addAnimator`, `setAnimator` | Animator record. Add initializes parameters by kind. |
| `removeAnimator`, `reorderAnimator` | Reorder requires `index` |
| `setFollow` | Follow binding, or `null` to clear |
| `staggerChildren` | `frames`, `order` (`layer`, `fromCenter`, or `random`), and optional `seed` |

Use `set_property`, `replace_keyframes`, and `set_easing` for the channel
addresses listed above.
