# v4 native extension surfaces

How a v4 panel reaches the screen: JSX in a V8 realm (`apps/native/js/v4`,
`powermove-v4`) publishes a checked tree of native nodes
(`apps/native/crates/surface`, `pm-surface`).

## Protocol and ownership

JSX uses pinned Preact 11.1.1 with a virtual element adapter. Nodes obtain their
own virtual owner document; **no global DOM, Node or Chromium is needed**. This
adapter has no browser layout/style query API. The browser-target bundle runs in
a test context without `process`, `Buffer`, `window` or `document`. `@prefresh/core`
1.5.9 is a separate development entry. Compatible hook state survives Refresh;
compiler-supplied changed hook signatures or explicit reset discard incompatible
state. The compiler must register stable module/export identities and signatures.

`createRoot(transport, onError?, options?)` exposes `render`, `flush`, `dispatch`,
`dispatchNative`, `drive`, `observeInput`, `capturePointer`, `releasePointer`,
`setStyleRules`, `inspect`, `dispose` and `recover`. Options carry the surface
generation and an independent asynchronous native/worker retirement callback. Hook updates schedule worker microtasks
and commits even without another UI event. Explicit flush is available to headless
hosts. Roots share Preact's update queue but own documents, IDs, commit queues and
accepted snapshots. The optional error callback and fenced inspector report
asynchronous failures. Hosts must dispose roots when retiring a panel/realm.

The transport is asynchronous, owned by the JS worker. It sends exactly one
complete batch at a time per root, then awaits `{accepted, revision, error?}`.
The UI thread never waits on JS. A native worker validates/stages; the shell
receives an immutable accepted `Arc<Surface>` as a `Publication`. A renderer
must enqueue, not call JS synchronously. Kernel mutations stay with pm-kernel:
`BindingSink::enqueue` is the nonblocking adapter seam, not a second writer.

```json
{"baseRevision":0,"ops":[{"op":"create","id":1,"type":"button"},{"op":"setProps","id":1,"patch":{"label":"Run"}},{"op":"insertBefore","parent":0,"id":1,"before":null}]}
```

| Operation | Meaning |
|---|---|
| `create(id,type)` | Fresh monotonically increasing safe-integer ID; declared primitive only |
| `insertBefore(parent,id,before)` | Insert/reparent/move; null anchor appends; an existing sibling is required |
| `remove(id)` | Explicit subtree destruction; root 0 cannot be removed |
| `setProps(id,patch)` | Structured finite JSON data; null removes a property |
| `setText(id,text)` | Exact authored text; cannot implicitly destroy child nodes |
| `setListeners(id,flags)` | Replace the complete event-declaration map; callbacks stay in JS |

Root 0 exists before the first commit. IDs are local to a surface; routes must
also carry the owning panel/realm generation. Acknowledged IDs never recycle, so
late events cannot target a different element. Rejected IDs are not consumed.
Temporary detached nodes are allowed inside a batch; the final tree must be rooted,
acyclic, uniquely parented and fully attached. Leaves cannot contain children.
Known malformed prop types, stale revisions, unknown primitives, missing targets,
bad anchors, unsafe/reused IDs, cycles, orphan nodes and resource-limit violations
reject the **entire** commit. Nodes, input state, styles, IDs and revision remain
unchanged. Unknown properties are retained and returned as `unknownProp`
diagnostics, never fatal merely because their name is unknown.

Defaults: 100,001 retained nodes including root; 600,000 operations; 256 levels;
16 MiB encoded commit. Limits are configurable by the host. Encoded byte length is
checked before wire decoding and again for directly constructed commits. JSON
wire decoding rejects unknown operation/envelope fields. An accepted batch advances
one revision, including an explicit empty batch; JS avoids sending empty batches.

A rejection/transport error fences that JS root and preserves its accepted snapshot.
`dispose()` is idempotent and releases JS handlers, hook effects and local queues
even while fenced. Healthy disposal sends the normal remove batch; fenced disposal
sends **no additional surface mutation**. In both cases `options.retire(generation)`
is the independent native/worker cleanup route. The application must implement it
to release resources, seal the kernel writer and retire subscriptions. Starting
disposal refuses new work while already submitted acknowledgements settle.

