# Remote DOM

Powermove 1 panels draw with the DOM, but their code runs in a V8 realm. The remote
DOM joins the two: the realm edits a mirror document, and a WebKit page shows it.

- `apps/native/crates/remote-dom` (`pm-remote-dom`): the protocol and the router
  that admits batches between the realm and the page.
- `apps/native/js/remote-dom/src/shim.ts`: `RemoteDOM`, the document the realm sees:
  nodes, selectors, forms, event dispatch and layout reads. Built on LinkeDOM and
  css-select, with its own event dispatch, form state, namespaces and geometry.
- `apps/native/js/remote-dom/src/applier.ts`: `PageApplier`, which applies batches to
  the page and sends its events and layout back. It runs no extension code, and refuses
  scripts, inline handlers, executable URLs, embedded browsing contexts and `srcdoc`.

How the realm is hosted: [compat-realm.md](compat-realm.md) and
[compat-host.md](compat-host.md).

## Protocol

Version 1 is JSON, with no function source, eval, pixel buffers or live service
objects. A session is `{panel, generation}`. Each generation gets its own router,
realm mirror and dedicated page. Never rebind an old node id to a new generation.
Both directions must use ordered queues. Disposing a page fences that generation;
restart with a larger generation and reconstruct from the owning realm/state.
Persistent project/profile state remains the kernel's responsibility.

Reserved ids: document **1**, html **2**, head **3**, body **4**, window **5**;
new nodes begin at **6**. All ids/sequences are exact positive JavaScript integers.
Detached nodes retain identity until generation retirement. `remove` detaches;
it does not destroy held objects. Fragments are local construction containers;
insert their children explicitly, as the shim does, rather than mounting the
fragment itself. The initial document roots must remain mounted.

A batch is `{version, session, seq, caused_by, ops}`. `seq` starts at 1 and is
contiguous; `caused_by` is null or the last delivered event sequence. Operations:

| Operation | Meaning |
| --- | --- |
| create | Element/namespace, text, comment or fragment, initially detached |
| insert / remove | Reparent/reorder using stable ids and a nullable before anchor |
| attribute / text | Exact strings; null removes an attribute; namespace is explicit |
| property | Typed allowlist for form values/checked/selected/disabled/etc.; never arbitrary property assignment |
| listen | Event type, enabled state, and explicit observe/block default-action policy |
| focus / blur | Focus command, with preventScroll for focus |
| selection | Input/textarea selection using UTF-16 offsets/direction |
| range | DOM selection anchor/focus ids and UTF-16/child offsets; null clears |
| scroll | Coordinates and auto/instant/smooth intent |
| measure | Asynchronous request for element rectangles, scroll/client dimensions and computed styles |
| observe_resize | Reference-counted subscription to page resize snapshots |

The page returns `applied`, `event`, `layout` or `fault`. `applied` acknowledges
DOM application, **not paint or scanout**. Events include their visible applied
revision, target id, flags and allowlisted scalar data; value, checked, selected
options, caret and related-target state are installed before realm callbacks.
Input/change, focusin/out and selectionchange have internal subscriptions even
when extension code has no listener. Native trust is carried as event metadata.
No DOM object or arbitrary callback crosses the boundary.

Rust validates against staged state before queue publication. It rejects unknown
ids, duplicate ids, cycles, invalid anchors, malformed/oversized messages,
unsupported versions, stale panels/generations, replayed events, unsafe property
names, executable content and invalid geometry. Failed admission or a full queue
does not advance the router. Its copy-on-write view per in-flight revision lets
an event from the still-visible tree survive a newer **queued** removal. Applied
acks retire older views. An unexpected page apply failure fences the generation
and preserves router inspection; there is no success-shaped partial recovery.

`TrySink<T>` has a no-wait/no-side-effect-on-error contract. `bounded_channel`
provides a std `SyncSender::try_send` implementation; the receiver is drained on
the actual page/realm owner. Full and disconnected queues are distinct failures.
The JS sender retains the exact refused batch and subsequent deltas; call
`flush()` when the native queue becomes writable. Applied feedback also wakes
pending work. Do not busy-poll, drop accepted keystrokes, or substitute a blocking
send/evaluateJavaScript/reply wait on the UI thread.

Default Rust admission limits: 1 MiB serialized messages, 16,384 operations,
100,000 retained nodes and 8 in-flight batches. The shim targets 2,048 operations
and a conservative 128 KiB operation estimate per chunk, preserving ordering
across large mounts. Limits are configurable and must agree at the host boundary.
A single operation is not truncated or split in the middle of an authored string;
a host-limit refusal must be surfaced/retried with an appropriate admission policy.
These limits do not authorize silently dropping panels or user content.

For a dedicated production V8 realm, construct `RemoteDOM` with
`realmGlobal: globalThis`, then call `installGlobals()`. This preserves
`window === globalThis` and the runtime's injected timers/network/PM globals.
That bootstrap mutates the dedicated realm; retire the realm as a unit. The
separate-window default and restore callback are for isolated tests/embedding
without taking over the host's own global object. Supply native frame scheduling
through the explicit options; do not invent display cadence in the shim.

## Event, form and layout semantics

Capture → target → bubble runs in V8 against a snapshotted propagation path.
Listener identity/capture, once, passive, AbortSignal, removal during dispatch,
stopPropagation/stopImmediatePropagation, `this`/currentTarget, on-event properties,
exception isolation and cancelable/defaultPrevented all follow the DOM.

Form values have property state separate from default attributes. An incoming
native edit is installed before listeners and is not echoed back merely because
it was observed. A queued property/selection/focus update causally older than a
newer browser edit does not overwrite that edit; updates caused by the delivered
event remain eligible. Native select state includes the selected option indices,
so Svelte's `:checked` queries see current property state. Moving a real input
retains its identity. Cloning copies current form values and never listeners.
String-valued successful controls can be read with the realm FormData adapter;
file controls explicitly require host file capabilities.

Two important compatibility boundaries remain explicit:

1. **Cancelling a browser default.** `observe` forwards the event without blocking its
   default; a later `preventDefault` in the realm is reported through
   `lateCancellation`, or recorded for inspection. `block` always cancels the default
   in the page, so it only suits controls that cancel every time. A conditional cancel
   of text insertion, checkbox activation, navigation, clipboard, focus or IME is not
   supported.
2. **Layout reads are synchronous, as a browser's forced layout.**
   `getBoundingClientRect`, client/scroll dimensions and getComputedStyle (per
   property, when read) return the page's layout as of the current document: a
   read the page has not measured since the document changed sends the pending
   changes with a measure request and the realm's worker waits (250 ms; 3 s for a
   page still loading) for the page's answer, which the host routes straight to
   the waiting realm (`measureSync`, `dom.measureSync`). The main thread never
   waits. Unchanged documents read the cache without a round trip; an unanswered
   read keeps the cache and reads stop waiting for a second. Resize observers hear
   about a change once, after the task that found it. `layoutStatus(node)` and
   `await measure(node, styles)` remain.

The basic Range/Selection adapter supports text selection, collapse, anchor/focus,
selectAllChildren, range endpoints/cloning and contextual fragments. It is not
all of DOM Range. Scroll writes keep authored coordinates locally until page
snapshots report the clamped ones. ResizeObserver uses page snapshots.
MutationObserver delivers attributes and old values; childList, characterData and
detached subtrees are not complete.
