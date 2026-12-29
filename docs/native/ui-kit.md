# v4 native UI kit

The components of `powermove/ui` and the native controls they become. Look:
[language.md](design/language.md) and [tokens.md](design/tokens.md). Protocol:
[v4-api.md](v4-api.md).

## Component mapping

All entries below are done at the JSX, six-op wire, Rust recipe, validation and
AccessKit projection layers. Native widget names describe the macOS adapter's
required implementation. System-owned shapes/sizing remain unspecified in the
recipe (`None`), rather than overriding AppKit with invented dimensions.

| Component export | language.md | Native recipe / behavior |
|---|---|---|
| `InspectorRow` (`Row`) | §§5–6,9 Inspector rows | Flexible label slot, ellipsis + full-name tooltip; fixed `value_column` slot, optional leading keyframe/trailing linked-axis action slots outside it, panel `inset`, `row` height; context label association |
| `NumberField` (`NumField`) | §9 Scrubbable numbers | Scrubbable native text input, tabular figures, left alignment, trailing muted units; native transactional scrub and existing Controls typing/arithmetic |
| `TextField` | §9 Controls; §16 | Native text input, opaque binding; existing live editing, commit/cancel and native composition observations |
| `PopUpButton` (`SelectField`) | §9 Buttons and pop-ups | `NSPopUpButton`, `control` height standalone, `field` height inside an `InspectorRow`; typed option values preserved, including null/false |
| `SegmentedControl` (`Segmented`) | §9 Segmented controls | System segmented control; field track, `track_padding` = `control_radius − inner_radius`, floating selected segment, inner radius; arrow/Home/End navigation skips disabled choices, one Tab stop |
| `Checkbox` / `Toggle` (`ToggleField`) | §§1,9,16 | Native **checkbox** for both (switches are Settings-only); placed at the leading edge of the value column with no title (row label is its AX label); boolean/mixed state and native binding driver |
| `ColourWell` (`ColorField`) | §9 Popovers | `field`-square swatch, `control_radius`, authored colour string retained; opens the host colour popover ([panels/inspector.md §7](design/panels/inspector.md#7-colour-popover)) anchored by stable node ID |
| `DisclosureGroup` (`Disclosure`) | §9 Inspector rows | Labelled disclosure button, expanded state, token section typography/insets; collapsed descendants removed atomically |
| `Section` + `SectionAction`, `SectionEye` | [Properties](design/language.md#properties) | A ruled section: a hairline above it, its actions at the heading's trailing edge; `inert` is a quiet title with what adds to it |
| `Values` + `Value`, `Cut` | [Properties](design/language.md#properties) | The panel grid: each `Value` has a `mark` (`MARKS`, or your own letter or glyph), is `bare`, is a `check`, or keeps its name over its well; `Values` lays them out two or three to a line (`flow`). `trailing` stands at the well's end; `Cut` parts two values that share a well. A field inside takes its label and its mark from its place |
| `KeyMark` | [Properties](design/language.md#properties) | A value's keyframe mark: `still` (under the pointer only), `animated`, `key` |
| `List` / `ListItem` | §9 Lists and tabs | Row height, neutral `selected_fill` in a `control_radius` selection shape, selection state; Tab, Enter/Space and disabled guards |
| `Tree` / `TreeItem` | §9 Lists and tabs | Outline/tree roles; the same row/selection rules, explicit expanded state and Left/Right collapse/expand callbacks |
| `ToolbarItem` | §§2–3,8–9 | Native toolbar item; caller supplies symbol/content/copy; active glyph uses accent, rest secondary, padded hit target |
| `SheetAnchor` | §9 Sheets and alerts | Window-modal system sheet, **placed by the system** (centred in the window on macOS 26+); sheet-width token; panel-solid content and separate system frame material |
| `PopoverAnchor` | §9 Popovers | Control anchor, popover-width token, solid floating content; live edit declaration, Esc/outside-dismiss contract, focus scope |
| `ProgressRow` | §9 Progress, tasks and status | System determinate indicator with a finite fraction or indeterminate spinner; no synthetic percentage; AccessKit range only when determinate |
| `EmptyState` | §5; review checklist §3 | Centred heading/reading text with caller-supplied explanation and one action; no lane-authored product copy |

`Segment` and `DisclosureButton` are internal component recipes with their own
Rust tests. No old control, extension, profile or built-in panel is removed.

## Worker and macOS host boundary

The new JSX entry is `apps/native/js/v4/src/components/index.ts`. It intentionally
lives entirely inside this lane's owned directory. Existing `src/ui.ts`, package
exports and compiler aliases are **unchanged**: the owning API/compiler lane must
route `powermove/ui` to this entry, reconcile its compatible aliases and preserve
the other existing exports. Until then, source-level consumers can import this
entry directly. JSX still uses the existing `powermove-v4` adapter and six atomic
ops, without browser layout/style queries.

`pm_surface::kit::Panel::prepare` runs on a worker with an accepted `Arc<Surface>`,
current `pm_design::Tokens`, logical-point layout rectangles, focus and system
glass availability. It resolves recipes, produces a complete AccessKit tree and
returns diagnostics without changing authored data. `PanelHost::enqueue` is the
nonblocking publication seam; `InspectPanelHost` is the Linux double. The real
AppKit/GPUI adapter remains outside the owned paths. The host consumes semantic
`data-pm-component` and `data-pm-slot` markers; these do not implement a CSS engine.
`InspectorRow.value_column` applies to the value slot, never to the full row.

The adapter must use system controls first, give the label slot remaining width,
keep field visuals separate from their padded hit rectangles, tint native focus
with the app accent, and draw custom focus with the recipe's focus token. Glyph
sizes use symbol tokens; fonts use `pm_design::TEXT_FONT`. Recipes expose neutral
selection and hover colours and separate solid content from floating frame
materials. A toolbar host owns its material once; it must not stack a second
glass surface for each item. Accessibility notifications rebuild tokens and
republish recipes: contrast colours/borders, solid transparency fallback, and
reduced-motion cross-fades all come from pm-design.

Every descendant reaches `accessibility_tree`; labels resolve directly or through
row IDs. Numeric values include units, native text observations are preserved,
and checkbox/mixed, selected and expanded states have AccessKit representations.
`focus_order` follows the accepted tree's visual depth-first order with existing
Interaction rules. The shell must reconcile focus, activate transient scopes,
apply focus requests and restore trigger focus after closing an anchor. Hidden
content is absent from both focus and the AccessKit tree.

`accessibility_action` checks the expected surface revision, declared action,
target, enabled state and typed value, then returns a `NativeAction` for the
native input queue. The host must additionally check panel/realm generation and
graft/namespace IDs into the window tree. It must route native actions through
Controls/Bindings and native focus/selection/anchor handlers, never call JS
synchronously. `Click` on a native field uses its native driver; purely v4
selection callbacks are enqueued to the worker.

`NumericScrub` uses logical accumulated coordinates (including motion beyond the
screen), token drag threshold, property step/speed, Shift/Option, finite checks,
bounds and one Bindings begin/write/commit or cancel. It snapshots the original
binding; cancel before reconciliation on destroy/disable/rebind. Queue errors
remain retryable, including pointer capture after a failed first write. Finishing
is idempotent; a finished gesture cannot start again. The shell executes pointer
capture/lock, cursor restoration and edit-text effects. Existing Controls owns
separate typed drafts and commit/blur/Escape; large finite authored numbers
survive rounding without overflow, and typed finite commits do not acquire
scrub clamping. Wheel editing is deliberately left unbound pending the design
item below; ordinary inspector scrolling cannot accidentally edit values.

## Diagnostics

`validate_panel(surface, tokens, layout)` emits stable ID/property diagnostics:

- `missingLabel`: unnamed component/control or unresolved/blank label reference.
- `nonTokenValue`: literal visual values, unknown token names or wrong token
  families, after the stylesheet cascade. Only structural keywords are literal.
- `smallHitTarget`: actual logical layout hit width/height below `metrics.hit`
  (24 pt), or non-finite geometry. Actual geometry takes precedence over declared
  token minimums. Without layout, both token minimum dimensions are required;
  absent dimensions report `missingHitTarget`.
- `missingAnchor`, `invalidProgress`, `unknownComponent`: invalid kit descriptors.

Diagnostics do not mutate/reject a previously accepted surface or change v1–3
admission semantics. The app must surface diagnostics to extension authors and
agents and supply actual hit rectangles after native layout; token minimums alone
do not certify the rendered panel.

## DESIGN-TODO(opus) resolutions (design review 2026-11-01)

Review: design/reviews/na-cloud-uikit.md.
Rules: [design/panels/README.md §5](design/panels/README.md#5-resolutions-of-the-ui-kit-design-todos).

1. **Segmented-track padding** = `control_radius − inner_radius` (concentric
   math, no new token). Implemented as `Recipe::track_padding`.
2. **Wheel editing** — designed: a wheel event edits a hovered number only
   after the pointer rests `motion.wheel_rest` (0.5 s, new token) with no
   scroll of the container in that time; discrete wheel, or trackpad with ⌥;
   one undo step. Still unbound in code until the token and gesture land
   (follow-up F1).
3. **Colour picker contents** — specified in
   [design/panels/inspector.md §7](design/panels/inspector.md#7-colour-popover);
   the host owns the popover.
4. **Tree indentation** = `metrics.tree_indent` (16, new token; AppKit's outline
   default). Disclosure `chevron.right` at `symbol_inline` in a `hit` square.
   Until the token lands, hosts use the system outline indentation (also 16)
   (follow-up F2).
5. **Checkbox/switch placement** — inspector and panel rows use a checkbox at
   the leading edge of the value column, untitled; `Toggle` now renders and
   announces as a checkbox. Switches appear only in Settings.

## UI kit part 2 — additive panel kit (2026-11-01)

This section supersedes the earlier F1/F2 implementation status. The six-op
protocol and v1–3 extension paths are unchanged. Added exports: `SettingsRoot`,
`Switch`, `SecureField`, `FormGroup`, `FormRow`, `PushButton`, `ColourPopover`
(`ColorPopover`), `ViewerGizmo`, `ViewerOverlay`, `Banner`, and `ColorWell` as an
alias of `ColourWell`. `ColourWell` accepts `minimal`; `EmptyState` accepts an
optional decorative SF Symbol slot and an optional action. Pop-up options accept
separators, key equivalents and details; `widthSample` requests native measurement
of that string plus the system chevron. Separators are absent from primitive
selectable options, so neither keyboard nor binding edits can select one.

The new components publish through `Panel::components`, `Panel::decorations` and
AccessKit. `Component::ALL` retains the original catalog; `Component::catalog()`
adds `ADDITIONS`. Settings switches require `metadata.hostWindow: "settings"` on
the top-level content root (`SettingsRoot` provides it). The shell must verify
that declaration against its actual host window. Existing `Toggle` remains a
checkbox. Form titles sit outside the card; native form layout centres controls
on the label line and keeps wrapped detail below it. Native group separators
use the specified leading inset. Increase Contrast enables field/card outlines
using `metrics.border` and `colors.separator`, and strengthens gizmo keylines.

`SecureField` accepts an opaque native binding, with no value, child text or
input/change callbacks. The JSX entry rejects those inputs before publication;
AX projection never includes a secure value or text-setting action. Raw invalid
surface descriptors receive `secureValueOnSurface` diagnostics, not a claim that
the generic surface is a secret store. The AppKit adapter must keep secure editor
buffers and Keychain operations entirely outside the surface and JS, using
`SecureFieldHost`. The Linux `InspectSecureFieldHost` records only IDs, binding
references and native commands.

`ColourPopoverHost` owns the native picker and `NSColorSampler`; the Linux
`InspectColourPopoverHost` records its commands. The picker recipe describes the
SB area, hue/opacity controls, geometry, Fill modes, document recents and required
native AX axes. `ColourEdit` starts a binding transaction only on preview;
outside dismissal commits, Escape cancels, and opening/dismissing without editing
never normalizes or rewrites an authored colour string. The native adapter still
must create/graft the picker controls (including hex, gradient stops and recents)
and their live values, implement the specified rings/checkerboard using the
design tokens, and report native dismissal to the worker. The recipe and Linux
AX projection do not certify a rendered colour picker.

Viewer handles describe transform, rotation, anchor, path vertices and tangents
in display points, retain authored positions, pad targets to `metrics.hit`, and
use the dark palette over media. `Panel::over_image` includes plain text and
symbol descendants so their token styles also resolve with that palette.
`prepare_with_palettes` accepts the active theme's dark tokens while the window
is light; the simpler preparation methods use standard dark tokens in a light
window and retain supplied theme patches in a dark window. The production host
must supply the theme's dark palette. Viewer overlays use the permitted glass
material with solid dark fallback, enter/exit cross-fades, Reduce Motion timing,
and a token deadline that pauses for hover, an open menu or keyboard focus.
`BannerSlot` holds one banner, replaces its deadline and dismisses after the
specified four seconds unless it has an action. Banners publish medium AX/live
announcements (high for errors); inline notices use solid panel-secondary fill.

`NumericWheel` consumes native normalized notches only after both pointer rest
and absence of actual container scrolling meet `motion.wheel_rest`. Pointer
motion beyond `metrics.drag_threshold` restarts the gate. Discrete wheels are
eligible; trackpads require Option, which gates them without reducing the step.
Shift multiplies by ten; Option on a discrete wheel multiplies by one tenth.
One sequence uses one Bindings transaction, closing after the rest interval
following the last event, including events clamped at a bound. Failed queue
operations are retryable; an unwritten begin is cancelled on timeout. Retired,
disabled or rebound controls cancel the original binding. The host must notify
actual scrolling (including momentum), normalize native device units, schedule
`tick`, call `leave`, and cancel before Bindings reconciliation on retirement.
No event is captured while the rest/modifier gate is closed.