`await root.recover(savedState, adapter)` first validates/copies finite JSON state,
then disposes and calls `adapter.reset({generation,nextGeneration,state})`. Only an
accepted reset naming the next generation and revision zero creates a new root.
The return value contains `{root,state}`; the owner remounts from that state.
A rejected reset preserves the checkpoint for explicit recovery. Never blindly
retry an ambiguous lost acknowledgement as another edit: resolve its kernel txid
or retire/reset its generation. This adapter contract is tested on Linux; the
application's realm restart, durable checkpoint and native reset wiring are outside
this lane. JS checkpoints alone are not a crash-persistent data store.

## Primitives and style

### Native host elements (additive)

A `canvas` or `frame` node's `surface` lease may name a host element, such as
`surface="timeline"`. The host mounts its native view inside that node. Pointer
input on the element runs a Rust gesture session against the kernel on a worker,
so a hot gesture never waits on V8 (N8). JS keeps the JSX around it, receives
state through its ordinary subscriptions, and still gets events from ordinary
controls. The timeline's JSX outline stays the row contract; these metadata keys
tie it to the native surface: `nativeColumn` (width follows the resizable column),
`nativeFirstRow` (row offset follows native scroll) and `nativeWindow`
(`[first, count]`, used to page rows by `rangechange`). Style validation gains
the structural keywords `position`, `inset: "fill"`, and numeric `flexGrow` and
`flexShrink`. No existing shape, event or prop changed.

The viewer mounts `surface="viewer.gizmos"` the same way. Its transform handles
are drawn by the engine in the frame's own pass, and pointer drags run as kernel
gestures on a worker.

All primitives have native tree representations: `div`, `text`, `img`, `input`,
`textarea`, `button`, `scroll`, `virtual-list`, `anchored`, `path`, `canvas`,
`frame`, `markdown`, `code`, `Glass`, `material`, `webview`. Resource IDs/data stay
structured; `canvas`/`frame` are handles for native renderers, not DOM canvases.
`webview` creation requires explicit host opt-in (default false). This opt-in is
not a network permission grant or replacement for Store permission checks.
Virtual-list range/count/item-size data is bounded by the renderer's visible
window; no million-row JS subtree is generated by the scaffold fixture.

Styles support flex/grid data and semantic token references, e.g.
`{display:'grid', gap:{token:'metrics.gap'}}`. `pm-design` owns token resolution,
material eligibility, accessibility fallbacks and all visual defaults. The tree
validator does not invent a CSS renderer or browser quirks. `StyleSheet` supports
id, class, role, attribute equality, state equality and conjunction selectors.
ID specificity precedes other terms; ties use source order; inline style wins.
`root.setStyleRules(rules)` writes root `styleRules` through `setProps`, so a rule
replacement and other tree changes share the same atomic boundary. Invalid rules
keep the previous tree/styles. Arbitrary CSS syntax, pseudos and descendant
selectors are not claimed. The renderer still must implement layout/painting.

## Inspection and drive (ranks 1, 2 and 4)

`inspect()` returns `{revision,generation,nodes,acceptedNodes,inputs,fenced,disposed}`.
`acceptedNodes` contains exactly the last acknowledged six-op tree, including root
`props.styleRules`. `nodes` is the same tree with each observed input's current
string projected into `props.value`. `inputs[id]` exposes
`{value,selection,composing,composition,sequence}`. All inspector data is copied;
mutating a returned snapshot cannot alter the root. Native observations do not
consume a commit revision. Thus `nodes` is current inspection; use `acceptedNodes`
when comparing raw accepted commit props to Rust. The sequence orders observations
within a generation; it is separate from commit revision.

`observeInput(id, observation, revision?)` validates the complete observation
before changing anything. Selection and optional composition are ordered,
end-exclusive **UTF-16 code-unit offsets**, bounded by the string length. A null
composition means no marked range; a nonnull range requires `composing=true`.
An echo sends no redundant value operation and preserves native caret/IME state.
An external different value cancels composition and clamps selection in Rust;
JS clears the superseded observation until a new native publication arrives.
Node removal retires the observation. Values and offsets are never converted to
UTF-8 bytes or Unicode scalar indices.

```tsx
const fieldId = root.inspect().nodes.find(n => n.props.id === "caption")!.id;
await root.drive(fieldId, "input", {
  value: "A日本🙂B", selection: [3, 5], composing: true, composition: [1, 3]
}, root.inspect().revision, root.inspect().generation);
const observed = root.inspect().inputs[fieldId];
```

