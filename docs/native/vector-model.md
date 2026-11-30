# Vector document model

Shape paths live at `layer.d.paths`; mask paths live at `layer.masks[].path`.
Both use the same schema. Paths keep their existing IDs, parent IDs, and
transform channels. Addresses below use seconds in layer time.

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
| `d.svgSource`, `d.svgId`, `d.importNotes` | A linked group stores `svgSource: {path, contentHash}` and optional string notes. Each imported child stores its matched SVG ID in `svgId`. |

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
| `repeater` | `copies`, `x` and `y` (px), `rotation` (degrees), `scale` (%), `fadeStart` and `fadeEnd` (%), `delayFrames` |

The model slice defines these storage fields. Engine evaluation, migration,
and editing commands are being implemented on the same branch.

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
SetMorph, and SetMorphTarget. A morph pair is identified by the time of its
earlier key. SetMorphTarget samples the named source layer and optional path
at the playhead. New point and cut endpoint IDs come from the caller.

Style, animator, and follow-path fields that can hold keys use these addresses.

| Address | Property |
|---|---|
| `g.<pathId>.path`, `mp.<maskId>.path` | Path |
| `g.<pathId>.strokeStyle.<field>` | Path stroke style |
| `g.<pathId>.fillPaint.<field>`, `g.<pathId>.strokePaint.<field>` | Path paint |
| `c.strokeStyle.<field>`, `c.fillPaint.<field>`, `c.strokePaint.<field>` | Layer style |
| `sa.<animatorId>.<field>` | Shape animator parameter |
| `followPath.progress`, `followPath.orient` | Follow animation and tangent orientation |
