# Pro editing commands

Ripple, roll, slip and slide, linked clips, source-monitor edits and the J/K/L
shuttle, as typed kernel commands (`apps/native/crates/kernel/src/commands/`:
`pro_edit`, `pro_links`, `pro_source`, `pro_transport`). `ProAction` carries the same
actions to panels and agents. They sit beside `TimingCommand`, whose behavior
extensions rely on.

## Timing and links

The catalog exposes `Command::ProEdit` and `Command::ProLink` (also `From` their
public command types). All identities are layer/composition/group ids. A
`TrackTarget { group_id, track }` identifies an authored lane; absent track is
lane 0, and absent/null group means the composition's root. Nothing uses cached
stack indices. Times and deltas are f64 composition seconds; ranges are half open.
The one-frame minimum uses the edited composition's FPS. No subframe input is
silently snapped. Pointer callers send total deltas through
`update_gesture_from_start`; commit/cancel use the existing gesture APIs.

| API | Behavior |
| --- | --- |
| `ProLinkCommand::Link` | Pair exactly one video and one audio clip in the same composition at their present sync relation, with a caller-supplied fresh link id. Different assets and manually synchronized clips are valid. Unlink before relinking. |
| `Unlink` | Remove both members' edit-link metadata; one undo step. |
| `linked_selection(root, ids, bypass)` | Expand by persistent pair identity, deduplicated in caller-first order. Selection itself remains ephemeral through the existing selection transaction. |
| `sync_badges(root, id)` | Signed timeline-seconds offset for both peers. Positive means that member is later relative to the recorded relation. UI formats seconds at the composition FPS. |
| `ProEditCommand::Move`, `Trim`, `Slip` | Explicit linked expansion or bypass. Move retains local animation/source; In trim advances source and rebases local keys; slip changes source offset by delta × each member's rate, without moving the strip or keys. |
| `Delete` | Delete the expanded set, preserving ordinary deletion/unparent behavior. Bypassing a pair also removes its survivor's link metadata, with lock checks and undo, so there is no dangling pair. |
| `Split` | Caller supplies each tail's layer id by original layer id and one new tail-pair link id. Rebase keys and source, clear transitions/fades at the cut, retain all other authored and opaque data. Both halves retain at least one frame. Splitting a linked member alone requires unlinking first. |
| `RippleDelete` | The selected clips cover one contiguous union of time. Close that interval on explicitly targeted tracks. Reject a surviving clip intersecting the removed interval, ambiguous gaps, crossing suffix clips, or an omitted linked suffix peer. |
| `RippleTrim` | Out delta changes duration and shifts the downstream suffix by that delta. In delta advances source In and shortens duration, keeping the timeline In fixed and shifting the suffix by the negative delta. Linked trim targets must share timeline bounds. |
| `Roll` | Explicit adjacent A/B on matching tracks: A's Out and B's In change by delta. Combined outer bounds remain fixed; B's source/keys retain absolute authored time. Linked pairs roll together. |
| `Slide` | Explicit adjacent A/B/C on matching tracks: B moves by delta with duration/source/local keys unchanged; A's Out and C's In compensate. Outer bounds remain fixed. Linked triples slide together. |

Document metadata is additive per layer:
`editLink: { id, phase }`, where `phase = from - trim / rate` at link creation.
The sync error is `(from - trim / rate - phase)` minus the peer's value. Thus
ordinary trims and identical moves/slips preserve sync, deliberate bypass shows
the offset, and manually aligned different sources start at zero. Link identity
is unrelated to transform `parent`, `group`, and the scale-link switch. Unknown
project/layer/content/channel fields survive edits. A malformed/orphaned link
refuses linked edits with a diagnostic; it is never silently discarded.

These commands accept static-timing video and audio strips.
Source timing keys/expressions and enabled time remapping require explicit
property edits; the existing general layer commands remain available for other
layer kinds. This is an admission boundary, not a project-open restriction.
Moves need no media IO or known source duration; source-changing edits require
finite asset-duration metadata and enough handles. Audio stays at unit rate.
Every affected clip and ancestor is lock-checked; generated origins also respect
protected hand edits. A locked downstream clip refuses the entire operation,
including any earlier planned changes. No clamp conceals an exhausted handle.
Composition duration stays authored; extend it explicitly before an edit that
would push a clip past its end. Track scope never widens implicitly for links.

## Source-monitor edits

`Command::ProSource(ProSourceCommand)` resolves `EditPoints` before planning.
Each source/timeline mark is optional. Three marks determine the fourth; four
consistent marks are accepted. If both source marks exist and neither timeline
mark exists, playhead supplies timeline In. Two marks, negative/resolved-negative
points, reversed/zero ranges, nonfinite values or inconsistent durations refuse.
There is no implicit rate change or fit-to-fill. Source and timeline duration
must match exactly within the arithmetic comparison epsilon (1e-8 seconds).

`SourceTarget` explicitly names video/audio, a track/group id and a fresh layer
id. One source stream can target one lane; an A/V edit uses distinct lanes and
a fresh persistent pair id. Video-only inserts disable embedded audio;
audio-only uses an audio strip referencing the source asset. Audio from a video
requires imported `hasAudio: true` metadata. Asset duration is required, and
imported video dimensions are used when available. New clips reuse the kernel's
`make_layer` defaults rather than inventing renderer-specific transforms.
Target groups must exist in that composition and be unlocked. Group headers
are containers, not clips on their root track.

Insert splits a crossing strip and shifts its tail and the suffix by the exact
inserted duration on targeted tracks. Overwrite retains only the portions
outside the interval, without rippling. Keys and source positions are rebased
for each retained tail; effects, masks and unknown content survive. The caller
supplies `SourceSplit` ids only for originals retaining both sides. Those ids
must match exactly, and paired tails need one shared fresh pair id. Both tracks
of existing linked clips must be targeted and receive matching fragments;
otherwise the edit refuses. Entirely removed clips remain recoverable through
the standard transaction history, including after PMV save/reopen. Surviving
transform children are unparented as in ordinary deletion. Untargeted content
and composition duration remain authored.

## Shuttle

`commands::pro_transport` exposes `ShuttleState`, `ShuttleInput` and
`ShuttleOutcome`. This is UI/transport state, not an undoable document command.
`dispatch` is pure; the actor owns publication through the existing
`StateOp::Ui` / `StateTransaction`. `from_transport` hydrates old `{time,playing}`
facts and richer `{rate,playRange,returnTime}` facts, with clock availability
and composition FPS supplied by the host. `transport_value` validates and merges
the result while retaining unrelated/extension transport fields. Capability is
never asserted by persisted data. Publishing it changes
no document revision, dirty state or history.

J/L during playback select reverse/forward 1×, advancing to 2× for another
press in the same direction (capped at 2×); switching direction starts at 1×.
K stops and snaps the time to a composition frame. When paused or the native
clock is unavailable, J/K/L return `Declined` so the legacy event/property
binding may run once. Explicit Reverse (Control-J) starts from paused.
PlayAround (Control-Shift-Space) takes explicit before/after/duration bounds,
starts at the clamped range start at +1×, and records the original return time.
`observe_clock` consumes the engine's actual observed time, stops at the
composition/range boundary and restores the return time after play-around.
It does not invent a wall-clock/audio scheduler. Nonfinite/malformed ranges
return errors rather than panicking or requesting fallback replay.