`drive(id,type,detail,revision?,generation?)` plans capture/bubble and native default
declarations from accepted listeners, applies the input observation before invoking
handlers, then flushes hooks. Pointer capture routes by pointer ID until release,
up/cancel or target removal. `dispatchNative({generation,plan,type,detail})` validates
the generation before dispatching a native envelope. `dispatch(plan,type,detail)`
remains the host's lower-level delivery entry. Native/AppKit planning is Rust
`Interaction::drive`; the JS planner is for headless hosts. Neither authorizes a
UI-thread wait on JS.

`EventDetail`/Rust `events::EventDetail` carry key/code/repeat, Shift/Option/Control/
Command modifiers, logical-point x/y and wheel deltas, pointer ID, button/buttons/
click count, value, UTF-16 selection/composition, virtual-list range and structured
`drag:{types,data,effect}` (`none|copy|move|link`). Native events have no browser
DataTransfer object. Event declarations include keyboard, pointer, composition,
selection, wheel, drag/drop and range-change handlers. Rust omits absent optional
fields when serializing. Runtime checks refuse malformed finite data before input
or callbacks change. Generation/revision checks reject stale delivery.

## Interaction and bindings

The native `Interaction` planner emits capture (root → target), then bubble
(target → root) deliveries. `setListeners` maps event names to
`{capture,bubble,preventDefault,keys}`. An empty key list applies to all keys;
otherwise cancellation applies only to the declared exact key names. Native
cancellation happens **before enqueueing**, independently of JS latency. JS
`stopPropagation` and `stopImmediatePropagation` control subsequent JS deliveries.
Calling `preventDefault()` after dispatch cannot retroactively cancel native
behavior; it is a no-op if already declared/cancelled, otherwise a reported error.
This is a new v4 contract; v1–3 DOM event semantics are unchanged.

Pointer capture routes by pointer ID until release/cancel, and is retired when its
element disappears. `Drag` uses logical points and starts at exactly **3 pt**.
Focus scopes trap traversal, reject out-of-scope focus and retain a restore target;
tab skips disabled/negative-tab-index controls. Host adapters must call interaction
and binding reconciliation only after accepted commits. AppKit IME, keyboard
ownership, focus-request application, accessibility, hit testing, pointer lock/
infinite scrubbing, haptics and physical coordinate conversion remain integration
checks on macOS.

For controlled text inputs, native observations carry value, UTF-16 selection and
composition state. An incoming JS value is assigned only when different from the
last native observation. Echoes preserve caret, composition and native write count.
A changed external value clamps the selection to valid UTF-16 length. Numeric
native controls accept a document number and keep their editing buffer separate.
JS sees native input observations before invoking its handler.

Rust `Bindings` owns begin/write/commit/cancel and cancellation on destroy,
disable or rebinding. The original binding handle owns cancellation. Queue failures
remain retryable; a failed begin does not open a gesture. `Controls` implements
live text edit/blur/Enter/Escape, finite numeric typing/arithmetic, clamped arrows,
typed select values/declined UI-only choices, and mixed toggle keyboard semantics.
The scrub calculation preserves right/up increase, Shift ×10, Option ×0.1 and
bounds. Text commit and scrub clamp paths are deliberately separate (W073 B567).
No JS callback is required for these Rust binding operations.

## Version 1 host service (rank 3)

The public package exports `HostClient`, `HOST_API_VERSION`, `HostRequest`,
`HostAck` and `HostPublication`. Rust exports matching serde envelopes and a
bounded, nonblocking `host_api::HostRouter<KernelQueue>` plus the concrete
`host_data::HostDataService<KernelData>`. No document/settings mirror is owned
by the client, router or data service. The application's `KernelQueue` adapter
must route requests to the **single pm-kernel writer**, and return its actual
acknowledgements. There is no success-shaped default backend.

Each request names `{version:1,realm,generation,project,requestId,expectedRevision,
operation}`. IDs are safe integers. Acks echo the identity/request ID and carry
`{accepted,revision,value?,error?}`. Settings additionally carry
`expectedStateRevision`/`stateRevision`: profile state and project document revisions
are independent. The adapter must never compare a profile revision with a document
revision. Failed queues are not accepted; ambiguous transport/ack failures fence
further edits. Native routing retains up to 4,096 submitted IDs and completed acks,
with at most 256 outstanding requests. Exhaustion requires a generation reset;
old edits are never silently replayed. Polling uses `try_recv`, never a wait.

| Client operation | Native/kernel adapter obligation |
|---|---|
| `registerBinding(handle,channels)` / `disposeBinding(handle)` | Register generation-owned channel handles; cancel original gestures before retiring handles. Only use a handle after its registration ack. |
| `query('project'|'selection'|'time'|'evaluated',channels?,time?)` | Read an immutable publication/QueryMirror at the ack revision; never publish a JS document copy. |
| `subscribe(id,query,callback,channels?)` / returned async unsubscribe | Publish versioned identity, subscription ID, revision, monotonic sequence and value. Client rejects stale, duplicate, foreign-project and retired-generation publications. |
| `edit(label,commands)` | Admit up to 256 typed `{command,args}` entries as **one** undoable actor transaction, with atomic rollback and actual acknowledgement. No per-command optimistic writes. |
| `command(id,args)` | Resolve the authorized typed command and use `KernelHandle::call/call_with`, preserving request-ID → kernel-txid dedupe and revision admission. |
| `getSetting(key)` / `setSetting(key,value)` | Namespace to the extension, preserve arbitrary JSON fields, route durable changes through `KernelHandle::state_transaction`; ack only actual kernel/persistence results. |
| `retire()` and native queue retirement | Refuse new JS requests; independently seal the realm writer and release binding/subscription resources through the actor. |

```ts
const host = new HostClient({realm: "extension", generation: 1, project: projectId},
  request => nativeWorker.enqueueKernel(request), publishedRevision);
await host.registerBinding("position.x", [channelId]);
const stop = await host.subscribe("selection", "selection", value => publish(value));
await host.command(commandId, args); // actual ack, never optimistic local mutation
await stop();
```

`HostDataService` implements the query/subscription lifecycle, rather than leaving
it to a success-shaped transport stub. Its `KernelData::query` reads one immutable
kernel publication (or a worker-owned QueryMirror synced to it), returning
`QuerySnapshot {revision,value}`. `project` exposes the authorized project snapshot;
`selection`, `time` and `evaluated` expose the corresponding authorized projections.
Channels and evaluation time pass through unchanged. The data service never owns
a writable document. `KernelData::enqueue` forwards edits, commands, bindings and
settings to the actor. A failed enqueue produces no ack; a delayed actor ack stays
pending. Only the actual actor result reaches the client.

Subscribe acks contain the initial query value at their revision. The JS client
buffers publications while registration is pending, delivering only after its ack;
a newer publication wins over that ack's older initial value. After each kernel
or transport publication wake, the worker calls `HostRouter::publications()` and
queues its returned envelopes to JS. Time changes can publish at the same document
revision. Sequence numbers start at 1 and increase per subscription; stale or
unchanged snapshots produce no invented changes. A failed query leaves all cursors
unchanged. The worker must retain returned envelopes until its JS delivery queue
accepts them. Active subscriptions are capped at 256; up to 4,096 registered IDs
are retained per generation. An acknowledged subscription ID never recycles in
that generation, including after unsubscribe, so late deliveries cannot address a
new subscription. The client serializes requests against the last actual ack and
copies authored arguments before queueing, preserving concurrent edit order.

The executable Linux `KernelData` double and standalone `host_wire` example prove
public-client/native-service routing, acks, rejection, stale generations, dedupe,
query arguments, subscription races, same-revision time changes and retirement. **A concrete KernelHandle adapter is not
linked here:** the owned surface manifests have no pm-kernel dependency, and the
application runtime is outside this lane. Production queries, binding lifecycle,
settings durability and commands must be verified against that adapter before
freeze. The worker data service is implemented; its application trait implementation and
production edits/settings durability remain integration gates. The `host_wire`
backend is explicitly a synthetic test double, with no persistence or media claim.

## Strict primitive authoring (rank 5)

`PrimitiveProps` and JSX intrinsic declarations have no unknown-property index
signature. `metadata:Record<string,Json>` is the explicit extension-data bag;
`attr`/`state` retain selector semantics. Raw six-op wire callers retain the prior
unknown-property diagnostic/retention behavior for existing consumers (N4/prune),
which does **not** advertise native support. Known native properties are checked
for primitive eligibility and shape by Rust, including atomic range/count checks.

| Primitive | Specific supported data schema |
|---|---|
| `div`, `text`, `button`, `scroll` | Shared semantic/control/style/event props; exact authored child text |
| `input`, `textarea` | Text value; numeric input controls accept document numbers, retaining a separate edit buffer. Bounds/step/speed/precision/unit are typed; step/speed positive, precision a nonnegative safe integer. |
| `img` | `src` or `resource`: opaque string lease; optional `alt` |
| `virtual-list` | Safe-integer `count`, `range:[start,end]` with `0≤start≤end≤count`, positive finite `itemSize`; native publishes `rangechange`, extension republishes only that window |
| `anchored` | `anchor`: accepted node numeric ID **or `{x,y}` logical point**; optional placement string. Point anchors need no ID lookup commit. Element anchors are acquired from `inspect().nodes` after acceptance; removed anchors require re-publication. |
| `path` | Exact authored `d` string or `points:Array<{x,y}>`; finite coordinates, no implicit rounding |
| `canvas`, `frame` | `surface` or `resource` opaque string lease; frame optionally has finite `time` |
| `markdown`, `code` | Exact `source` string or authored child text; code optionally has `language` |
| `Glass`, `material` | Semantic material token/name; Glass optionally carries surface identity; no lane-selected rendering defaults |
| `webview` | `src` or `source` string; creation is still host opt-in, and navigation permissions require separate host authorization |

A resource handle is scoped to its owning realm generation. The host retains it
through native/GPU consumption and releases it on accepted replacement/removal or
independent generation retirement; JS strings do not create resources. A retired
handle must fail visibly, never resolve to another generation. Native resource
registry/renderer wiring remains an application gate. `focusRequest` is an explicit
host-consumed string request; native focus ownership/ack and AX behavior must be
verified on macOS. No schema acceptance proves a renderer implements that behavior.

## `powermove/ui`

The package exports `powermove-v4/ui`. The extension compiler must alias
`powermove/ui` to that export (the package tsconfig demonstrates the mapping);
this lane cannot change the compiler outside its owned paths. JSX uses
`jsxImportSource: 'powermove-v4'`, or the corresponding compiler alias. Hooks are
exported at `powermove-v4/hooks`.

All tagged component names are present: BackTitle, ColorField, Disclosure,
FillField, FontField, NumField, PointField, RampField, Row, Section, Segmented,
SelectField, SliderField, TextField, ToggleField; plus FieldMenu, Menu,
ToolbarItem and Glass. V4 accepts data values and opaque Rust binding handles
instead of legacy live `api/get/edit` closures. Row label association uses context;
Disclosure, Segmented and Menu have tested state/navigation behavior. Native
field descriptors preserve typed values/options, precision, unit, bounds, mixed
state and original binding identity. Pure tagged numeric arithmetic and colour
math (sRGB/P3/HSV/HSL/OKLab/OKLCH, alpha and authored hex storage) are the frozen
v1–3 control modules, re-exported unchanged, and covered by tagged-derived tests. Colour-space logic does not choose UI colours.

These are semantic component ports and headless control state machines, **not a
claim that every original picker UI/control interaction is rendered**. Native
colour/fill/font/ramp/point surfaces, trackpad gesture dispatch, infinite scrubs,
linked-axis command integration, live time/query subscriptions, field-menu focus/
anchor/motion and kernel edit/invalidation adapters still need host wiring.

**DESIGN-TODO(opus):** approve v4 control/picker renderers, menu and anchored
surfaces, composition layout, and motion using `pm-design` and
`docs/native/design/`. Current components are neutral semantic placeholders with
no new visual defaults. All future visual output remains provisional until review.

## Compiler and development boot (rank 7)

Extensions compile with the automatic JSX runtime and the `powermove` import
source (`crates/runtime-v8/src/compiler.rs`), and import `powermove/ui`,
`powermove/hooks`, `powermove/jsx-runtime` and the other published names, which
link to the shipped runtime modules.

Development host startup must happen in this order (separate module loading is
intentional; a static extension import can run before the startup body):

```ts
await import("powermove-v4/refresh");
const extension = await import(extensionModule);
const root = createRoot(transport);
await root.render(extension.view());
```

The compiler registers stable module/export identities and compatible hook
signatures through the public Refresh functions; incompatible signatures reset
state. Production hosts omit Refresh. Late initialization is unsupported; it
cannot retroactively instrument existing roots. The real compiler/import map and
V8 startup adapter are outside these owned paths; the exports and clean-process
startup test make their required contract concrete.

Inspect generated semantic output instead of guessing component internals:
PointField's axis handles are in `props.attr.xBinding/yBinding` while its top-level
binding remains present. Menu labels are child text, not `props.label`.
Disclosure/Row/Menu generate semantic IDs; use labels/associations or inspect the
accepted numeric ID. No renderer/component implementation was changed here.

## Tests

`bun test` and `bun run typecheck` in `apps/native/js/v4`, and
`cargo test -p pm-surface` in `apps/native`. The authoring evaluation is described in
[`eval/README.md`](../../apps/native/js/v4/eval/README.md).
